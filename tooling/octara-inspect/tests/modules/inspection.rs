use super::*;
use octara::module::{HostLifecycleEvent, ModuleEvent, ModuleLifecycleCx, ModuleObservationKind};
use octara_inspect::{Inspector, replay::Replay};
use serde_json::{Value, json};

struct InspectedCall<const PRIVATE: bool>(&'static str);

impl<const PRIVATE: bool> ModuleCall for InspectedCall<PRIVATE> {
    const MODULE: ModuleId = MODULE;
    const METHOD: &'static str = "inspect";
    const SENSITIVE: bool = PRIVATE;
    type Output = &'static str;

    fn inspect_args(&self) -> Option<Value> {
        assert!(!PRIVATE, "sensitive call arguments were inspected");
        Some(json!(self.0))
    }

    fn inspect_output(value: &Self::Output) -> Option<Value> {
        assert!(!PRIVATE, "sensitive call output was inspected");
        Some(json!(value))
    }
}

#[derive(Clone)]
struct InspectedEvent<const PRIVATE: bool>(Rc<str>);

impl<const PRIVATE: bool> ModuleEvent for InspectedEvent<PRIVATE> {
    const MODULE: ModuleId = MODULE;
    const EVENT: &'static str = "changed";
    const SENSITIVE: bool = PRIVATE;

    fn inspect_payload(&self) -> Option<Value> {
        assert!(!PRIVATE, "sensitive event payload was inspected");
        Some(json!(self.0.as_ref()))
    }
}

#[test]
fn replacing_the_inspector_detaches_its_previous_trace() {
    let recording = Rc::new(RefCell::new(Replay::new([11, 29])));
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_trace_recorder(recording.clone()));
    driver.emit_module_event(InspectedEvent::<false>("observed".into())).unwrap();
    assert_eq!(recording.borrow().entries().len(), 1);

    let mut driver = driver.with_inspector(Inspector::default());
    driver.emit_module_event(InspectedEvent::<false>("no longer observed".into())).unwrap();
    assert_eq!(recording.borrow().entries().len(), 1);
}

#[test]
fn host_lifecycle_drains_even_when_background_ingress_is_full() {
    let mut driver = HeadlessDriver::default();
    let visits = driver
        .app_mut()
        .build(|build| {
            let visits = build.signal(0_u32);
            build.on_lifecycle(move |write, event| {
                if *event == HostLifecycleEvent::AppBackground {
                    write.update(visits, |visits| *visits += 1);
                }
            });
            visits
        })
        .unwrap();
    let dispatcher = driver.app().runtime().module_dispatcher();
    let saturated = (0..4096).any(|_| dispatcher.dispatch_lifecycle(HostLifecycleEvent::AppForeground) == Err(ModuleError::Busy));
    assert!(saturated);
    assert!(driver.dispatch_lifecycle(HostLifecycleEvent::AppBackground).unwrap().delivered);
    assert_eq!(driver.app_mut().update(|write| write.get(visits)).unwrap(), 1);
}

