//! The atomic ingress, react, commit, project and publish cycle.

mod commit;
mod editor;
mod host;
mod pointer;
mod projection;
mod publish;
pub(crate) mod scroll;
mod semantic;
mod text;

pub(crate) use text::{PasteTarget, TextInteraction};

use crate::model::diagnostics::{Diagnostic, codes};
use crate::model::geometry::Vec2;
use crate::model::identity::WindowId;
use crate::model::input::{HostReply, InputTimestamps, InteractionEvent, LinkEventKind, Modifiers, TimedPacket};
use crate::model::style::State;
use crate::model::system::SystemEvent;
use crate::model::telemetry::CpuTimer;
use crate::runtime::app::{AppCommand, AppRuntime, Input};
use crate::runtime::arena::NodeKind as ReactiveKind;
use crate::runtime::engine::ProjectError;
use crate::runtime::graph::FlushTier;
use crate::runtime::window::{HandlerEvent, MountCx, WindowRuntime};
use crate::tree::NodeId;
use crate::tree::arbiter::{HandlerIntent, InteractionIntent, TouchScrollIntent};
use crate::tree::editor::EditorSession;
use crate::tree::tables::HandlerKind;
use crate::tree::transaction::TreeError;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Duration;

pub const WINDOW_ROUNDS: usize = 16;

type Incoming = (WindowId, TimedPacket<Input>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppError {
    AppFailed,
    PreparedAppMismatch,
    DuplicateModule(crate::runtime::module::ModuleId),
    ModuleInstall { id: crate::runtime::module::ModuleId, error: crate::runtime::module::ModuleError },
    UnknownWindow(WindowId),
    Transaction { window: WindowId, reason: TreeError },
    Project { window: WindowId, error: ProjectError },
    LayoutLoop,
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AppFailed => f.write_str("application stopped after a failed cycle"),
            Self::PreparedAppMismatch => f.write_str("mounting requires the application used during preparation"),
            Self::DuplicateModule(id) => write!(f, "duplicate module {}", id.0),
            Self::ModuleInstall { id, error } => write!(f, "installing module {} failed: {error}", id.0),
            Self::UnknownWindow(window) => write!(f, "unknown window {window:?}"),
            Self::Transaction { window, reason } => write!(f, "transaction for {window:?} rejected: {reason:?}"),
            Self::Project { window, error } => write!(f, "projection for {window:?} failed: {error}"),
            Self::LayoutLoop => f.write_str("window projection exhausted its cycle budget"),
        }
    }
}

impl std::error::Error for AppError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CycleReceipt {
    pub delivered: bool,
    pub handled: bool,
    pub rounds: usize,
}

pub(crate) enum Routed {
    Input(WindowId, TimedPacket<Input>),
    Intent(WindowId, InteractionIntent),
    ScrollViewport(WindowId, TouchScrollIntent, Vec2),
    ScrollPost(WindowId, TouchScrollIntent, Vec2),
    FocusEvent(WindowId, NodeId, bool),
    HoverEvent(WindowId, NodeId, bool),
    FocusLeave(WindowId, Option<NodeId>, HandlerIntent),
    Command(WindowId, String),
}

impl Routed {
    fn input(window: WindowId, input: Input) -> Self {
        Self::Input(window, TimedPacket::at(input, None))
    }

    fn window(&self) -> WindowId {
        match *self {
            Self::Input(window, _)
            | Self::Intent(window, _)
            | Self::ScrollViewport(window, ..)
            | Self::ScrollPost(window, ..)
            | Self::FocusEvent(window, ..)
            | Self::HoverEvent(window, ..)
            | Self::FocusLeave(window, ..)
            | Self::Command(window, _) => window,
        }
    }
}

impl AppRuntime {
    pub(crate) fn require_active(&self) -> Result<(), AppError> {
        if self.failed { Err(AppError::AppFailed) } else { Ok(()) }
    }

