use super::*;
use crate::{
    AgentCommand, AgentRequest, HeadlessDriver, TraceRecorder,
    replay::{self, ClockMode, Event, HostEvent},
};
use octara::{
    module::{ModuleCall, ModuleError, ModuleId},
    prelude::*,
    runtime::Input,
};
use octara_core::model::{
    input::{
        ContactTarget, EditorEvent, HostReply, InputTimestamps, InteractionEvent, Key, KeyEvent, PointerId, PointerKind, TextEdit,
        TimedPacket,
    },
    memory::MemoryPressure,
    system::{SystemEvent, UrlPayload, UrlSource},
};
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

const ENTRY: &str = "fixture::startup";

struct ReadValue;

impl ModuleCall for ReadValue {
    const MODULE: ModuleId = ModuleId("test.repro");
    const METHOD: &'static str = "value";
    type Output = u64;

    fn inspect_output(value: &u64) -> Option<Value> {
        Some(json!(value))
    }
}

struct HeadingKey;
impl EnvKey for HeadingKey {
    type Value = Signal<String>;
}

fn definition(native_reply: Option<u64>) -> AppDefinition {
    let viewport = WindowViewport { size: Size::new(180.0, 100.0), scale: 1.25, ..Default::default() };
    AppDefinition::new()
        .state_schema("fixture/1")
        .startup(move |app| {
            app.runtime_mut().init_deterministic_random(0x627c);
            app.build(|cx| {
                let heading = cx.persisted("heading", || "New".to_owned());
                cx.provide_env::<HeadingKey>(heading);
            })?;
            if let Some(value) = native_reply {
                app.runtime_mut().stub_module_call::<ReadValue>(move |_| Ok(value));
            }
            Ok(())
        })
        .window(WindowDefinition::new(WindowOptions { viewport, persistence_key: Some("fixture".into()), ..Default::default() }, |cx| {
            let random = cx.deterministic_random().unwrap();
            let heading = cx.env_key::<HeadingKey>().unwrap();
            let initial = cx.persisted("label", || "Initial".to_owned());
            let answer = cx.signal(0u64);
            let width = 20 + (random.next_u64() % 30) as i32;
            vstack()
                .child(hstack().width(width).height(20).background(rgb(0x0a55fd)).test_id("action").on_tap(move |w| {
                    let noise = random.next_u64() & 31;
                    w.call_module(ReadValue, move |w, result| {
                        if let Ok(value) = result {
                            w.set(answer, value + noise);
                        }
                    });
                }))
                .child(text(move |r: &mut ReadCx<'_>| format!("{} {}", r.get(heading), r.get(answer))))
                .child(input().test_id("editor").value(initial).on_input(move |w, value| w.set(initial, value.into())))
        }))
}

fn record() -> Archive {
    let mut driver = HeadlessDriver::with_namespace([125, 306], Default::default());
    let runtime = driver.app_mut().runtime_mut();
    runtime.advance_host_to(Duration::from_millis(3)).unwrap();
    runtime.set_system_preferences(SystemPreferences { reduced_motion: true, ..Default::default() }).unwrap();
    runtime.enable_frame_telemetry();
    runtime.init_deterministic_random(0x5e5e).next_u64();
    let mut initial = Initial::capture(driver.app());
    let mut previous = HeadlessDriver::default();
    previous.app_mut().runtime_mut().set_state_schema("fixture/1");
    previous.app_mut().build(|cx| cx.persisted("heading", || "Restored".to_owned())).unwrap();
    initial.restart = previous.app().export_persisted();
    let trace = Rc::new(RefCell::new(Replay::new(initial.namespace)));
    let observed = Rc::clone(&trace);
    driver.app_mut().runtime_mut().set_module_observer(Some(Box::new(move |observation| {
        observed.borrow_mut().record(replay::Entry { at: observation.at, event: Event::Module(observation) });
    })));

    let prepared = definition(Some(309)).prepare(driver.app_mut(), Some(initial.restart.clone())).unwrap();
    let system = SystemEvent::MemoryPressure(MemoryPressure::Normal);
    trace.borrow_mut().record(replay::system_entry(driver.app(), None, &system));
    let early = driver.app_mut().dispatch_system(None, system).unwrap();
    let mut cycles = vec![CycleRecord::new(driver.app().runtime().now(), early)];
    let window = prepared.mount(driver.app_mut(), |_| {}).unwrap()[0];
    driver.app_mut().runtime_mut().set_window_frame_interval(window, Duration::from_nanos(1_000_000_000 / 60));
    initial.capture_mount(driver.app(), trace.borrow().entries().len());
    driver.sync_native_views().unwrap();

    let lifecycle = octara::module::HostLifecycleEvent::AppForeground;
    trace.borrow_mut().record(replay::lifecycle_entry(driver.app(), &lifecycle));
    let lifecycle = driver.app_mut().runtime_mut().dispatch_lifecycle(lifecycle).unwrap();
    cycles.push(CycleRecord::new(driver.app().runtime().now(), lifecycle));

    trace.borrow_mut().record(replay::host_entry(driver.app(), HostEvent::UseDisplayFrames(window)));
    driver.app_mut().runtime_mut().use_display_frames(window);
    let at = Duration::from_millis(25);
    let interval = Duration::from_nanos(8_333_333);
    trace.borrow_mut().record(replay::host_entry(driver.app(), HostEvent::DisplayFrame { window, time: at, interval }));
    driver.app_mut().runtime_mut().set_window_frame_interval(window, interval);
    driver.app_mut().runtime_mut().display_frame(window, at);

    let tree = driver.app().runtime().window(window).unwrap().tree();
    let target = tree.guard(tree.test_ids("action")[0]);
    let editor = tree.guard(tree.test_ids("editor")[0]);
    let pos = Point::new(12.0, 12.0);
    let contact = ContactTarget { hit: target, action: Some(target) };
    let id = PointerId(17);
    let inputs = [
        TimedPacket::at(
            Input::Interaction(InteractionEvent::PointerDown {
                id,
                kind: PointerKind::Mouse,
                target: contact,
                pos,
                button: Default::default(),
                mods: Default::default(),
            }),
            Some(Duration::from_millis(20)),
        ),
        TimedPacket {
            event: Input::Interaction(InteractionEvent::PointerMove { id, pos, mods: Default::default() }),
            timestamps: Some(InputTimestamps::new(Duration::from_millis(21), Duration::from_millis(24))),
        },
        TimedPacket::at(
            Input::Interaction(InteractionEvent::PointerUp { id, target: Some(contact), pos, mods: Default::default() }),
            Some(at),
        ),
        TimedPacket::at(Input::Host(HostReply::FocusChanged { target: Some(editor), visible: true }), Some(at)),
    ];
    trace.borrow_mut().record(replay::frame_entry(driver.app(), window, &inputs, Some(at), Some(true)));
    driver.app_mut().runtime_mut().set_keyboard_open(window, true);
    let frame = driver.app_mut().runtime_mut().dispatch_timed_frame_inputs(window, inputs, Some(at)).unwrap();
    driver.sync_native_views().unwrap();
    cycles.push(CycleRecord::new(driver.app().runtime().now(), frame));

    let receipt = driver.execute(AgentRequest::new(Some(window), AgentCommand::Observe));
    let editor = receipt.snapshot.unwrap().editor.unwrap();
    let input = Input::Editor(EditorEvent::Edit {
        session: editor.session,
        expected_rev: editor.document_rev,
        edit: TextEdit::Insert { text: "Replay".into(), replacement: Some(0..7) },
    });
    trace.borrow_mut().record_input(driver.app(), window, &input);
    let edit = driver.dispatch(window, input).unwrap();
    cycles.push(CycleRecord::new(driver.app().runtime().now(), edit));

    let input = Input::Interaction(InteractionEvent::Key(KeyEvent::new(Key::Escape, Default::default())));
    trace.borrow_mut().record_input(driver.app(), window, &input);
    let key = driver.dispatch(window, input).unwrap();
    cycles.push(CycleRecord::new(driver.app().runtime().now(), key));

    let to = Duration::from_millis(31);
    trace.borrow_mut().record(replay::clock_entry(driver.app(), to, ClockMode::Settle));
    let time = driver.advance_to(to).unwrap();
    cycles.push(CycleRecord::new(driver.app().runtime().now(), time));
    driver.app_mut().runtime_mut().set_module_observer(None);
    let trace = Rc::try_unwrap(trace).unwrap().into_inner();
    let reference = driver.repro_reference().unwrap();
    assert!(reference.windows.iter().all(|window| window.telemetry.as_ref().is_some_and(|telemetry| !telemetry.frames.is_empty())));
    Archive { app: ENTRY.into(), initial, trace, cycles, reference }
}

#[test]
fn archive_round_trips_and_repeatedly_verifies_layout_cycles_and_recorded_module_reply() {
    let archive = record();
    let expected_window = &archive.reference.windows[0];
    assert_ne!(expected_window.layout, [0; 32]);
    assert_ne!(expected_window.observation, [0; 32]);
    assert_eq!(expected_window.pixels, None);
    assert_eq!(archive.initial.clock, Duration::from_millis(3));
    let mut expected_random = RandomState::from_seed(0x5e5e);
    expected_random.next_u64();
    assert_eq!(archive.initial.random, Some(expected_random));
    let mut encoded = Vec::new();
    archive.write(&mut encoded).unwrap();
    assert!(encoded.len() < serde_json::to_vec(&archive).unwrap().len());
    let decoded = Archive::read(&encoded[..]).unwrap();
    assert_eq!(decoded, archive);
    assert!(Archive::read(&encoded[..encoded.len() - 2]).is_err());
    let verify = |archive: &Archive| {
        archive.verify_with(ENTRY, definition(None), |app, _, mocks| {
            mocks.stub::<ReadValue>(app, |payload| payload.and_then(Value::as_u64).ok_or(ModuleError::Unavailable))
        })
    };
    let first = verify(&decoded).unwrap();
    let second = verify(&decoded).unwrap();
    assert_eq!(first, second);
    assert_eq!(decoded.verify(ENTRY, definition(Some(309))).unwrap(), first);
    assert_eq!(first.cycles, 6);
    assert_eq!(first.module_observations, 2);
    assert!(decoded.verify("fixture::other", definition(None)).is_err());

    let mut bad = decoded.clone();
    bad.reference.windows[0].pixels = Some([1; 32]);
    assert!(matches!(verify(&bad), Err(ReproError::Invalid("pixel verification requires an offscreen GPU readback provider"))));
    let mut bad = decoded.clone();
    bad.reference.windows[0].layout[0] ^= 1;
    assert!(matches!(verify(&bad), Err(ReproError::Divergence { component: "layout", index: 0 })));
    let mut bad = decoded.clone();
    bad.initial.restart.values.clear();
    assert!(matches!(verify(&bad), Err(ReproError::Divergence { component: "tree observation", index: 0 })));
    let mut bad = decoded;
    bad.cycles[0].rounds += 1;
    assert!(matches!(verify(&bad), Err(ReproError::Divergence { component: "cycle receipts", index: 0 })));
}

#[test]
fn captured_inputs_have_explicit_ingress_channels_and_accept_the_original_wire_shape() {
    let archive = record();
    let mut trace = serde_json::to_value(&archive.trace).unwrap();
    let mut channels = std::collections::BTreeSet::new();
    for entry in trace["entries"].as_array_mut().unwrap() {
        if let Some(channel) = entry.as_object_mut().unwrap().remove("channel") {
            channels.insert(channel.as_str().unwrap().to_owned());
        }
        if let Some(frame) = entry["event"].get_mut("frame") {
            for input in frame["inputs"].as_array_mut().unwrap() {
                let channel = input.as_object_mut().unwrap().remove("channel").unwrap();
                channels.insert(channel.as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(channels.into_iter().collect::<Vec<_>>(), ["ime", "key", "pointer", "system"]);
    assert_eq!(serde_json::from_value::<Replay>(trace.clone()).unwrap(), archive.trace);
    for entry in trace["entries"].as_array_mut().unwrap() {
        if let Some(frame) = entry["event"].get_mut("frame") {
            let movement = &mut frame["inputs"].as_array_mut().unwrap()[1];
            assert_eq!(movement.as_object_mut().unwrap().remove("first_at"), Some(json!(Duration::from_millis(21))));
        }
    }
    let original = Archive { trace: serde_json::from_value::<Replay>(trace).unwrap(), ..archive };
    original.verify(ENTRY, definition(Some(309))).unwrap();
}

#[test]
fn archive_denies_exact_verification_when_a_private_system_input_was_filtered() {
    let mut archive = record();
    let mut driver = HeadlessDriver::with_namespace(archive.initial.namespace, Default::default());
    driver.advance_to(archive.reference.at).unwrap();
    let system = SystemEvent::OpenUrl(UrlPayload::new("fixture://private-credential", UrlSource::Platform).unwrap());
    archive.trace.record(replay::system_entry(driver.app(), None, &system));
    let trace = serde_json::to_string(&archive.trace).unwrap();
    assert!(!trace.contains("private-credential"));
    assert!(matches!(archive.verify(ENTRY, definition(Some(309))), Err(ReproError::Redacted { count: 1 })));
}

#[test]
fn frame_recording_cannot_capture_keys_after_focus_moves_to_a_sensitive_field() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |_| {
            vstack().child(input().autofocus().test_id("public")).child(input().sensitive().test_id("private"))
        })
        .unwrap();
    let tree = driver.app().runtime().window(window).unwrap().tree();
    assert_eq!(tree.focus(), Some(tree.test_ids("public")[0]));
    let target = tree.guard(tree.test_ids("private")[0]);
    let inputs = [
        TimedPacket::at(Input::Host(HostReply::FocusChanged { target: Some(target), visible: true }), None),
        TimedPacket::at(Input::Interaction(InteractionEvent::Key(KeyEvent::new(Key::Char('z'), Modifiers::empty()))), None),
    ];
    let entry = replay::frame_entry(driver.app(), window, &inputs, None, None);
    assert!(matches!(entry.event, Event::Frame { .. }));
    assert_eq!(entry.event.redactions(), 1);
    let entry = replay::frame_entry(driver.app(), window, &inputs[1..], None, None);
    assert_eq!(entry.event.redactions(), 1);
}
