#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::task::Poll;
use std::time::Duration;

use octara::{
    HostReply, Input,
    module::{CallTicket, ModuleCall, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleId, ModuleInstallCx, OctaraModule, WorkerQos},
    prelude::*,
};
use octara_inspect::HeadlessDriver;

#[path = "modules/inspection.rs"]
mod inspection;

const MODULE: ModuleId = ModuleId("test.module");

struct ReadCount(u32);

impl ModuleCall for ReadCount {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "read";
    type Output = u32;
}

struct ReadLabel(Rc<str>);

impl ModuleCall for ReadLabel {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "read";
    type Output = Rc<str>;
}

#[derive(Clone, Default)]
struct TypedModule {
    installs: Rc<Cell<usize>>,
}

impl OctaraModule for TypedModule {
    fn id(&self) -> ModuleId {
        MODULE
    }

    fn install(&mut self, _: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        self.installs.set(self.installs.get() + 1);
        Ok(())
    }

    fn call(&mut self, _: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        if request.is::<ReadCount>() {
            let ReadCount(count) = cx.downcast::<ReadCount>(request).unwrap();
            assert!(matches!(cx.reply::<ReadLabel>(Ok("wrong call type".into())), Err(ModuleError::InvalidArgs(_))));
            cx.reply::<ReadCount>(Ok(count + 1)).unwrap();
        } else {
            let ReadLabel(label) = cx.downcast::<ReadLabel>(request).unwrap();
            cx.reply::<ReadLabel>(Ok(label)).unwrap();
        }
    }
}

#[test]
fn sync_calls_dispatch_by_type_even_when_method_names_match() {
    let mut driver = HeadlessDriver::default();
    let module = TypedModule::default();
    driver.launch(AppDefinition::new().with_module(module.clone())).unwrap();
    let label: Rc<str> = Rc::from("local label");
    let retained_label = label.clone();
    let (count, received) = driver.app_mut().build(|b| (b.signal(None), b.signal(None))).unwrap();
    let (count_ticket, label_ticket) = driver
        .app_mut()
        .update(|w| {
            let count_ticket = w.call_module(ReadCount(41), move |w, result| w.set(count, Some(result.unwrap())));
            let label_ticket = w.call_module(ReadLabel(label), move |w, result| w.set(received, Some(result.unwrap())));
            (count_ticket, label_ticket)
        })
        .unwrap();
    assert_ne!(count_ticket, label_ticket);
    assert_eq!(module.installs.get(), 1);
    let (count, received) = driver.app_mut().update(|w| (w.get(count), w.get(received).unwrap())).unwrap();
    assert_eq!(count, Some(42));
    assert!(Rc::ptr_eq(&retained_label, &received));
}

#[test]
fn duplicate_module_is_rejected_before_installation() {
    let mut driver = HeadlessDriver::default();
    let module = TypedModule::default();
    let error = driver.launch(AppDefinition::new().with_module(module.clone()).with_module(module.clone())).unwrap_err();
    assert_eq!(error, AppError::DuplicateModule(MODULE));
    assert_eq!(module.installs.get(), 0);
}

struct Deferred;

impl ModuleCall for Deferred {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "deferred";
    type Output = u32;
}

struct Notify(u32);

impl ModuleCall for Notify {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "notify";
    type Output = ();
}

#[derive(Clone, Default)]
struct DeferredModule {
    calls: Rc<RefCell<Vec<(CallTicket, ModuleDispatcher)>>>,
    cancelled: Rc<RefCell<Vec<CallTicket>>>,
    notified: Rc<Cell<Option<u32>>>,
}

impl OctaraModule for DeferredModule {
    fn id(&self) -> ModuleId {
        MODULE
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        if request.is::<Notify>() {
            let Notify(value) = cx.downcast::<Notify>(request).unwrap();
            self.notified.set(Some(value));
            cx.reply::<Notify>(Ok(())).unwrap();
        } else {
            cx.downcast::<Deferred>(request).unwrap();
            self.calls.borrow_mut().push((ticket, cx.dispatcher()));
        }
    }

    fn cancel(&mut self, ticket: CallTicket) {
        self.cancelled.borrow_mut().push(ticket);
    }
}

