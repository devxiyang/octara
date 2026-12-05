#![cfg(not(target_arch = "wasm32"))]

use octara::{CycleReceipt, HostReply, Input, InteractionEvent, NodeId, PointerId, PointerKind, Tree, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::headless::core::overlay::{AnchorPosition, DismissableLayer, FocusScope};

fn viewport(height: f32) -> WindowViewport {
    WindowViewport { size: Size::new(320.0, height), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() }
}

struct WindowTest {
    driver: HeadlessDriver,
    id: WindowId,
}

impl WindowTest {
    fn new(view: impl FnOnce(&mut BuildCx<'_>) -> El + 'static) -> Self {
        let mut driver = HeadlessDriver::default();
        let id = driver.app_mut().open_window(WindowOptions { viewport: viewport(240.0), ..Default::default() }, view).unwrap();
        Self { driver, id }
    }

    fn tree(&self) -> &Tree {
        self.driver.app().runtime().window(self.id).unwrap().tree()
    }

    fn node(&self, name: &str) -> NodeId {
        let [node] = self.tree().test_ids(name) else { panic!("expected one node named {name}") };
        *node
    }

    fn send(&mut self, input: Input) -> CycleReceipt {
        self.driver.dispatch(self.id, input).unwrap()
    }

    fn activate(&mut self, name: &str) {
        let target = self.tree().guard(self.node(name));
        assert!(self.send(Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate })).handled);
    }

    fn focus(&mut self, name: &str) {
        let target = Some(self.tree().guard(self.node(name)));
        assert!(self.send(Input::Host(HostReply::FocusChanged { target, visible: true })).handled);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        assert!(self.send(Input::Interaction(InteractionEvent::Key(KeyEvent::new(key, modifiers)))).handled);
    }

    fn focus_is(&self, name: &str) {
        assert_eq!(self.tree().focus(), Some(self.node(name)), "expected focus on {name}");
    }

    fn click(&mut self, pos: Point, name: &str) {
        let target = self.driver.app().runtime().window(self.id).unwrap().hit_test(pos).unwrap();
        assert_eq!(target.hit.node(), Some(self.node(name)));
        let id = PointerId(1);
        let mods = Modifiers::empty();
        let down = InteractionEvent::PointerDown { id, kind: PointerKind::Mouse, target, pos, button: Button::Primary, mods };
        assert!(self.send(Input::Interaction(down)).delivered);
        let target = self.driver.app().runtime().window(self.id).unwrap().hit_test(pos);
        assert!(self.send(Input::Interaction(InteractionEvent::PointerUp { id, target, pos, mods })).delivered);
    }
}

fn button(label: &'static str, name: &'static str, press: impl Fn(&mut WriteCx<'_>) + 'static) -> El {
    text(label).width(110).height(32).test_id(name).semantic_role(SemanticRole::Button).focusable().on_tap(press)
}

#[test]
fn nested_dismissal_routes_only_to_the_front_layer() {
    let mut window = WindowTest::new(|build| {
        let outer = build.signal(false);
        let inner = build.signal(false);
        button("Open outer", "outer-trigger", move |write| write.set(outer, true)).portal_part(
            move |read| read.get(outer),
            move |_| {
                let trigger = button("Open inner", "inner-trigger", move |write| write.set(inner, true));
                let inner_surface = AnchorPosition::new(Placement::RIGHT).attach(
                    trigger,
                    move |read| read.get(inner),
                    move |_| {
                        let panel = vstack().width(110).test_id("inner").child(button("Inner action", "inner-action", |_| {}));
                        DismissableLayer::non_modal()
                            .focus_scope(FocusScope::INITIAL_AND_RESTORE)
                            .bind(panel, move |write| write.set(inner, false))
                    },
                );
                let outer_surface =
                    vstack().width(110).test_id("outer").child(inner_surface).child(button("Outside inner", "outside", |_| {}));
                DismissableLayer::modal().bind(outer_surface, move |write| write.set(outer, false))
            },
        )
    });
    let none = Modifiers::empty();
    window.focus("outer-trigger");
    window.activate("outer-trigger");
    window.activate("inner-trigger");
    window.focus_is("inner-action");

    window.key(Key::Escape, none);
    assert!(window.tree().test_ids("inner").is_empty());
    assert_eq!(window.tree().front_modal(), Some(window.node("outer")));
    window.focus_is("inner-trigger");

    window.activate("inner-trigger");
    window.click(point(20.0, 48.0), "outside");
    assert!(window.tree().test_ids("inner").is_empty());
    assert_eq!(window.tree().front_modal(), Some(window.node("outer")));
    window.focus_is("outside");

    window.key(Key::Escape, none);
    assert!(window.tree().test_ids("outer").is_empty());
    window.focus_is("outer-trigger");
}

#[test]
fn focus_scope_wraps_tab_and_restores_the_opener() {
    let mut window = WindowTest::new(|build| {
        let open = build.signal(false);
        let focus = FocusScope::new(
            FocusTrapFeatures::INITIAL_FOCUS
                | FocusTrapFeatures::TAB_LOCK
                | FocusTrapFeatures::FOCUS_LOCK
                | FocusTrapFeatures::RESTORE_FOCUS,
        );
        let trigger = button("Open", "trigger", move |write| write.set(open, true)).tab_index(-1).portal_part(
            move |read| read.get(open),
            move |_| {
                let surface = vstack().child(button("First", "first", |_| {})).child(button("Last", "last", |_| {}));
                DismissableLayer::non_modal().focus_scope(focus).bind(surface, move |write| write.set(open, false))
            },
        );
        vstack().child(trigger).child(button("Outside", "outside", |_| {}))
    });
    let none = Modifiers::empty();
    window.focus("trigger");
    window.activate("trigger");
    window.focus_is("first");
    window.key(Key::Tab, Modifiers::SHIFT);
    window.focus_is("last");
    window.key(Key::Tab, none);
    window.focus_is("first");

    let target = window.tree().guard(window.node("outside"));
    window.send(Input::Host(HostReply::FocusChanged { target: Some(target), visible: true }));
    window.focus_is("first");
    window.key(Key::Escape, none);
    window.focus_is("trigger");
}

#[test]
fn tracked_anchor_flips_after_a_viewport_change() {
    let mut driver = HeadlessDriver::default();
    let target = driver.app_mut().build(|build| build.signal(AnchorTarget::Point(point(298.0, 132.0)))).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions { viewport: viewport(240.0), ..Default::default() }, move |_| {
            AnchorPosition::new(Placement::BELOW).with_target(target).attach(
                hstack(),
                |_| true,
                |_| hstack().width(84).height(64).test_id("panel"),
            )
        })
        .unwrap();
    let mut window = WindowTest { driver, id };
    let placement = |window: &WindowTest| window.tree().overlay(window.node("panel")).unwrap().placed.unwrap();
    let panel = window.node("panel");
    let below = placement(&window);
    assert_eq!((below.side, below.x, below.y), (Side::Bottom, 228.0, 136.0));

    assert!(window.send(Input::Host(HostReply::ViewportChanged(viewport(170.0)))).handled);
    let above = placement(&window);
    assert_eq!((above.side, above.x, above.y), (Side::Top, 228.0, 64.0));

    window.driver.app_mut().update(|write| write.set(target, AnchorTarget::Point(point(20.0, 40.0)))).unwrap();
    assert_eq!(window.node("panel"), panel);
    let moved = placement(&window);
    assert_eq!((moved.side, moved.x, moved.y), (Side::Bottom, 20.0, 44.0));
}