#[test]
fn inspection_redacts_sensitive_calls_replies_and_events() {
    let mut driver = HeadlessDriver::default();
    driver.stub_module_call::<InspectedCall<false>>(|request| {
        assert_eq!(request.0, "public argument");
        Ok("public result")
    });
    driver.stub_module_call::<InspectedCall<true>>(|request| {
        assert_eq!(request.0, "private argument");
        Ok("private result")
    });
    let delivered = driver
        .app_mut()
        .build(|b| {
            let delivered = b.signal(Vec::new());
            b.on_module_event::<InspectedEvent<false>>(move |w, event| w.update(delivered, |seen| seen.push(event.0.to_string())));
            b.on_module_event::<InspectedEvent<true>>(move |w, event| w.update(delivered, |seen| seen.push(event.0.to_string())));
            delivered
        })
        .unwrap();

    let observations = Rc::new(RefCell::new(Vec::new()));
    let observed = observations.clone();
    driver.app_mut().runtime_mut().set_module_observer(Some(Box::new(move |entry| observed.borrow_mut().push(entry))));
    let at = Duration::from_millis(42);
    driver.advance_to(at).unwrap();
    let public = driver
        .app_mut()
        .update(|w| w.call_module(InspectedCall::<false>("public argument"), |_, result| assert_eq!(result, Ok("public result"))))
        .unwrap();
    let private = driver
        .app_mut()
        .update(|w| w.call_module(InspectedCall::<true>("private argument"), |_, result| assert_eq!(result, Ok("private result"))))
        .unwrap();
    driver.emit_module_event(InspectedEvent::<false>("public event".into())).unwrap();
    driver.emit_module_event(InspectedEvent::<true>("private event".into())).unwrap();
    assert_eq!(driver.app_mut().update(|w| w.get(delivered)).unwrap(), ["public event", "private event"]);

    use ModuleObservationKind::{Call, Event, Reply};
    let expected = [
        (Call, "inspect", Some(public), "public argument"),
        (Reply, "inspect", Some(public), "public result"),
        (Call, "inspect", Some(private), "[REDACTED]"),
        (Reply, "inspect", Some(private), "[REDACTED]"),
        (Event, "changed", None, "public event"),
        (Event, "changed", None, "[REDACTED]"),
    ];
    let observations = observations.borrow();
    assert_eq!(observations.len(), expected.len());
    for (entry, (kind, name, ticket, payload)) in observations.iter().zip(expected) {
        assert_eq!((entry.at, entry.kind, entry.module.as_str(), entry.name.as_str(), entry.ticket), (at, kind, MODULE.0, name, ticket));
        assert_eq!(entry.payload, Some(json!(payload)));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LifecycleVisit {
    listener: &'static str,
    window: Option<WindowId>,
    event: HostLifecycleEvent,
}

type LifecycleLog = Signal<Vec<LifecycleVisit>>;

fn log_lifecycle(w: &mut WriteCx<'_>, log: LifecycleLog, listener: &'static str, event: &HostLifecycleEvent) {
    if matches!(event, HostLifecycleEvent::DockReopen { .. }) {
        let visit = LifecycleVisit { listener, window: w.window_id(), event: event.clone() };
        w.update(log, |log| log.push(visit));
    }
}

struct LifecycleModule {
    id: ModuleId,
    log: LifecycleLog,
}

impl OctaraModule for LifecycleModule {
    fn id(&self) -> ModuleId {
        self.id
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        if self.id.0 == "test.alpha" {
            let log = self.log;
            cx.build().on_lifecycle(move |w, event| log_lifecycle(w, log, "installed", event));
        }
        Ok(())
    }

    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: &mut ModuleCallCx<'_>) {
        panic!("lifecycle module received a call");
    }

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, cx: &mut ModuleLifecycleCx<'_>) {
        log_lifecycle(cx.write(), self.log, self.id.0, event);
    }
}

#[test]
fn lifecycle_fans_out_deterministically_to_modules_and_live_scopes() {
    let mut driver = HeadlessDriver::default();
    let (log, visible) = driver
        .app_mut()
        .build(|b| {
            let log = b.signal(Vec::new());
            b.on_lifecycle(move |w, event| log_lifecycle(w, log, "app", event));
            (log, b.signal(true))
        })
        .unwrap();
    let windows = driver
        .launch(
            AppDefinition::new()
                .with_module(LifecycleModule { id: ModuleId("test.zeta"), log })
                .with_module(LifecycleModule { id: ModuleId("test.alpha"), log })
                .window(WindowDefinition::new(WindowOptions::default(), move |b| {
                    b.on_lifecycle(move |w, event| log_lifecycle(w, log, "first window", event));
                    show(
                        move |r| r.get(visible),
                        move |b| {
                            b.on_lifecycle(move |w, event| log_lifecycle(w, log, "child", event));
                            hstack()
                        },
                    )
                }))
                .window(WindowDefinition::new(WindowOptions::default(), move |b| {
                    b.on_lifecycle(move |w, event| log_lifecycle(w, log, "second window", event));
                    hstack()
                })),
        )
        .unwrap();
    let [first, second] = windows[..] else { panic!("expected two windows") };
    let event = HostLifecycleEvent::DockReopen { has_visible_windows: true };
    let dispatch = |driver: &mut HeadlessDriver| {
        driver.dispatch_lifecycle(event.clone()).unwrap();
        driver.app_mut().update(|w| w.update(log, std::mem::take)).unwrap()
    };
    let first_delivery = dispatch(&mut driver);
    assert_eq!(dispatch(&mut driver), first_delivery);
    assert!(first_delivery.iter().all(|visit| visit.event == event));
    let mut listeners: Vec<_> = first_delivery.iter().map(|visit| (visit.listener, visit.window)).collect();
    listeners.sort_unstable_by_key(|&(listener, _)| listener);
    assert_eq!(
        listeners,
        [
            ("app", None),
            ("child", Some(first)),
            ("first window", Some(first)),
            ("installed", None),
            ("second window", Some(second)),
            ("test.alpha", None),
            ("test.zeta", None),
        ]
    );

    driver.app_mut().update(|w| w.set(visible, false)).unwrap();
    driver.app_mut().close_window(second).unwrap();
    let surviving: Vec<_> = first_delivery.into_iter().filter(|visit| !matches!(visit.listener, "child" | "second window")).collect();
    assert_eq!(dispatch(&mut driver), surviving);
}
