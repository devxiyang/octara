#![cfg(not(target_arch = "wasm32"))]

use octara::{
    HostReply, Input, InteractionEvent, NodeId, PointerId, PointerKind, Tree, WindowRuntime,
    model::paint::CanvasOp,
    prelude::{Button, *},
};
use octara_inspect::{AgentAction, AgentCommand, AgentRequest, HeadlessDriver};
use octara_kit::{ControlSize, button, icons};

struct Mounted {
    driver: HeadlessDriver,
    id: WindowId,
}

impl Mounted {
    fn new<V: IntoView>(mut driver: HeadlessDriver, view: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Self {
        let id = driver.app_mut().open_window(WindowOptions::default(), view).unwrap();
        Self { driver, id }
    }

    fn window(&self) -> &WindowRuntime {
        self.driver.app().runtime().window(self.id).unwrap()
    }

    fn tree(&self) -> &Tree {
        self.window().tree()
    }

    fn node(&self, name: &str) -> NodeId {
        let [node] = self.tree().test_ids(name) else { panic!("expected one node named {name}") };
        *node
    }

    fn update<R>(&mut self, update: impl FnOnce(&mut WriteCx<'_>) -> R) -> R {
        self.driver.app_mut().update_window(self.id, update).unwrap()
    }

    fn focus(&mut self, name: &str) -> bool {
        let target = Some(self.tree().guard(self.node(name)));
        self.send(Input::Host(HostReply::FocusChanged { target, visible: true }))
    }

    fn key(&mut self, key: Key) -> bool {
        self.send(Input::Interaction(InteractionEvent::Key(KeyEvent::new(key, Modifiers::empty()))))
    }

    fn send(&mut self, input: Input) -> bool {
        self.driver.dispatch(self.id, input).unwrap().handled
    }

    fn act(&mut self, target: &str, action: AgentAction) -> bool {
        let target = self.tree().guard(self.node(target));
        let receipt = self.driver.execute(AgentRequest::new(Some(self.id), AgentCommand::Act { target, action }));
        assert!(receipt.ok, "{receipt:?}");
        receipt.handled.unwrap_or_default()
    }
}

#[test]
fn loading_button_retains_content_geometry_and_blocks_activation() {
    let mut driver = HeadlessDriver::default();
    let (loading, disabled, presses) = driver.app_mut().build(|build| (build.signal(false), build.signal(false), build.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        hstack().child(
            button("Deploy changes")
                .primary()
                .control_size(ControlSize::Small)
                .leading(icon(icons::ROCKET.into()).test_id("deploy-icon"))
                .trailing(icon(icons::CARET_RIGHT.into()))
                .loading(loading)
                .disabled(disabled)
                .test_id("deploy")
                .on_tap(move |write| write.update(presses, |count| *count += 1)),
        )
    });
    let target = mounted.node("deploy");
    let guard = mounted.tree().guard(target);
    let leading = mounted.node("deploy-icon");
    let bounds = mounted.window().geometry(target).unwrap().rect;
    let pos = point(bounds.x + bounds.w * 0.5, bounds.y + bounds.h * 0.5);
    let tap = AgentAction::Tap { pos, modifiers: Modifiers::empty() };
    let semantic = AgentAction::Semantic { action: SemanticAction::Activate };
    let default_activation = |mounted: &mut Mounted| mounted.send(Input::Host(HostReply::ActivateRequested { target: guard }));
    let spinner_fills = |mounted: &Mounted| {
        let tree = mounted.tree();
        tree.subtree(target)
            .filter_map(|node| tree.canvas(node))
            .flatten()
            .filter_map(|op| match op {
                CanvasOp::Path { fill, .. } => Some(*fill),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    assert!(mounted.focus("deploy"));
    assert!(spinner_fills(&mounted).is_empty());
    mounted.update(|write| write.set(loading, true));
    assert_eq!(spinner_fills(&mounted), [ColorToken::OnAccent.alpha(0.28).into(), ColorToken::OnAccent.into()]);
    assert_eq!(mounted.node("deploy"), target);
    assert_eq!(mounted.node("deploy-icon"), leading);
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);
    assert!(mounted.tree().is_busy(target));
    assert!(!mounted.tree().is_disabled(target));
    assert_eq!(mounted.tree().visual(target).opacity, 0.88);
    assert!(mounted.tree().node(target).unwrap().state.contains(State::FOCUS_VISIBLE));
    assert_eq!(mounted.tree().focus(), Some(target));
    assert!(!mounted.key(Key::Enter));
    assert!(!mounted.key(Key::Space));
    assert!(!mounted.act("deploy", semantic.clone()));
    assert!(!default_activation(&mut mounted));
    mounted.act("deploy", tap.clone());
    assert_eq!(mounted.update(|write| write.get(presses)), 0);

    mounted.update(|write| write.set(disabled, true));
    assert!(mounted.tree().is_busy(target));
    assert!(mounted.tree().is_disabled(target));
    assert_eq!(mounted.tree().visual(target).opacity, 0.5);
    mounted.update(|write| write.set(loading, false));
    assert!(!mounted.tree().is_busy(target));
    assert!(mounted.tree().is_disabled(target));
    assert_eq!(mounted.tree().visual(target).opacity, 0.5);
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);

    mounted.update(|write| write.set(disabled, false));
    let id = PointerId(1);
    let down = AgentAction::PointerDown { id, pointer: PointerKind::Mouse, pos, button: Button::Primary, modifiers: Modifiers::empty() };
    let up = AgentAction::PointerUp { id, pos, modifiers: Modifiers::empty() };
    let is_pressed = |mounted: &Mounted| mounted.tree().node(target).unwrap().state.contains(State::PRESSED);
    mounted.act("deploy", down.clone());
    assert!(is_pressed(&mounted));
    mounted.update(|write| write.set(loading, true));
    assert!(!is_pressed(&mounted));
    mounted.update(|write| write.set(loading, false));
    mounted.act("deploy", up.clone());

    mounted.update(|write| write.set(loading, true));
    mounted.act("deploy", down);
    assert!(!is_pressed(&mounted));
    mounted.update(|write| write.set(loading, false));
    mounted.act("deploy", up);
    assert_eq!(mounted.update(|write| write.get(presses)), 0);

    assert_eq!(mounted.tree().visual(target).opacity, 1.0);
    assert!(mounted.act("deploy", tap));
    assert!(mounted.focus("deploy"));
    assert!(mounted.key(Key::Enter));
    assert!(mounted.key(Key::Space));
    assert!(mounted.act("deploy", semantic));
    assert!(default_activation(&mut mounted));
    assert_eq!(mounted.update(|write| write.get(presses)), 5);
}

#[test]
fn busy_ancestor_blocks_activation_without_removing_focus_or_the_semantic_node() {
    let mut driver = HeadlessDriver::default();
    let (busy, presses) = driver.app_mut().build(|build| (build.signal(true), build.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        hstack().busy(busy).child(button("Publish").test_id("publish").on_tap(move |write| write.update(presses, |count| *count += 1)))
    });
    let target = mounted.node("publish");
    let guard = mounted.tree().guard(target);
    let bounds = mounted.window().geometry(target).unwrap().rect;
    let pos = point(bounds.x + bounds.w * 0.5, bounds.y + bounds.h * 0.5);
    let tap = AgentAction::Tap { pos, modifiers: Modifiers::empty() };
    assert!(mounted.focus("publish"));
    assert!(!mounted.key(Key::Enter));
    assert!(!mounted.send(Input::Host(HostReply::SemanticAction { target: guard, action: SemanticAction::Activate })));
    mounted.act("publish", tap.clone());
    let snapshot = mounted.driver.app_mut().semantic_snapshot(mounted.id).unwrap();
    let control = snapshot.nodes.iter().find(|node| node.target == guard).unwrap();
    assert!(control.actions.is_empty());
    assert_eq!(control.data.as_ref().unwrap()["busy"], true);
    assert_eq!(mounted.update(|write| write.get(presses)), 0);

    mounted.update(|write| write.set(busy, false));
    assert_eq!(mounted.tree().focus(), Some(target));
    assert!(mounted.act("publish", tap));
    assert_eq!(mounted.update(|write| write.get(presses)), 1);
}
