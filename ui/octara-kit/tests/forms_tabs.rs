#![cfg(not(target_arch = "wasm32"))]

use octara::{Input, InteractionEvent, prelude::*};
use octara_inspect::{AgentAction, AgentCommand, AgentRequest, HeadlessDriver, TargetRef, protocol::TreeSnapshot};
use octara_kit::headless::{
    action::toggle::ToggleState,
    core::numeric::Range,
    data::progress::ProgressState,
    input::checkbox::CheckboxState,
    input::field::{FieldState, FieldsetState, control, description, field, fieldset, label},
    input::slider::SliderState,
    input::switch::SwitchState,
    nav::tabs::{Activation, Orientation, TabsState},
};
use octara_pipeline::{NativeEngine, NativeEngineConfig, a11y::node_identity};

fn driver() -> HeadlessDriver {
    HeadlessDriver::new(NativeEngineConfig { check_a11y_cache: true, ..Default::default() })
}

fn lookup(driver: &HeadlessDriver, window: WindowId, name: &str) -> TargetRef {
    let tree = driver.app().runtime().window(window).unwrap().tree();
    tree.guard(tree.test_ids(name)[0])
}

fn action(driver: &mut HeadlessDriver, window: WindowId, name: &str, action: AgentAction) {
    let target = lookup(driver, window, name);
    let receipt = driver.execute(AgentRequest::new(Some(window), AgentCommand::Act { target, action: action }));
    assert!(receipt.ok && receipt.handled == Some(true), "{receipt:?}");
}

fn key(driver: &mut HeadlessDriver, window: WindowId, key: Key) {
    let event = InteractionEvent::Key(KeyEvent::new(key, Modifiers::empty()));
    assert!(driver.dispatch(window, Input::Interaction(event)).unwrap().handled);
}

fn observe(driver: &mut HeadlessDriver, window: WindowId) -> TreeSnapshot {
    driver.execute(AgentRequest::new(Some(window), AgentCommand::Observe)).snapshot.unwrap()
}

#[test]
fn field_updates_the_accessible_name_on_the_same_editor_and_inherits_disabled_state() {
    let mut app = App::new(|_, _| Box::new(NativeEngine::new(Default::default())));
    let (name, disabled) = app.build(|build| (build.signal(String::from("Name")), build.signal(false))).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |build| {
            let group = FieldsetState::new(build, disabled);
            fieldset(hstack().test_id("fieldset"), group, move |build| {
                let field_state = FieldState::new(build, false);
                field(hstack().test_id("field"), field_state, move |build| {
                    View::fragment([
                        label(build, text(name).test_id("label")).into_view(),
                        description(build, text("Use the full name").test_id("description")).into_view(),
                        control(build, input().test_id("editor").value("Original")).tooltip("Optional hint").into_view(),
                    ])
                })
            })
        })
        .unwrap();

    let window_state = app.runtime().window(window).unwrap();
    window_state.set_accessibility_active(octara::runtime::engine::AccessibilityConsumer::Inspector, true);
    let tree = window_state.tree();
    let [editor, label, description, field] = ["editor", "label", "description", "field"].map(|name| tree.test_ids(name)[0]);
    assert_eq!(tree.children(field), [label, description, editor]);
    let editor_target = tree.guard(editor);
    let get_name = |app: &App| {
        let engine = app.runtime().window(window).unwrap().host_engine::<NativeEngine>().unwrap();
        let snapshot = engine.snapshot_full().unwrap();
        let (_, editor) = snapshot.nodes.iter().find(|(id, _)| *id == node_identity(editor)).unwrap();
        assert_eq!(editor.labelled_by(), &[node_identity(label)]);
        assert_eq!(editor.described_by(), &[node_identity(description)]);
        let (_, label) = snapshot.nodes.iter().find(|(id, _)| *id == node_identity(label)).unwrap();
        label.value().or(label.label()).unwrap().to_owned()
    };
    assert_eq!(get_name(&app), "Name");
    app.update(|write| write.set(name, "Full name".to_owned())).unwrap();
    assert_eq!(get_name(&app), "Full name");
    let tree = app.runtime().window(window).unwrap().tree();
    assert_eq!(tree.guard(tree.test_ids("editor")[0]), editor_target);
    assert_eq!(tree.editor(editor).unwrap().value(), "Original");
    app.update(|write| write.set(disabled, true)).unwrap();
    assert!(!app.runtime().window(window).unwrap().tree().is_interactive(editor));
}

