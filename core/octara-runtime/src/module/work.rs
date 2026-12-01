//! UI-thread requests and their scope-bound completions.

use std::any::{Any, TypeId};
use std::collections::{BTreeSet, VecDeque, btree_map::Entry};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Weak};
use std::task::Poll;

use octara_model::diagnostics::{Diagnostic, codes};
use octara_model::identity::WindowId;
use octara_model::input::HostReply;
use octara_model::system::{SystemEvent, UrlPayload};

use super::dispatch::Message;
use super::*;
use crate::cycle::{AppError, CycleReceipt};
use crate::task::{TaskCx, TaskId, channel};
use crate::{AppRuntime, ReactiveWorld, ScopeId};

struct Request {
    ticket: CallTicket,
    pending: PendingCall,
    payload: Box<dyn Any>,
}

type Completion = Box<dyn FnOnce(&mut WriteCx<'_>, ErasedResult)>;
type EventCallback = Box<dyn Fn(&mut WriteCx<'_>, &dyn Any)>;

pub(super) struct PendingCall {
    call: CallMetadata,
    scope: ScopeId,
    window: Option<WindowId>,
    lifetime: Option<Weak<()>>,
    completion: Completion,
    task: Option<TaskId>,
}

impl PendingCall {
    fn is_live(&self, world: &ReactiveWorld) -> bool {
        world.is_scope_alive(self.scope) && self.lifetime.as_ref().is_none_or(|token| token.strong_count() != 0)
    }
}

struct Subscription {
    scope: ScopeId,
    window: Option<WindowId>,
    event: TypeId,
    callback: EventCallback,
}

pub(crate) struct PendingUrl {
    preferred: Option<WindowId>,
    url: UrlPayload,
    event: Option<(EventMetadata, Box<dyn Any + Send>)>,
}

enum LocalMessage {
    Event { metadata: EventMetadata, payload: Box<dyn Any> },
    Lifecycle(HostLifecycleEvent),
    Reply { ticket: CallTicket, result: ErasedResult },
}

#[derive(Default)]
pub(crate) struct ModuleWork {
    ticket_seq: u64,
    subscription_seq: u64,
    requests: VecDeque<Request>,
    local_messages: VecDeque<LocalMessage>,
    subscriptions: Vec<Subscription>,
    pub(crate) dispatcher: ModuleDispatcher,
}

impl ModuleWork {
    pub(crate) fn next_ticket(&mut self) -> CallTicket {
        self.ticket_seq = self.ticket_seq.checked_add(1).expect("module call tickets exhausted");
        CallTicket(self.ticket_seq)
    }
}

impl Drop for ModuleWork {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

impl WriteCx<'_> {
    /// Queue a typed call owned by this scope. The callback runs on the UI thread.
    pub fn call_module<C: ModuleCall>(
        &mut self,
        request: C,
        complete: impl FnOnce(&mut WriteCx<'_>, Result<C::Output, ModuleError>) + 'static,
    ) -> CallTicket {
        self.queue_module_call(request, None, complete)
    }

    /// Queue a call whose completion does not update application state.
    pub fn notify_module<C: ModuleCall<Output = ()>>(&mut self, request: C) {
        self.call_module(request, |_, _| {});
    }

    fn queue_module_call<C: ModuleCall>(
        &mut self,
        request: C,
        lifetime: Option<Weak<()>>,
        complete: impl FnOnce(&mut WriteCx<'_>, Result<C::Output, ModuleError>) + 'static,
    ) -> CallTicket {
        let work = &mut self.world.module_work;
        let ticket = work.next_ticket();
        let completion = Box::new(move |write: &mut WriteCx<'_>, result: ErasedResult| {
            complete(write, result.and_then(|value| value.downcast::<C::Output>().map(|value| *value).map_err(|_| type_mismatch())));
        });
        work.requests.push_back(Request {
            ticket,
            pending: PendingCall {
                call: CallMetadata::of::<C>(),
                scope: self.scope,
                window: self.window,
                lifetime,
                completion,
                task: None,
            },
            payload: Box::new(request),
        });
        ticket
    }
}

impl ModuleCallCx<'_> {
    /// Complete this call on the application's scope-owned task executor.
    /// Dropping the caller's future or retiring its scope cancels the task.
    pub fn run_async<C: ModuleCall, Fut: Future<Output = Result<C::Output, ModuleError>> + 'static>(
        &mut self,
        ticket: CallTicket,
        run: impl FnOnce(TaskCx) -> Fut + 'static,
    ) -> Result<(), ModuleError> {
        if self.ticket != ticket || self.call.id != TypeId::of::<C>() {
            return Err(type_mismatch());
        }
        if self.task.is_some() || self.reply.is_some() {
            return Err(ModuleError::Busy);
        }
        let caller = self.caller.clone();
        *self.task = Some(self.tasks.spawn(self.scope, self.window, self.call.name, move |task| async move {
            let caller_is_live = || caller.as_ref().is_none_or(|caller| caller.strong_count() != 0);
            if !caller_is_live() {
                return;
            }
            let mut operation = pin!(run(task.clone()));
            let result = poll_fn(|cx| if caller_is_live() { operation.as_mut().poll(cx).map(Some) } else { Poll::Ready(None) }).await;
            if let Some(result) = result {
                let result = result.map(|value| Box::new(value) as Box<dyn Any>);
                task.write(|write| write.world.module_work.local_messages.push_back(LocalMessage::Reply { ticket, result }));
            }
        }));
        Ok(())
    }

    /// Complete this call with blocking work in the selected QoS lane.
    pub fn run_worker<C: ModuleCall>(
        &mut self,
        ticket: CallTicket,
        qos: WorkerQos,
        work: impl FnOnce() -> Result<C::Output, ModuleError> + Send + 'static,
    ) -> Result<(), ModuleError>
    where
        C::Output: Send,
    {
        self.run_async::<C, _>(ticket, move |task| async move { task.work(qos, work).await })
    }
}

struct PendingFuture {
    token: Option<Arc<()>>,
    dispatcher: ModuleDispatcher,
}

impl Drop for PendingFuture {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            drop(token);
            self.dispatcher.wake();
        }
    }
}

