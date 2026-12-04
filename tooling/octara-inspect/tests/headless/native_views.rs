use super::{driver, observe, options};
use octara::{
    module::{
        CallTicket, HostSurface, HostSurfaceKind, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleId, ModuleInstallCx,
        ModuleObservationKind, NativeViewEmitter, NativeViewFactory, NativeViewInstance, OctaraModule,
    },
    prelude::*,
};
use octara_core::model::{
    identity::NativeId,
    native::{NativePlacement, TypedNativeProps},
};
use octara_inspect::{
    Inspector,
    replay::{Event, Replay, Step},
};
use serde_json::json;
use std::{any::Any, cell::RefCell, rc::Rc, time::Duration};

const KIND: &str = "test.gauge";

#[derive(Clone)]
struct GaugeProps(u32);

struct Add(u32);
struct GaugeChanged(u32);

#[derive(Default)]
struct GaugeState {
    emitter: Option<NativeViewEmitter>,
    placements: Vec<NativePlacement>,
    updates: Vec<u32>,
    measured: bool,
    destroyed: bool,
}

struct GaugeModule(Rc<RefCell<GaugeState>>);

impl OctaraModule for GaugeModule {
    fn id(&self) -> ModuleId {
        ModuleId(KIND)
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        cx.native_views().register(GaugeFactory(self.0.clone()))
    }

    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: &mut ModuleCallCx<'_>) {
        unreachable!("gauge commands arrive at the mounted view");
    }
}

struct GaugeFactory(Rc<RefCell<GaugeState>>);

impl NativeViewFactory for GaugeFactory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn supports_slot(&self, surface: HostSurfaceKind, slot: NativeSlot) -> bool {
        surface == HostSurfaceKind::Headless && slot == NativeSlot::Underlay
    }

    fn create(
        &mut self,
        surface: HostSurface<'_>,
        _: NativeId,
        _: NativeSlot,
        props: Box<dyn Any>,
        emitter: NativeViewEmitter,
    ) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
        assert_eq!(surface.kind(), HostSurfaceKind::Headless);
        assert!(surface.window().is_some());
        let value = props.downcast::<GaugeProps>().unwrap().0;
        self.0.borrow_mut().emitter = Some(emitter.clone());
        emitter.emit("mounted", GaugeChanged(value), None)?;
        if value == 0 {
            return Err(ModuleError::Unavailable);
        }
        Ok(Box::new(GaugeView { value, emitter, state: self.0.clone() }))
    }
}

struct GaugeView {
    value: u32,
    emitter: NativeViewEmitter,
    state: Rc<RefCell<GaugeState>>,
}

impl NativeViewInstance for GaugeView {
    fn update(&mut self, props: Box<dyn Any>) {
        self.value = props.downcast::<GaugeProps>().unwrap().0;
        self.state.borrow_mut().updates.push(self.value);
    }

    fn place(&mut self, placement: &NativePlacement) {
        self.state.borrow_mut().placements.push(placement.clone());
    }

    fn call(&mut self, _: CallTicket, command: Box<dyn Any>, _: ModuleDispatcher) {
        self.value += command.downcast::<Add>().unwrap().0;
        self.emitter.emit("changed", GaugeChanged(self.value), Some(json!(self.value))).unwrap();
    }

    fn measure(&mut self, _: WindowViewport) -> Option<Size> {
        self.state.borrow_mut().measured = true;
        Some(Size::new(75.0, 35.0))
    }
}

impl Drop for GaugeView {
    fn drop(&mut self) {
        self.state.borrow_mut().destroyed = true;
    }
}