#[test]
fn interaction_feedback_on_a_child_preserves_its_parent_button_activation() {
    use octara::{PointerId, PointerKind};
    use octara_kit::headless::action::interactive::{button, data_interactive};

    let mut driver = driver();
    let clicks = driver.app_mut().build(|b| b.signal(0)).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |_| {
            button(hstack())
                .test_id("button")
                .on_tap(move |write| write.update(clicks, |clicks| *clicks += 1))
                .child(data_interactive(hstack().width(60).height(40).test_id("child")))
        })
        .unwrap();
    let child = lookup(&driver, window, "child").node().unwrap();
    let runtime = driver.app().runtime().window(window).unwrap();
    let bounds = runtime.geometry(child).unwrap().rect;
    let pos = point(bounds.x + bounds.w / 2.0, bounds.y + bounds.h / 2.0);
    let target = runtime.hit_test(pos).unwrap();
    assert_eq!(target.hit.node(), Some(child));
    assert_eq!(target.action, Some(lookup(&driver, window, "button")));
    let id = PointerId(1);
    driver
        .dispatch(
            window,
            Input::Interaction(InteractionEvent::PointerDown {
                id,
                kind: PointerKind::Mouse,
                target,
                pos,
                button: Button::Primary,
                mods: Modifiers::empty(),
            }),
        )
        .unwrap();
    let pressed =
        |driver: &HeadlessDriver| driver.app().runtime().window(window).unwrap().tree().node(child).unwrap().state.contains(State::PRESSED);
    assert!(pressed(&driver));
    driver
        .dispatch(window, Input::Interaction(InteractionEvent::PointerUp { id, target: Some(target), pos, mods: Modifiers::empty() }))
        .unwrap();
    assert!(!pressed(&driver));
    assert_eq!(driver.app_mut().update(|w| w.get(clicks)).unwrap(), 1);
}

#[test]
fn nested_fieldset_disability_preserves_the_enclosing_field_description() {
    let mut driver = driver();
    let disabled = driver.app_mut().build(|b| b.signal(true)).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let outer = FieldState::new(build, false);
            field(vstack(), outer, move |build| {
                let inner = FieldsetState::new(build, disabled);
                vstack()
                    .child(description(build, text("Help").test_id("help")))
                    .child(fieldset(hstack(), inner, |build| control(build, input().test_id("control"))))
            })
        })
        .unwrap();
    let help = lookup(&driver, window, "help");
    let target = lookup(&driver, window, "control");
    for blocked in [true, false] {
        driver.app_mut().update(|write| write.set(disabled, blocked)).unwrap();
        let snapshot = observe(&mut driver, window);
        let node = snapshot.nodes.iter().find(|node| node.target == target).unwrap();
        assert_eq!(node.interactive, !blocked);
        assert_eq!(node.relations.described_by, Some(help));
    }
}

#[test]
fn disclosure_close_button_uses_the_panel_scope_and_restores_focus() {
    use octara_kit::headless::{DisclosureState, core::close::close_button, core::control::Control};

    let mut driver = driver();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |build| {
            let disclosure = DisclosureState::new(build, Control::Uncontrolled(false));
            vstack()
                .child(disclosure.button(text("Details").test_id("opener")))
                .child(disclosure.panel(|_| hstack().test_id("panel").child(close_button(text("Close").test_id("close")))))
        })
        .unwrap();
    action(&mut driver, window, "opener", AgentAction::Semantic { action: SemanticAction::Activate });
    let panel = lookup(&driver, window, "panel");
    action(&mut driver, window, "close", AgentAction::Focus);
    action(&mut driver, window, "close", AgentAction::Semantic { action: SemanticAction::Activate });
    let snapshot = observe(&mut driver, window);
    assert!(!snapshot.nodes.iter().any(|node| node.target == panel));
    assert_eq!(snapshot.focus, Some(lookup(&driver, window, "opener")));
}