impl TaskCx {
    /// Start a module call from a scope-owned task. Dropping the future cancels
    /// the ticket if the module has received the call and still owes a reply.
    pub async fn call_module<C: ModuleCall>(&self, request: C) -> Result<C::Output, ModuleError> {
        let (sender, mut receiver) = channel();
        let token = Arc::new(());
        let dispatcher = self
            .write(|write| {
                write.queue_module_call(request, Some(Arc::downgrade(&token)), move |_, result| {
                    let _ = sender.send(result);
                });
                write.world.module_work.dispatcher.clone()
            })
            .ok_or(ModuleError::Cancelled)?;
        let mut lifetime = PendingFuture { token: Some(token), dispatcher };
        let result = receiver.recv().await.unwrap_or(Err(ModuleError::Cancelled));
        drop(lifetime.token.take());
        result
    }
}

impl BuildCx<'_> {
    /// Subscribe in the current scope. Retiring the scope removes the subscription.
    pub fn on_module_event<E: ModuleEvent>(&mut self, callback: impl Fn(&mut WriteCx<'_>, &E) + 'static) -> SubscriptionId {
        self.subscribe_module(callback)
    }

    pub fn on_lifecycle(&mut self, callback: impl Fn(&mut WriteCx<'_>, &HostLifecycleEvent) + 'static) -> SubscriptionId {
        self.subscribe_module(callback)
    }

    fn subscribe_module<E: 'static>(&mut self, callback: impl Fn(&mut WriteCx<'_>, &E) + 'static) -> SubscriptionId {
        let work = &mut self.world.module_work;
        work.subscription_seq = work.subscription_seq.checked_add(1).expect("module subscription IDs exhausted");
        work.subscriptions.push(Subscription {
            scope: self.scope,
            window: self.window,
            event: TypeId::of::<E>(),
            callback: Box::new(move |write, payload| {
                if let Some(event) = payload.downcast_ref::<E>() {
                    callback(write, event);
                }
            }),
        });
        SubscriptionId(work.subscription_seq)
    }
}

impl AppRuntime {
    /// Register the originating window's raw handles for platform module calls.
    ///
    /// # Safety
    /// The host must keep these handles valid until the runtime window closes
    /// or the host clears the registration with `clear_module_native_surface`.
    pub unsafe fn set_module_native_surface(&mut self, window: WindowId, surface: RawNativeSurface) {
        if self.windows.contains_key(&window) {
            self.modules.native_surfaces.insert(window, surface);
        }
    }

    pub fn clear_module_native_surface(&mut self, window: WindowId) {
        self.modules.native_surfaces.remove(&window);
    }

    pub fn set_module_host_kind(&mut self, kind: HostSurfaceKind) {
        self.modules.host = Some(kind);
    }