fn press(driver: &mut HeadlessDriver, window: WindowId) {
    let tree = driver.app().runtime().window(window).unwrap().tree();
    let [node] = tree.test_ids("call-module") else { panic!("expected one module action") };
    let target = tree.guard(*node);
    let receipt = driver
        .dispatch(window, Input::Host(HostReply::SemanticAction { target, action: octara_core::model::semantic::SemanticAction::Activate }))
        .unwrap();
    assert!(receipt.delivered && receipt.handled, "{receipt:?}");
}

#[test]
fn ui_action_notifies_module_and_receives_worker_reply_on_ingress() {
    let mut driver = HeadlessDriver::default();
    let module = DeferredModule::default();
    let ticket = Rc::new(Cell::new(None));
    let reply = Rc::new(Cell::new(None));
    let ui_ticket = ticket.clone();
    let ui_reply = reply.clone();
    let window = driver
        .launch(AppDefinition::new().with_module(module.clone()).window(WindowDefinition::new(WindowOptions::default(), move |_| {
            hstack().width(100).height(32).semantic_role(SemanticRole::Button).test_id("call-module").on_tap(move |w| {
                w.notify_module(Notify(7));
                let reply = ui_reply.clone();
                let window = w.window_id();
                let ticket = w.call_module(Deferred, move |w, result| {
                    assert_eq!(w.window_id(), window);
                    reply.set(Some(result.unwrap()));
                });
                ui_ticket.set(Some(ticket));
            })
        })))
        .unwrap()[0];

    press(&mut driver, window);
    assert_eq!(module.notified.get(), Some(7));
    let [(pending, dispatcher)] = module.calls.take().try_into().ok().expect("expected one deferred call");
    assert_eq!(ticket.get(), Some(pending));

    let wake_count = Arc::new(AtomicUsize::new(0));
    let host_wakes = wake_count.clone();
    driver.app_mut().runtime_mut().set_wake(Some(Arc::new(move || {
        host_wakes.fetch_add(1, Ordering::Relaxed);
    })));
    let wakes_before_reply = wake_count.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        dispatcher.resolve::<ReadCount>(pending, Ok(1)).unwrap();
        dispatcher.resolve_erased(pending, Ok(Box::new("mismatched output"))).unwrap();
        dispatcher.resolve::<Deferred>(pending, Ok(23)).unwrap();
    })
    .join()
    .unwrap();
    assert!(wake_count.load(Ordering::Relaxed) > wakes_before_reply);
    assert_eq!(reply.get(), None);
    driver.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(reply.get(), Some(23));
    assert!(module.cancelled.borrow().is_empty());
}

#[test]
fn removing_view_and_closing_window_cancel_only_their_owned_calls() {
    let mut driver = HeadlessDriver::default();
    let module = DeferredModule::default();
    let visible = driver.app_mut().build(|b| b.signal(true)).unwrap();
    let window = driver
        .launch(AppDefinition::new().with_module(module.clone()).window(WindowDefinition::new(WindowOptions::default(), move |_| {
            show(
                move |r| r.get(visible),
                |_| {
                    hstack().width(100).height(32).semantic_role(SemanticRole::Button).test_id("call-module").on_tap(|w| {
                        w.call_module(Deferred, |_, _| panic!("retired view received a late reply"));
                    })
                },
            )
        })))
        .unwrap()[0];
    press(&mut driver, window);
    let window_ticket =
        driver.app_mut().update_window(window, |w| w.call_module(Deferred, |_, _| panic!("closed window received a late reply"))).unwrap();
    let app_reply = Rc::new(Cell::new(None));
    let received = app_reply.clone();
    let app_ticket = driver.app_mut().update(|w| w.call_module(Deferred, move |_, result| received.set(Some(result.unwrap())))).unwrap();
    let [(view_ticket, dispatcher), (actual_window_ticket, _), (actual_app_ticket, _)] =
        module.calls.take().try_into().ok().expect("expected one call from each scope");
    assert_eq!((actual_window_ticket, actual_app_ticket), (window_ticket, app_ticket));
    assert!(module.cancelled.borrow().is_empty());

    driver.app_mut().update(|w| w.set(visible, false)).unwrap();
    assert_eq!(*module.cancelled.borrow(), [view_ticket]);
    dispatcher.resolve::<Deferred>(view_ticket, Ok(1)).unwrap();
    driver.app_mut().runtime_mut().settle().unwrap();

    driver.app_mut().close_window(window).unwrap();
    assert_eq!(*module.cancelled.borrow(), [view_ticket, window_ticket]);
    assert_eq!(app_reply.get(), None);
    dispatcher.resolve::<Deferred>(window_ticket, Ok(2)).unwrap();
    dispatcher.resolve::<Deferred>(app_ticket, Ok(3)).unwrap();
    driver.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(app_reply.get(), Some(3));
    assert_eq!(*module.cancelled.borrow(), [view_ticket, window_ticket]);
}