    pub(crate) fn guarded<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        match catch_unwind(AssertUnwindSafe(|| run(self))) {
            Ok(value) => value,
            Err(error) => {
                self.failed = true;
                self.rollback();
                self.diagnostics.push(Diagnostic::new(&codes::APP_FAILED, "A panic escaped the application cycle"));
                resume_unwind(error);
            }
        }
    }

    pub(crate) fn run_cycle(&mut self, incoming: Option<(WindowId, Input)>) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        if let Some((window, _)) = incoming.as_ref()
            && !self.windows.contains_key(window)
        {
            return Err(AppError::UnknownWindow(*window));
        }
        self.run_input_cycle(incoming.into_iter().map(|(window, input)| (window, TimedPacket::at(input, None))), None)
    }

    /// Dispatch coalesced host inputs in order, publishing the settled frame once.
    pub fn dispatch_frame_inputs(
        &mut self,
        window: WindowId,
        inputs: impl IntoIterator<Item = Input>,
        time: Option<Duration>,
    ) -> Result<CycleReceipt, AppError> {
        self.dispatch_timed_frame_inputs(window, inputs.into_iter().map(|input| TimedPacket::at(input, None)), time)
    }

    /// Dispatch a frame's input with timestamps captured before host-side coalescing.
    pub fn dispatch_timed_frame_inputs(
        &mut self,
        window: WindowId,
        inputs: impl IntoIterator<Item = TimedPacket<Input>>,
        time: Option<Duration>,
    ) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        if !self.windows.contains_key(&window) {
            return Err(AppError::UnknownWindow(window));
        }
        self.run_input_cycle(inputs.into_iter().map(|input| (window, input)), time)
    }

    fn run_input_cycle(&mut self, incoming: impl Iterator<Item = Incoming>, time: Option<Duration>) -> Result<CycleReceipt, AppError> {
        self.guarded(|app| {
            if let Some(time) = time {
                app.tasks.advance_to(time);
            }
            let result = app.drive_cycle(incoming);
            if result.is_err() {
                app.rollback();
            }
            result
        })
    }

    fn drive_cycle(&mut self, incoming: impl Iterator<Item = Incoming>) -> Result<CycleReceipt, AppError> {
        let mut routed = std::mem::take(&mut self.routed);
        let outcome = self.drive_cycle_rounds(incoming, &mut routed);
        routed.clear();
        self.routed = routed;
        outcome
    }

    fn drive_cycle_rounds(
        &mut self,
        incoming: impl Iterator<Item = Incoming>,
        routed: &mut VecDeque<Routed>,
    ) -> Result<CycleReceipt, AppError> {
        self.begin_frame_telemetry();
        self.tasks.begin_cycle();
        self.drain_module_messages();
        let now = self.now();
        self.coalesce_text_streams(now);
        for window in self.windows.values_mut() {
            window.engine.set_interaction_time(now);
            if window.next_deadline.is_some_and(|deadline| deadline <= now) {
                window.force_project = true;
            }
        }

        let mut incoming = incoming.peekable();
        let mut receipt = CycleReceipt::default();
        let mut deferred = incoming.next().and_then(|input| self.prepare_input(input, routed, &mut receipt));
        self.advance_scrolls();

        let mut rounds = 0;
        let mut ran_idle = false;
        while rounds < WINDOW_ROUNDS {
            rounds += 1;
            receipt.rounds += 1;

            // Ingress routes one causal job before the next reactive flush.
            if let Some(job) = routed.pop_front() {
                let timing = self.frame_telemetry_enabled().then(|| (job.window(), CpuTimer::start()));
                receipt.handled |= self.route(job, routed);
                if let Some((window, started)) = timing {
                    self.record_frame_ingress(window, started.elapsed());
                }
            }
            let started = self.frame_telemetry_enabled().then(CpuTimer::start);
            self.tasks.poll_cycle_ready(
                &mut self.world,
                &mut self.commands,
                |id| self.windows.get(&id).map(|window| &window.tree),
                self.realtime_cache_budget,
            );
            self.drain_local_module_messages();
            self.drain_commands(routed);
            for window in self.windows.values() {
                window.sync_scroll_snapshots(&mut self.world, now);
            }
            self.react()?;
            if let Some(started) = started {
                self.record_frame_react(started.elapsed());
            }

            let started = self.frame_telemetry_enabled().then(CpuTimer::start);
            let pending_at = deferred
                .as_ref()
                .map(|(window, packet, _)| (*window, packet))
                .or_else(|| incoming.peek().map(|(window, packet)| (*window, packet)))
                .and_then(|(window, packet)| packet.timestamps.map(|time| (window, time.first)));
            self.commit(routed, pending_at)?;
            if let Some(started) = started {
                self.record_frame_commit(started);
            }

            self.project(routed)?;
            self.dispatch_module_requests();
            self.sync_media();
            if routed.is_empty()
                && self.commands.queued.is_empty()
                && !self.world.has_pending_work()
                && !self.has_module_requests()
                && !self.tasks.has_cycle_ready()
                && self.windows.values().all(|window| window.pending.is_empty() && !window.force_project)
            {
                self.update_tooltips(now);
                if self.world.has_pending_work() {
                    continue;
                }
                if let Some((window, input, rehit)) = deferred.take() {
                    if self.windows.contains_key(&window) {
                        let started = self.frame_telemetry_enabled().then(CpuTimer::start);
                        receipt.delivered |= self.ingress(window, input, rehit, routed);
                        if let Some(started) = started {
                            self.record_frame_ingress(window, started.elapsed());
                        }
                    }
                    rounds = 0;
                    continue;
                }
                if let Some(input) = incoming.find(|(id, _)| self.windows.contains_key(id)) {
                    deferred = self.prepare_input(input, routed, &mut receipt);
                    rounds = 0;
                    continue;
                }
                if let Some((id, url)) = self.next_pending_url() {
                    deferred =
                        self.prepare_input((id, TimedPacket::at(Input::System(SystemEvent::OpenUrl(url)), None)), routed, &mut receipt);
                    rounds = 0;
                    continue;
                }
                if !ran_idle {
                    ran_idle = true;
                    let polled = self.tasks.poll_idle(
                        &mut self.world,
                        &mut self.commands,
                        |id| self.windows.get(&id).map(|window| &window.tree),
                        self.realtime_cache_budget,
                    );
                    if polled != 0 {
                        continue;
                    }
                    self.maintain_caches();
                }
                self.publish(receipt.rounds);
                #[cfg(debug_assertions)]
                self.world.finish_inspected_cycle(receipt, |id| self.windows.contains_key(&id));
                return Ok(receipt);
            }
        }
        self.diagnostics.push(Diagnostic::new(&codes::LAYOUT_LOOP, format!("Cycle exhausted {WINDOW_ROUNDS} causal rounds")));
        Err(AppError::LayoutLoop)
    }

    fn prepare_input(
        &mut self,
        (id, input): Incoming,
        routed: &mut VecDeque<Routed>,
        receipt: &mut CycleReceipt,
    ) -> Option<(WindowId, TimedPacket<Input>, bool)> {
        let started = self.frame_telemetry_enabled().then(CpuTimer::start);
        let (rehit, changed) = if matches!(&input.event, Input::Interaction(_) | Input::Editor(_)) {
            let time = self.scroll_time();
            let window = self.windows.get_mut(&id).expect("input window");
            let rehit = window.has_scroll_tracks() && window.engine.samples_scroll_tracks();
            let gesture = input.timestamps.and_then(|time| window.arbiter.advance_gestures(&window.tree, time.first));
            if let Some(gesture) = gesture {
                routed.push_back(Routed::Intent(id, InteractionIntent::Gesture(gesture)));
            }
            (rehit, window.reconcile_scrolls(&mut self.world, time, true) || gesture.is_some())
        } else {
            (false, false)
        };
        // Settle the sampled scroll geometry before validating the input target.
        let deferred = if changed {
            Some((id, input, rehit))
        } else {
            receipt.delivered |= self.ingress(id, input, rehit, routed);
            None
        };
        if let Some(started) = started {
            self.record_frame_ingress(id, started.elapsed());
        }
        deferred
    }

    fn ingress(&mut self, id: WindowId, mut packet: TimedPacket<Input>, rehit: bool, routed: &mut VecDeque<Routed>) -> bool {
        let time = packet.timestamps.map_or_else(|| self.now(), |time| time.last);
        let window = self.windows.get_mut(&id).expect("input window");
        window.engine.set_interaction_time(time);
        if rehit && let Input::Interaction(event) = &mut packet.event {
            match event {
                InteractionEvent::PointerDown { pos, target, .. } => {
                    let Some(hit) = window.hit_test(*pos) else { return false };
                    *target = hit;
                }
                InteractionEvent::PointerUp { pos, target, .. } => *target = window.hit_test(*pos),
                _ => {}
            }
        }
        let valid = match &packet.event {
            Input::Interaction(InteractionEvent::PointerDown { target, .. }) => {
                window.settled.is_some()
                    && window.tree.contains_target(target.hit)
                    && target.action.is_none_or(|target| window.tree.contains_target(target))
            }
            Input::Interaction(_) => window.settled.is_some(),
            Input::Editor(event) => {
                window.settled.is_some()
                    && EditorSession::active(&window.tree)
                        .is_some_and(|session| session.id() == event.session() && session.editor().document_rev() == event.expected_rev())
            }
            Input::Host(HostReply::FilesDropped { target, files }) => !files.is_empty() && window.file_drop_handler(*target).is_some(),
            Input::Host(HostReply::Paste(event)) => window.settled.is_some() && !event.items.is_empty(),
            Input::Host(
                HostReply::NativeLive { target, .. }
                | HostReply::ScrollChanged { target, .. }
                | HostReply::SemanticAction { target, .. }
                | HostReply::ContextMenuRequested { target }
                | HostReply::ActivateRequested { target },
            ) => window.settled.is_some() && window.tree.contains_target(*target),
            Input::Host(HostReply::FocusChanged { target, .. }) => {
                window.settled.is_some() && target.is_none_or(|target| target.node().is_some() && window.tree.contains_target(target))
            }
            Input::Host(HostReply::ExitFinished(ticket)) => window.tree.accepts_exit(*ticket),
            Input::Host(_) | Input::System(_) => true,
        };
        if valid {
            #[cfg(debug_assertions)]
            if let Some(trace) = &mut self.world.inspection {
                trace.window = Some(id);
            }
            routed.push_back(Routed::Input(id, packet));
        }
        valid
    }

    fn route(&mut self, job: Routed, routed: &mut VecDeque<Routed>) -> bool {
        match job {
            Routed::Input(id, input) => self.route_input(id, input, routed),
            Routed::Intent(id, intent) => self.route_intent(id, intent, routed),
            Routed::ScrollViewport(id, scroll, available) => {
                let used = self.scroll_viewport(id, scroll, available);
                routed.push_front(Routed::ScrollPost(id, scroll, TouchScrollIntent::remaining(available, used)));
                used != Vec2::default()
            }
            Routed::ScrollPost(id, scroll, available) => self.scroll_post(id, scroll, available),
            Routed::FocusEvent(id, node, focused) => {
                let kind = if focused { HandlerKind::Focus } else { HandlerKind::Blur };
                self.invoke_node(id, node, kind, HandlerEvent::Focus { node, focused }).consumed
            }
            Routed::HoverEvent(id, node, hovered) => {
                let current = self.windows.get(&id).is_some_and(|window| {
                    window.tree.is_live(node) && window.tree.node(node).is_some_and(|core| core.state.contains(State::HOVER) == hovered)
                });
                current
                    && (self.deliver_link(id, node, LinkEventKind::Hover(hovered), Modifiers::empty())
                        | self.invoke_node(id, node, HandlerKind::Hover, HandlerEvent::Hover(hovered)).consumed)
            }
            Routed::FocusLeave(id, next, intent) => {
                self.windows.get(&id).is_some_and(|window| window.tree.focus() == next) && self.invoke_intent(id, intent).consumed
            }
            Routed::Command(id, name) => self.invoke_command(id, &name),
        }
    }

    fn route_input(&mut self, id: WindowId, packet: TimedPacket<Input>, routed: &mut VecDeque<Routed>) -> bool {
        let Some(window) = self.windows.get_mut(&id) else { return false };
        match &packet.event {
            Input::Interaction(
                InteractionEvent::PointerDown { .. }
                | InteractionEvent::PointerCancel { .. }
                | InteractionEvent::PointerLeave
                | InteractionEvent::Wheel { .. }
                | InteractionEvent::Gesture(_)
                | InteractionEvent::Key(_)
                | InteractionEvent::BackGesture { .. }
                | InteractionEvent::WindowActive(false),
            )
            | Input::Editor(_)
            | Input::Host(HostReply::ScrollChanged { .. } | HostReply::Paste(_)) => window.tooltip.dismiss(),
            _ => {}
        }
        match packet.event {
            Input::Interaction(event) => {
                let timestamps = packet.timestamps.unwrap_or_else(|| InputTimestamps::new(self.now(), self.now()));
                self.route_interaction(id, event, timestamps, routed)
            }
            Input::Editor(event) => self.route_editor(id, event, routed),
            Input::Host(reply) => self.route_host(id, reply, routed),
            Input::System(event) => match event {
                SystemEvent::OpenUrl(url) => self.invoke_open_url(id, &url),
                SystemEvent::MemoryPressure(pressure) => {
                    self.set_memory_pressure(pressure);
                    true
                }
            },
        }
    }

    fn react(&mut self) -> Result<(), AppError> {
        let tasks = self.tasks.spawner();
        for window in self.windows.values_mut() {
            if let Some(root) = window.root.take() {
                let scope = window.scope;
                root(&mut MountCx { world: &mut self.world, scope, window, tasks: &tasks, current_structure: None });
            }
        }
        for _ in 0..WINDOW_ROUNDS {
            for window in self.windows.values_mut() {
                Self::register_work(&mut self.world, window);
            }
            self.world.flush_derivations();

            let mut added_work = false;
            while let Some(observer) = self.world.next_observer(FlushTier::Structure) {
                let (scope, window) = self.world.owner(observer);
                let Some(window) = window.and_then(|id| self.windows.get_mut(&id)) else { continue };
                let Some(mut structure) = window.structures.remove(&observer) else { continue };
                if window.scope_is_retiring(&self.world, scope) {
                    self.world.retire_node(observer);
                    continue;
                }
                let animation = self.world.animation.remove(&observer);
                if self.world.evaluate_observer(observer, |read| structure.check(read)) == Some(true) {
                    super::animation::scoped(animation, || {
                        structure.build(&mut MountCx {
                            world: &mut self.world,
                            scope,
                            window,
                            tasks: &tasks,
                            current_structure: Some(observer),
                        });
                    });
                    added_work = true;
                }
                window.structures.insert(observer, structure);
            }
            if added_work {
                continue;
            }
            for window in self.windows.values_mut() {
                for (scope, call) in std::mem::take(&mut window.work.before) {
                    if self.world.is_scope_alive(scope) && !window.scope_is_retiring(&self.world, scope) {
                        call(&mut MountCx { world: &mut self.world, scope, window, tasks: &tasks, current_structure: None });
                    }
                }
            }
            if self.windows.values().all(|window| window.work.before.is_empty() && window.work.structures.is_empty()) {
                for window in self.windows.values_mut() {
                    Self::register_work(&mut self.world, window);
                }
                while let Some(observer) = self.world.next_observer(FlushTier::Binding) {
                    let (scope, window) = self.world.owner(observer);
                    let Some(window) = window.and_then(|id| self.windows.get_mut(&id)) else { continue };
                    let Some(mut binding) = window.bindings.remove(&observer) else { continue };
                    if window.is_retiring(binding.node) || window.scope_is_retiring(&self.world, scope) {
                        self.world.retire_node(observer);
                        continue;
                    }
                    let animation = self.world.animation.remove(&observer);
                    if let Some(changes) = self.world.evaluate_observer(observer, |read| (binding.call)(read)) {
                        #[cfg(debug_assertions)]
                        if !changes.is_empty()
                            && let Some(trace) = &mut self.world.inspection
                        {
                            trace.bindings.push(observer);
                        }
                        super::animation::scoped(animation, || {
                            for change in changes {
                                window.stage_change(binding.node, change);
                            }
                        });
                    }
                    window.bindings.insert(observer, binding);
                }
                self.world.flush_watches();
                return Ok(());
            }
        }
        self.diagnostics.push(Diagnostic::new(&codes::FLUSH_RUNAWAY, "Structure repeatedly registered more structure in one cycle"));
        Err(AppError::LayoutLoop)
    }

    fn register_work(world: &mut crate::runtime::arena::ReactiveWorld, window: &mut WindowRuntime) {
        for (scope, observer) in std::mem::take(&mut window.work.structures) {
            let id = world.create_observer(ReactiveKind::Structure, scope, Some(window.id));
            window.structures.insert(id, observer);
        }
        for (scope, binding) in std::mem::take(&mut window.work.bindings) {
            let id = world.create_observer(ReactiveKind::Binding, scope, Some(window.id));
            window.bindings.insert(id, binding);
        }
    }
}