    pub fn module_dispatcher(&self) -> ModuleDispatcher {
        self.world.module_work.dispatcher.clone()
    }

    pub fn native_views_mut(&mut self) -> &mut NativeViewRegistry {
        &mut self.modules.views
    }

    /// Receive optional inspection summaries after runtime privacy filtering.
    pub fn set_module_observer(&mut self, observer: Option<Observe>) -> Option<Observe> {
        std::mem::replace(&mut self.modules.observer, observer)
    }

    pub(crate) fn observes_modules(&self) -> bool {
        self.modules.observer.is_some()
    }

    pub(crate) fn observe_module(&mut self, observation: ModuleObservation) {
        if let Some(observer) = &mut self.modules.observer {
            observer(observation);
        }
    }

    pub fn install_modules(&mut self, modules: Vec<Box<dyn OctaraModule>>) -> Result<(), AppError> {
        self.require_active()?;
        let mut seen = BTreeSet::new();
        let modules = modules.into_iter().map(|module| (module.id(), module)).collect::<Vec<_>>();
        for (id, _) in &modules {
            if self.modules.modules.contains_key(id) || !seen.insert(*id) {
                self.diagnostics.push(Diagnostic::new(&codes::DUPLICATE_MODULE, format!("Duplicate module {}", id.0)));
                return Err(AppError::DuplicateModule(*id));
            }
        }

        self.guarded(move |app| {
            let host = app.modules.host_kind();
            let dispatcher = app.module_dispatcher();
            let scope = app.world.root_scope();
            for (id, mut module) in modules {
                let build = app
                    .world
                    .build(scope, None)
                    .with_tasks(app.tasks.spawner())
                    .with_system_preferences(app.system_preferences.read_only());
                let mut cx = ModuleInstallCx { build, native_views: &mut app.modules.views, host, dispatcher: dispatcher.clone() };
                if let Err(error) = module.install(&mut cx) {
                    module.shutdown();
                    app.diagnostics.push(Diagnostic::new(&codes::MODULE_INSTALL_FAILED, format!("Could not install module {}", id.0)));
                    app.shutdown();
                    return Err(AppError::ModuleInstall { id, error });
                }
                app.modules.modules.insert(id, module);
            }
            Ok(())
        })
    }

    /// Replace a call handler by Rust type for deterministic headless runs.
    pub fn stub_module_call<C: ModuleCall>(&mut self, mut handle: impl FnMut(C) -> Result<C::Output, ModuleError> + 'static) {
        self.modules.stubs.insert(
            TypeId::of::<C>(),
            Box::new(move |call| {
                let request = call.downcast::<C>().map_err(|_| type_mismatch())?;
                handle(*request).map(|value| Box::new(value) as Box<dyn Any>)
            }),
        );
    }