#[test]
fn manual_tabs_move_focus_without_selecting_until_confirmation() {
    let mut driver = driver();
    let selected = driver.app_mut().build(|build| build.signal(Some(1))).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let tabs = TabsState::new(build, selected, Activation::Manual, Orientation::Horizontal);
            vstack()
                .child(
                    tabs.list(hstack().test_id("list"))
                        .child(tabs.tab(text("One").test_id("one"), 1))
                        .child(tabs.tab(text("Unavailable").test_id("two").disabled(true), 2))
                        .child(tabs.tab(text("Three").test_id("three"), 3)),
                )
                .child(
                    tabs.panels(vstack())
                        .child(tabs.panel(text("First").test_id("first-panel"), 1))
                        .child(tabs.panel(text("Third").test_id("third-panel"), 3)),
                )
        })
        .unwrap();
    action(&mut driver, window, "one", AgentAction::Focus);
    key(&mut driver, window, Key::Right);
    let before = observe(&mut driver, window);
    assert_eq!(before.focus, Some(lookup(&driver, window, "three")));
    let shown = |snap: &TreeSnapshot, id: TargetRef| snap.nodes.iter().find(|node| node.target == id).unwrap().shown;
    let first = lookup(&driver, window, "first-panel");
    let third = lookup(&driver, window, "third-panel");
    assert!(shown(&before, first) && !shown(&before, third));
    key(&mut driver, window, Key::Enter);
    let after = observe(&mut driver, window);
    assert!(!shown(&after, first) && shown(&after, third));
    let tab = after.nodes.iter().find(|node| Some(node.target) == after.focus).unwrap();
    assert_eq!(tab.relations.controls, Some(third));
    assert_eq!(driver.app_mut().update(|write| write.get(selected)).unwrap(), Some(3));
}

#[test]
fn checked_mixed_switch_and_range_use_the_callers_actual_elements() {
    let mut driver = driver();
    let (checked, switched, volume) = driver.app_mut().build(|b| (b.signal(Checked::Mixed), b.signal(false), b.signal(3.0))).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let range = Range::new(0.0, 10.0, 0.5);
            let slider = SliderState::new(build, volume, range);
            let progress = ProgressState::new(build.signal(Some(40.0)), 30.0);
            vstack()
                .child(CheckboxState::<Checked>::new(build, checked).checkbox(hstack().test_id("check")))
                .child(SwitchState::new(build, Binding::from(switched)).switch(hstack().test_id("switch")))
                .child(ToggleState::new(build, false).button(hstack().test_id("toggle")))
                .child(slider.slider(hstack().test_id("volume")))
                .child(progress.progress(hstack().test_id("progress")))
        })
        .unwrap();
    let snapshot = observe(&mut driver, window);
    assert_eq!(snapshot.nodes.iter().find(|node| node.test_id.as_deref() == Some("check")).unwrap().checked, Some(Checked::Mixed));
    action(&mut driver, window, "check", AgentAction::Semantic { action: SemanticAction::Activate });
    action(&mut driver, window, "switch", AgentAction::Semantic { action: SemanticAction::Activate });
    action(&mut driver, window, "toggle", AgentAction::Semantic { action: SemanticAction::Activate });
    let snapshot = observe(&mut driver, window);
    assert_eq!(snapshot.nodes.iter().find(|node| node.test_id.as_deref() == Some("toggle")).unwrap().checked, Some(Checked::Checked));
    action(
        &mut driver,
        window,
        "volume",
        AgentAction::Semantic { action: SemanticAction::Invoke { command: "set_value".into(), args: Some(8.8.into()) } },
    );
    action(&mut driver, window, "volume", AgentAction::Focus);
    key(&mut driver, window, Key::Left);
    let state = driver.app_mut().update(|w| (w.get(checked), w.get(switched), w.get(volume))).unwrap();
    assert_eq!(state, (Checked::Checked, true, 8.5));
}

#[test]
fn controllers_are_copy_with_owned_keys_and_payloads() {
    use octara_kit::headless::{
        DisclosureState, SelectionModel, TreeViewState, core::collection::Collection, core::collection::RovingFocus,
        core::collection::Typeahead, input::listbox::ListboxState, input::radio_group::RadioGroupState, input::select_search::SelectSearch,
        overlay::dialog::DialogState, overlay::menu::ContextMenuState, overlay::menu::MenuState, overlay::popover::PopoverGroup,
        overlay::popover::PopoverState, overlay::toast::ToastQueue,
    };

    fn check<T: Copy>() {}

    check::<Collection<String, String>>();
    check::<RovingFocus>();
    check::<SelectionModel<String>>();
    check::<Typeahead>();
    check::<DialogState>();
    check::<DisclosureState>();
    check::<PopoverState>();
    check::<PopoverGroup>();
    check::<MenuState<String>>();
    check::<ContextMenuState<String>>();
    check::<ListboxState<String>>();
    check::<SelectSearch<String>>();
    check::<RadioGroupState<String>>();
    check::<FieldState>();
    check::<FieldsetState>();
    check::<TabsState<String>>();
    check::<TreeViewState<String>>();
    check::<ToastQueue<String>>();
    check::<ProgressState<Signal<Option<f64>>>>();
    check::<SliderState>();
}