#[test]
fn dropping_pending_task_call_cancels_while_its_task_is_still_live() {
    let mut driver = HeadlessDriver::default();
    let module = DeferredModule::default();
    driver.launch(AppDefinition::new().with_module(module.clone())).unwrap();
    let finished = Rc::new(Cell::new(None));
    let task_finished = finished.clone();
    let interval = Duration::from_millis(5);
    driver
        .app_mut()
        .build(|b| {
            b.spawn("drop module call", move |task| async move {
                {
                    let mut call = std::pin::pin!(task.call_module(Deferred));
                    poll_fn(|cx| {
                        assert!(call.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    task.sleep(interval).await;
                }
                task_finished.set(Some(task.call_module(Deferred).await.unwrap()));
            });
        })
        .unwrap();
    let [(ticket, dispatcher)] = module.calls.take().try_into().ok().expect("expected one pending task call");
    assert!(module.cancelled.borrow().is_empty());
    driver.advance_to(interval).unwrap();
    assert_eq!(*module.cancelled.borrow(), [ticket]);
    let [(next_ticket, _)] = module.calls.take().try_into().ok().expect("expected the task to start a second call");
    assert_ne!(ticket, next_ticket);
    dispatcher.resolve::<Deferred>(ticket, Ok(4)).unwrap();
    driver.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(finished.get(), None);
    dispatcher.resolve::<Deferred>(next_ticket, Ok(5)).unwrap();
    driver.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(finished.get(), Some(5));
    assert_eq!(*module.cancelled.borrow(), [ticket]);
}

struct ScheduledLabel {
    delay: Duration,
    label: Rc<str>,
}

impl ModuleCall for ScheduledLabel {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "scheduled_label";
    type Output = Rc<str>;
}

struct WorkerValue(Box<dyn FnOnce() -> u32 + Send>);

impl ModuleCall for WorkerValue {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "worker_value";
    type Output = u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scheduling {
    Started(CallTicket),
    Finished(CallTicket),
    Dropped(CallTicket),
    Cancelled(CallTicket),
}

#[derive(Clone, Default)]
struct SchedulingModule {
    steps: Rc<RefCell<Vec<Scheduling>>>,
}

impl OctaraModule for SchedulingModule {
    fn id(&self) -> ModuleId {
        MODULE
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        if request.is::<WorkerValue>() {
            let WorkerValue(work) = cx.downcast::<WorkerValue>(request).unwrap();
            cx.run_worker::<WorkerValue>(ticket, WorkerQos::Utility, move || Ok(work())).unwrap();
        } else {
            let ScheduledLabel { delay, label } = cx.downcast::<ScheduledLabel>(request).unwrap();
            let steps = self.steps.clone();
            cx.run_async::<ScheduledLabel, _>(ticket, move |task| async move {
                steps.borrow_mut().push(Scheduling::Started(ticket));
                let _finished = std::mem::DropGuard::new(steps.clone(), move |steps| {
                    steps.borrow_mut().push(Scheduling::Dropped(ticket));
                });
                task.sleep(delay).await;
                steps.borrow_mut().push(Scheduling::Finished(ticket));
                Ok(label)
            })
            .unwrap();
        }
    }

    fn cancel(&mut self, ticket: CallTicket) {
        self.steps.borrow_mut().push(Scheduling::Cancelled(ticket));
    }
}

#[test]
fn module_async_task_replies_at_its_deadline_with_a_local_output() {
    let module = SchedulingModule::default();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module.clone())).unwrap();
    let (send, received) = mpsc::channel();
    let delay = Duration::from_millis(10);
    let label: Rc<str> = "local async output".into();
    let expected = label.clone();
    let ticket = driver
        .app_mut()
        .update(|w| w.call_module(ScheduledLabel { delay, label }, move |_, result| send.send(result.unwrap()).unwrap()))
        .unwrap();
    assert_eq!(*module.steps.borrow(), [Scheduling::Started(ticket)]);
    driver.advance_to(delay - Duration::from_millis(1)).unwrap();
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
    driver.advance_to(delay).unwrap();
    assert!(Rc::ptr_eq(&received.try_recv().unwrap(), &expected));
    assert_eq!(*module.steps.borrow(), [Scheduling::Started(ticket), Scheduling::Finished(ticket), Scheduling::Dropped(ticket)]);
}

#[test]
fn module_worker_uses_the_app_pool_and_replies_on_the_app_thread() {
    let mut driver = HeadlessDriver::default();
    driver.app_mut().runtime_mut().set_worker_pool(octara::runtime::task::WorkerPool::native());
    driver.launch(AppDefinition::new().with_module(SchedulingModule::default())).unwrap();
    let (wake, woken) = mpsc::channel();
    driver.app_mut().runtime_mut().set_wake(Some(Arc::new(move || {
        let _ = wake.send(());
    })));
    let (release, wait) = mpsc::channel();
    let (reply, received) = mpsc::channel();
    let app_thread = std::thread::current().id();
    driver
        .app_mut()
        .update(|w| {
            let work = WorkerValue(Box::new(move || {
                wait.recv().unwrap();
                assert_ne!(std::thread::current().id(), app_thread);
                42
            }));
            w.call_module(work, move |_, result| {
                assert_eq!(std::thread::current().id(), app_thread);
                reply.send(result).unwrap();
            });
        })
        .unwrap();
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
    while woken.try_recv().is_ok() {}
    release.send(()).unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    driver.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(received.try_recv(), Ok(Ok(42)));
}

#[test]
fn dropping_a_caller_prevents_the_module_task_from_polling_in_the_same_batch() {
    let module = SchedulingModule::default();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module.clone())).unwrap();
    let delay = Duration::from_millis(10);
    let caller_alive = Rc::new(Cell::new(false));
    let reached = caller_alive.clone();
    driver
        .app_mut()
        .build(|b| {
            b.spawn("drop caller before the async module resumes", move |task| async move {
                {
                    let call = ScheduledLabel { delay, label: "cancelled".into() };
                    let mut call = std::pin::pin!(task.call_module(call));
                    poll_fn(|cx| {
                        assert!(call.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    task.sleep(delay).await;
                }
                reached.set(true);
                task.sleep(delay).await;
            });
        })
        .unwrap();
    let ticket = match module.steps.borrow().as_slice() {
        [Scheduling::Started(ticket)] => *ticket,
        _ => panic!("expected a waiting module task"),
    };

    driver.advance_to(delay).unwrap();
    assert!(caller_alive.get());
    assert_eq!(*module.steps.borrow(), [Scheduling::Started(ticket), Scheduling::Dropped(ticket), Scheduling::Cancelled(ticket)]);
}

#[test]
fn closing_a_window_cancels_its_running_module_task() {
    let module = SchedulingModule::default();
    let mut driver = HeadlessDriver::default();
    let window = driver
        .launch(AppDefinition::new().with_module(module.clone()).window(WindowDefinition::new(WindowOptions::default(), |_| hstack())))
        .unwrap()[0];
    let delay = Duration::from_millis(10);
    let ticket = driver
        .app_mut()
        .update_window(window, |w| {
            w.call_module(ScheduledLabel { delay, label: "retired window".into() }, |_, _| panic!("late module completion"))
        })
        .unwrap();
    assert_eq!(*module.steps.borrow(), [Scheduling::Started(ticket)]);
    driver.app_mut().close_window(window).unwrap();
    driver.advance_to(delay).unwrap();
    assert_eq!(*module.steps.borrow(), [Scheduling::Started(ticket), Scheduling::Dropped(ticket), Scheduling::Cancelled(ticket)]);
}