#[test]
fn registered_view_mounts_updates_calls_and_emits_on_the_virtual_clock() {
    let recording = Rc::new(RefCell::new(Replay::new([11, 29])));
    let mut driver = driver().with_inspector(Inspector::default().with_trace_recorder(recording.clone()));
    let launch = |driver: &mut octara_inspect::HeadlessDriver| {
        let state = Rc::new(RefCell::new(GaugeState::default()));
        let (value, events) = driver.app_mut().build(|cx| (cx.signal(5_u32), cx.signal(Vec::new()))).unwrap();
        let definition = AppDefinition::new().with_module(GaugeModule(state.clone())).window(WindowDefinition::new(options(), move |_| {
            typed_native_view(KIND, move |read: &mut ReadCx<'_>| {
                let value = read.get(value);
                TypedNativeProps::new(GaugeProps(value), Some(json!({ "value": value })))
            })
            .native_slot(NativeSlot::Underlay)
            .test_id("gauge")
            .width(80)
            .height(40)
            .on_typed_native(move |write, name, GaugeChanged(value)| {
                let mut log = write.get(events);
                log.push((name, *value));
                write.set(events, log);
            })
        }));
        let [window] = driver.launch(definition).unwrap()[..] else { panic!("expected one headless window") };
        (window, state, value, events)
    };
    let (window, state, value, events) = launch(&mut driver);
    assert_eq!(state.borrow().placements.last().unwrap().rect.w, 80.0);
    assert!(state.borrow().measured);
    let log = |driver: &mut octara_inspect::HeadlessDriver| driver.app_mut().update(|write| write.get(events)).unwrap();
    assert_eq!(log(&mut driver), [("mounted", 5)]);

    driver.app_mut().update(|write| write.set(value, 12)).unwrap();
    let snapshot = observe(&mut driver, window);
    let gauge = snapshot.nodes.iter().find(|node| node.test_id.as_deref() == Some("gauge")).unwrap();
    assert_eq!(gauge.native_props, Some(json!({ "value": 12 })));
    assert_eq!(state.borrow().updates, [12]);
    let queued = driver
        .app_mut()
        .update_window(window, |write| write.send_typed_native_command("gauge", Add(7), Some(json!({ "amount": 7 }))))
        .unwrap();
    assert!(queued);
    driver.advance_to(Duration::from_millis(5)).unwrap();
    assert_eq!(log(&mut driver), [("mounted", 5), ("changed", 19)]);

    let emitter = state.borrow().emitter.clone().unwrap();
    driver.app_mut().close_window(window).unwrap();
    driver.sync_native_views().unwrap();
    assert!(state.borrow().destroyed);
    assert_eq!(emitter.emit("late", GaugeChanged(0), None), Err(ModuleError::Cancelled));
    driver.advance_to(Duration::from_millis(6)).unwrap();
    assert_eq!(log(&mut driver), [("mounted", 5), ("changed", 19)]);

    let recording = recording.borrow();
    let observed: Vec<_> = recording
        .entries()
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::Module(event) if event.module == KIND => Some((event.kind, event.payload.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        observed,
        [
            (ModuleObservationKind::NativeEvent, None),
            (ModuleObservationKind::NativeCommand, Some(&json!({ "amount": 7 }))),
            (ModuleObservationKind::NativeEvent, Some(&json!(19))),
        ]
    );

    let wire = serde_json::to_vec(&*recording).unwrap();
    let decoded: Replay = serde_json::from_slice(&wire).unwrap();
    let mut fresh = super::driver();
    let (fresh_window, fresh_state, _, fresh_events) = launch(&mut fresh);
    assert_eq!(fresh_window, window);
    let steps = fresh.replay(&decoded).unwrap();
    let replayed: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Module(event) if event.module == KIND => Some((event.kind, event.payload.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(replayed, observed);
    assert_eq!(fresh.app_mut().update(|write| write.get(fresh_events)).unwrap(), [("mounted", 5)]);
    assert!(fresh_state.borrow().updates.is_empty());
}

#[test]
fn callbacks_from_a_failed_mount_are_discarded() {
    let mut driver = driver();
    let state = Rc::new(RefCell::new(GaugeState::default()));
    let seen = driver.app_mut().build(|cx| cx.signal(false)).unwrap();
    let definition = AppDefinition::new().with_module(GaugeModule(state)).window(WindowDefinition::new(options(), move |_| {
        typed_native_view(KIND, TypedNativeProps::new(GaugeProps(0), None))
            .native_slot(NativeSlot::Underlay)
            .on_typed_native(move |write, _, _: &GaugeChanged| write.set(seen, true))
    }));
    driver.launch(definition).unwrap();
    driver.advance_to(Duration::from_millis(1)).unwrap();
    assert!(!driver.app_mut().update(|write| write.get(seen)).unwrap());
}

#[test]
fn null_and_ram_frames_publish_identical_headless_logic() {
    use super::{accessible, active_editor, target};
    use octara::runtime::Input;
    use octara_core::model::{
        input::EditorEvent,
        semantics::A11yAction,
        text::{CommitKind, TextEdit},
    };
    use octara_core::runtime::engine::AccessibilityConsumer;
    use octara_inspect::HeadlessDriver;
    use octara_render::frame::{DrawKind, DrawPayload, assets::GlyphAtlasPolicy};

    let run = |mut driver: HeadlessDriver, retains_frame| {
        let state = Rc::new(RefCell::new(GaugeState::default()));
        let definition = AppDefinition::new().with_module(GaugeModule(state.clone())).window(WindowDefinition::new(options(), |cx| {
            let value = cx.signal("initial value".to_owned());
            vstack()
                .width(150)
                .height(105)
                .scroll(octara::Axis::Vertical)
                .test_id("port")
                .child(
                    input()
                        .width(130)
                        .height(32)
                        .shrink(0.0)
                        .value(value)
                        .on_input(move |w, text| w.set(value, text.into()))
                        .test_id("field"),
                )
                .child(
                    typed_native_view(KIND, TypedNativeProps::new(GaugeProps(1), None))
                        .native_slot(NativeSlot::Underlay)
                        .width(80)
                        .height(42)
                        .shrink(0.0)
                        .test_id("gauge"),
                )
                .child(hstack().height(180).shrink(0.0).background(rgb(0x203040)))
        }));
        let window = driver.launch(definition).unwrap()[0];
        driver.app().runtime().window(window).unwrap().set_accessibility_active(AccessibilityConsumer::Inspector, true);
        let field = target(&driver, window, "field");
        let gauge = NativeId::from(target(&driver, window, "gauge").node().unwrap());
        let port = target(&driver, window, "port").node().unwrap();
        accessible(&mut driver, window, field, A11yAction::Focus);
        let editor = active_editor(&mut driver, window);
        let event = EditorEvent::Edit {
            session: editor.session,
            expected_rev: editor.document_rev,
            edit: TextEdit::Commit { text: "selected value".into(), selection: (0, 8), kind: CommitKind::Other },
        };
        assert!(driver.dispatch(window, Input::Editor(event)).unwrap().handled);
        driver.app_mut().update_window(window, |w| w.scroll_to(port, Vec2::new(0.0, 9.0))).unwrap();
        driver.advance_to(Duration::from_millis(16)).unwrap();

        assert_eq!(driver.ram_frame(window).is_some(), retains_frame);
        if let Some((frame, assets)) = driver.ram_frame(window) {
            frame.validate().unwrap();
            assert!(frame.streams.draws.iter().any(|draw| draw.kind() == Some(DrawKind::Cutout)));
            assert!(frame.streams.draws.iter().any(|draw| {
                let Some(DrawPayload::Glyph(glyph)) = draw.decoded_payload() else { return false };
                let side = GlyphAtlasPolicy::page_size() as f32;
                let [x, y] = glyph.uv_min.map(|value| (value * side).round() as u32);
                let [right, bottom] = glyph.uv_max.map(|value| (value * side).round() as u32);
                x > 0 && y > 0 && assets.glyph_mask(glyph.atlas_page, [x - 1, y - 1, right - x + 2, bottom - y + 2]).is_some()
            }));
        }

        let field_id = field.node().unwrap();
        driver
            .with_sampled_frame(window, |sample| {
                let geometry = sample.geometry(field_id).unwrap();
                let hit = sample.hit_test(Point::new(8.0, 12.0)).unwrap();
                assert_eq!(hit.hit, field);
                let selection = sample.selection(field_id).expect("nonempty editor selection");
                let caret = sample.editor_caret().expect("active editor caret");
                let mut a11y = sample.accessibility().expect("active accessibility tree").clone();
                a11y.nodes.sort_unstable_by_key(|(id, _)| *id);
                assert!(a11y.nodes.iter().any(|(id, _)| id.0 == u64::from(field_id.bits())));
                let placement = sample.native_placement(gauge).expect("sampled native view");
                assert!(placement.visible);
                assert_eq!(state.borrow().placements.last(), Some(placement));
                (geometry, hit, selection, caret, a11y, sample.placement_plan.clone())
            })
            .unwrap()
    };

    assert_eq!(run(driver(), false), run(driver().with_ram_frames(), true));
}