    pub fn dispatch_lifecycle(&mut self, event: HostLifecycleEvent) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        // A host on the UI thread can drive ingress directly, even when the
        // bounded inbox used by background callbacks is full.
        self.world.module_work.local_messages.push_back(LocalMessage::Lifecycle(event));
        self.run_cycle(None).map(|receipt| CycleReceipt { delivered: true, ..receipt })
    }

    /// Inject a local typed event without imposing a cross-thread Send requirement.
    pub fn emit_module_event<E: ModuleEvent>(&mut self, event: E) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        self.world
            .module_work
            .local_messages
            .push_back(LocalMessage::Event { metadata: EventMetadata::of::<E>(), payload: Box::new(event) });
        self.run_cycle(None).map(|receipt| CycleReceipt { delivered: true, ..receipt })
    }

    pub(crate) fn has_module_messages(&self) -> bool {
        !self.world.module_work.local_messages.is_empty() || self.world.module_work.dispatcher.has_pending()
    }

    pub(crate) fn has_module_requests(&self) -> bool {
        !self.world.module_work.requests.is_empty()
    }

    pub(crate) fn dispatch_module_requests(&mut self) {
        let requests = std::mem::take(&mut self.world.module_work.requests);
        for Request { ticket, mut pending, payload } in requests {
            if !pending.is_live(&self.world) {
                continue;
            }
            let call = pending.call;
            let window = pending.window;
            if self.observes_modules() {
                self.observe_call(ModuleObservationKind::Call, call, ticket, || (call.args)(&*payload));
            }
            let dispatcher = self.module_dispatcher();
            let host = self.modules.host_kind();
            let native_surface = window.and_then(|window| self.modules.native_surfaces.get(&window).copied());
            let result = if let Some(stub) = self.modules.stubs.get_mut(&call.id) {
                Some(stub(payload))
            } else if let Some(module) = self.modules.modules.get_mut(&call.module) {
                let mut result = None;
                let tasks = self.tasks.spawner();
                let mut cx = ModuleCallCx {
                    call,
                    reply: &mut result,
                    dispatcher,
                    host,
                    window,
                    native_surface,
                    ticket,
                    scope: pending.scope,
                    caller: pending.lifetime.clone(),
                    tasks: &tasks,
                    task: &mut pending.task,
                };
                module.call(ticket, payload, &mut cx);
                result
            } else {
                Some(Err(ModuleError::Unavailable))
            };

            if let Some(result) = result {
                self.finish_module_call(ticket, pending, result);
            } else {
                self.modules.pending.insert(ticket, pending);
            }
        }
    }

    pub(crate) fn drain_module_messages(&mut self) {
        self.cancel_retired_module_work();
        let incoming = self.module_dispatcher().drain();
        for message in incoming {
            match message {
                Message::Reply { ticket, call, result } => {
                    self.resolve_module_call(ticket, call, result.map(|value| value as Box<dyn Any>));
                }
                Message::Event { metadata, payload, system } => {
                    if let Some((preferred, event)) = system {
                        self.queue_module_system_event(preferred, event, Some((metadata, payload)));
                    } else {
                        self.deliver_module_event(metadata, &*payload);
                    }
                }
                Message::Lifecycle(event) => self.deliver_lifecycle(&event),
                Message::System { preferred, event } => self.queue_module_system_event(preferred, event, None),
                Message::NativeEvent { window, id, event, mount } => {
                    if mount.is_none_or(|mount| mount.strong_count() != 0) {
                        self.route_typed_native_event(window, id, event);
                    }
                }
                Message::NativeSnapshot { request, snapshot } => {
                    if let Some(window) = self.windows.values_mut().find(|window| window.tree.id() == request.tree) {
                        window.force_project |=
                            window.engine.accept_native_reply(&HostReply::NativeSnapshot { request, snapshot: Ok(snapshot) });
                    }
                }
            }
        }
        self.drain_local_module_messages();
    }

    fn queue_module_system_event(
        &mut self,
        preferred: Option<WindowId>,
        event: SystemEvent,
        paired: Option<(EventMetadata, Box<dyn Any + Send>)>,
    ) {
        match event {
            SystemEvent::OpenUrl(url) => self.pending_urls.push_back(PendingUrl { preferred, url, event: paired }),
            SystemEvent::MemoryPressure(pressure) => {
                if let Some((metadata, payload)) = paired {
                    self.deliver_module_event(metadata, &*payload);
                }
                self.set_memory_pressure(pressure);
            }
        }
    }

    pub(crate) fn queue_open_url(&mut self, preferred: Option<WindowId>, url: UrlPayload) {
        self.pending_urls.push_back(PendingUrl { preferred, url, event: None });
    }

    pub(crate) fn next_pending_url(&mut self) -> Option<(WindowId, UrlPayload)> {
        let window = self.system_window(self.pending_urls.front()?.preferred)?;
        let url = self.pending_urls.pop_front().expect("pending URL");
        if let Some((metadata, payload)) = url.event {
            self.deliver_module_event(metadata, &*payload);
        }
        Some((window, url.url))
    }

    pub(crate) fn drain_local_module_messages(&mut self) {
        for message in std::mem::take(&mut self.world.module_work.local_messages) {
            match message {
                LocalMessage::Event { metadata, payload } => self.deliver_module_event(metadata, &*payload),
                LocalMessage::Lifecycle(event) => self.deliver_lifecycle(&event),
                LocalMessage::Reply { ticket, result } => self.resolve_module_call(ticket, None, result),
            }
        }
    }

    fn resolve_module_call(&mut self, ticket: CallTicket, call: Option<TypeId>, result: ErasedResult) {
        let Entry::Occupied(entry) = self.modules.pending.entry(ticket) else { return };
        let expected = entry.get().call;
        if call.is_some_and(|call| expected.id != call) || result.as_ref().is_ok_and(|value| (**value).type_id() != expected.output) {
            return;
        }
        let pending = entry.remove();
        if let Some(task) = pending.task {
            self.tasks.cancel(task);
        }
        if pending.is_live(&self.world) {
            self.finish_module_call(ticket, pending, result);
        } else if let Some(module) = self.modules.modules.get_mut(&pending.call.module) {
            module.cancel(ticket);
        }
    }

    pub(crate) fn cancel_retired_module_work(&mut self) {
        let world = &self.world;
        for (ticket, pending) in self.modules.pending.extract_if(.., |_, pending| !pending.is_live(world)) {
            if let Some(task) = pending.task {
                self.tasks.cancel(task);
            }
            if let Some(module) = self.modules.modules.get_mut(&pending.call.module) {
                module.cancel(ticket);
            }
        }
        let mut subscriptions = std::mem::take(&mut self.world.module_work.subscriptions);
        subscriptions.retain(|subscription| self.world.is_scope_alive(subscription.scope));
        self.world.module_work.subscriptions = subscriptions;
    }

    pub(crate) fn shutdown_modules(&mut self) {
        self.module_dispatcher().close();
        self.cancel_retired_module_work();
        self.world.module_work.requests.clear();
        self.world.module_work.local_messages.clear();
        for mut module in std::mem::take(&mut self.modules.modules).into_values() {
            module.shutdown();
        }
        self.modules.stubs.clear();
        self.modules.views = NativeViewRegistry::default();
    }

    pub(crate) fn discard_module_requests(&mut self) {
        self.world.module_work.requests.clear();
    }

    fn finish_module_call(&mut self, ticket: CallTicket, pending: PendingCall, mut result: ErasedResult) {
        let call = pending.call;
        if result.as_ref().is_ok_and(|value| (**value).type_id() != call.output) {
            result = Err(type_mismatch());
        }
        if self.observes_modules() {
            self.observe_call(ModuleObservationKind::Reply, call, ticket, || match &result {
                Ok(value) => (call.inspect_output)(&**value),
                Err(error) => serde_json::to_value(error).ok(),
            });
        }
        (pending.completion)(&mut self.module_write(pending.scope, pending.window), result);
    }

    fn observe_call(
        &mut self,
        kind: ModuleObservationKind,
        call: CallMetadata,
        ticket: CallTicket,
        inspect: impl FnOnce() -> Option<Value>,
    ) {
        self.observe_module(ModuleObservation {
            at: self.now(),
            kind,
            module: call.module.0.into(),
            name: call.name.into(),
            ticket: Some(ticket),
            payload: if call.sensitive { Some(Value::from(octara_model::privacy::REDACTION_MARKER)) } else { inspect() },
        });
    }

    fn deliver_module_event(&mut self, metadata: EventMetadata, payload: &dyn Any) {
        if self.observes_modules() {
            self.observe_module(ModuleObservation {
                at: self.now(),
                kind: ModuleObservationKind::Event,
                module: metadata.module.0.into(),
                name: metadata.name.into(),
                ticket: None,
                payload: if metadata.sensitive {
                    Some(Value::from(octara_model::privacy::REDACTION_MARKER))
                } else {
                    (metadata.inspect)(payload)
                },
            });
        }
        self.broadcast(metadata.id, payload);
    }

    fn deliver_lifecycle(&mut self, event: &HostLifecycleEvent) {
        let window = match event {
            HostLifecycleEvent::WindowAttached { window } | HostLifecycleEvent::WindowDetached { window } => {
                self.windows.contains_key(window).then_some(*window)
            }
            _ => None,
        };
        let scope = window.map_or_else(|| self.world.root_scope(), |window| self.windows[&window].scope);
        let dispatcher = self.module_dispatcher();
        let host = self.modules.host_kind();
        let write = self.world.write(scope, window).with_tasks(self.tasks.spawner()).with_commands(&mut self.commands);
        let mut cx = ModuleLifecycleCx { write, dispatcher, host };
        for module in self.modules.modules.values_mut() {
            module.on_lifecycle(event, &mut cx);
        }
        self.broadcast(TypeId::of::<HostLifecycleEvent>(), event);
    }

    fn broadcast(&mut self, event: TypeId, payload: &dyn Any) {
        let subscriptions = std::mem::take(&mut self.world.module_work.subscriptions);
        for subscription in &subscriptions {
            if subscription.event == event && self.world.is_scope_alive(subscription.scope) {
                (subscription.callback)(&mut self.module_write(subscription.scope, subscription.window), payload);
            }
        }
        self.world.module_work.subscriptions = subscriptions;
    }

    fn module_write(&mut self, scope: ScopeId, window: Option<WindowId>) -> WriteCx<'_> {
        let mut cx = self.world.write(scope, window).with_tasks(self.tasks.spawner()).with_commands(&mut self.commands);
        cx.tree = window.and_then(|id| self.windows.get(&id)).map(|window| &window.tree);
        cx
    }
}
