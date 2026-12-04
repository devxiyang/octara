use super::*;
use headless::core::collection::Choice;
use octara_pipeline::DrawRole;

#[test]
fn controls_update_bindings_before_application_handlers() {
    let mut driver = HeadlessDriver::default();
    let (checked, switched, draft, observed) =
        driver.app_mut().build(|b| (b.signal(false), b.signal(false), b.signal(String::new()), b.signal(Vec::<String>::new()))).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let accepted_draft = b.binding(move |r| r.get(draft), move |w, value: String| w.set(draft, format!("[{value}]")));
        vstack()
            .child(checkbox(checked.into()).test_id("check").label("Check").on_toggle(move |w| {
                let accepted = w.get(checked);
                w.update(observed, |out| out.push(accepted.to_string()));
            }))
            .child(switch(switched.into()).test_id("switch").label("Switch").on_toggle(move |w| {
                let accepted = w.get(switched);
                w.update(observed, |out| out.push(accepted.to_string()));
            }))
            .child(text_field(accepted_draft).test_id("draft").label("Draft").on_input(move |w, _| {
                let accepted = w.get(draft);
                w.update(observed, |out| out.push(accepted));
            }))
            .child(icon_button(octara_kit::icons::COPY).label("Copy").test_id("copy"))
            .child(button("Confirm").primary().test_id("primary").on_tap(|_| {}))
            .child(button("Disabled").test_id("disabled").disabled(true).on_tap(|_| panic!("disabled button activated")))
    });
    assert!(mounted.a11y("check", A11yAction::Press));
    assert!(mounted.a11y("switch", A11yAction::Focus));
    assert!(mounted.key(Key::Space));
    assert!(mounted.a11y("draft", A11yAction::Focus));
    mounted.commit("日本語");
    assert_eq!(mounted.update(|w| w.get(observed)), ["true", "true", "[日本語]"]);
    assert_eq!(mounted.tree().semantics(mounted.node("check")).unwrap().checked, Some(Checked::Checked));
    let copy_semantics = mounted.tree().semantics(mounted.node("copy")).unwrap();
    assert_eq!(copy_semantics.label.as_deref(), Some("Copy"));
    assert_eq!(copy_semantics.tooltip, None);
    assert_eq!(mounted.tree().provenance(mounted.node("primary")).unwrap().component.unwrap().name, "button");
    assert!(!mounted.a11y("disabled", A11yAction::Press));
}

#[test]
fn tabs_rove_without_activation_and_radio_groups_activate() {
    let mut driver = HeadlessDriver::default();
    let (selection, radio, choices) = driver
        .app_mut()
        .build(|b| {
            (
                b.signal(Some("a".to_owned())),
                b.signal(Some("b".to_owned())),
                b.list_from([
                    ("a".to_owned(), Choice::new("A")),
                    ("disabled".to_owned(), Choice::new("Unavailable").disabled(true)),
                    ("b".to_owned(), Choice::new("B")),
                ]),
            )
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let segments = b.list_from([("a".to_owned(), Choice::new("A")), ("b".to_owned(), Choice::new("B"))]);
        vstack()
            .child(button("Before").test_id("before").on_tap(|_| {}))
            .child(
                tabs(selection.into(), choices.read_only())
                    .id("tabs")
                    .label("Tabs")
                    .activation(headless::nav::tabs::Activation::Manual)
                    .panel(|_, key, _| text(key.clone())),
            )
            .child(segmented(radio.into(), segments.read_only()).id("segments").label("Segments"))
    });
    assert!(mounted.a11y("before", A11yAction::Focus));
    assert!(mounted.key(Key::Tab));
    mounted.focus_is("tabs-tab-a");
    assert!(mounted.key(Key::Right));
    mounted.focus_is("tabs-tab-b");
    assert_eq!(mounted.update(|w| w.get(selection)).as_deref(), Some("a"));
    assert!(mounted.tree().is_shown(mounted.node("tabs-panel-a")));
    assert!(!mounted.tree().is_shown(mounted.node("tabs-panel-b")));
    assert!(mounted.key(Key::Enter));
    assert_eq!(mounted.update(|w| w.get(selection)).as_deref(), Some("b"));
    assert!(mounted.tree().is_shown(mounted.node("tabs-panel-b")));
    assert!(!mounted.tree().is_shown(mounted.node("tabs-panel-a")));
    let retained = mounted.node("tabs-tab-b");
    mounted.update(|w| {
        let key = "b".to_owned();
        w.move_row(choices, &key, 0);
        w.update_row(choices, &key, |row| row.label = "Renamed".into());
    });
    assert_eq!(mounted.node("tabs-tab-b"), retained);
    let label = mounted.tree().subtree(retained).find_map(|node| mounted.tree().text(node)).unwrap();
    assert_eq!(label.text.as_ref(), "Renamed");
    assert!(mounted.key(Key::Tab));
    mounted.focus_is("segments-option-b");
    assert!(mounted.key(Key::Left));
    mounted.focus_is("segments-option-a");
    assert_eq!(mounted.update(|w| w.get(radio)).as_deref(), Some("a"));
}

#[test]
fn control_labels_center_within_their_vertical_bounds() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |b| {
        let active = b.signal(Some("a"));
        let options = b.list_from([("a", Choice::new("Label"))]);
        vstack()
            .child(text("Label").font(Font::Subheadline).font_weight(500).background(ColorToken::Canvas).test_id("control-label"))
            .child(button("Label").test_id("button").build().min_height(60))
            .child(tabs(active.into(), options.read_only()).id("tabs").label("Tabs").panel(|_, _, _| hstack()))
            .child(segmented(active.into(), options.read_only()).id("segments").label("Segments"))
    });
    assert!(mounted.tree().text(mounted.node("button")).is_none(), "the button styles a flex container");
    let observed = mounted.driver.with_sampled_frame(mounted.id, |sample| sample.observe()).unwrap().unwrap();
    let baseline_from_center = |name, background| {
        let node = mounted.node(name);
        let background = mounted.node(background);
        let background = observed.draws_for(background).find(|draw| draw.role == DrawRole::Quad).expect("visible control background");
        let bounds = background.bounds();
        let center = bounds.y + bounds.h * 0.5;
        let baseline = observed
            .draws
            .iter()
            .find_map(|draw| {
                draw.node.filter(|&source| mounted.tree().is_within(source, node))?;
                draw.glyph_baseline()
            })
            .expect("control label glyphs");
        baseline.y - center
    };
    for (name, background, label) in [
        ("button", "button", "control-label"),
        ("tabs-tab-a", "tabs-indicator", "control-label"),
        ("segments-option-a", "segments-indicator", "control-label"),
    ] {
        let offset = baseline_from_center(name, background);
        let expected = baseline_from_center(label, label);
        assert!((offset - expected).abs() < 0.01, "{name} baseline is {offset}px from center, expected {expected}px");
    }
}

#[test]
fn removing_a_radio_keeps_the_callers_selection() {
    let mut driver = HeadlessDriver::default();
    let (selection, choices) = driver
        .app_mut()
        .build(|b| (b.signal(Some("a".to_owned())), b.list_from([("a".to_owned(), Choice::new("A")), ("b".to_owned(), Choice::new("B"))])))
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| radio_group(selection).test_id("plan").label("Plan").options(choices.read_only()));
    let first = mounted.node("plan-option-a");
    let second = mounted.node("plan-option-b");
    let key = "a".to_owned();
    let removed = mounted.update(|w| w.remove_row(choices, &key)).unwrap();
    assert!(mounted.tree().test_ids("plan-option-a").is_empty());
    assert_eq!(mounted.node("plan-option-b"), second);
    assert_eq!(mounted.tree().semantics(second).unwrap().checked, Some(Checked::Unchecked));
    assert_eq!(mounted.update(|w| w.get(selection)).as_deref(), Some("a"));
    mounted.update(|w| w.insert_row(choices, 0, key, removed));
    let revived = mounted.node("plan-option-a");
    assert_ne!(revived, first);
    assert_eq!(mounted.tree().semantics(revived).unwrap().checked, Some(Checked::Checked));
}

#[test]
fn offset_slider_uses_pointer_local_coordinates_and_the_same_steps_as_a11y() {
    let mut driver = HeadlessDriver::default();
    let value = driver.app_mut().build(|b| b.signal(0.0)).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        vstack()
            .padding(20)
            .child(hstack().padding(35).child(slider(value).range(0.0, 10.0).step(0.5).test_id("level").build(b).width(200)))
    });
    let at = Point::new(155.0, 69.0);
    assert!(mounted.pointer("level", AgentAction::Tap { pos: at, modifiers: Modifiers::empty() }));
    assert_eq!(mounted.update(|w| w.get(value)), 5.0);
    assert!(mounted.a11y("level", A11yAction::SetNumericValue(7.24)));
    assert_eq!(mounted.update(|w| w.get(value)), 7.0);
    assert!(mounted.key(Key::Left));
    assert_eq!(mounted.update(|w| w.get(value)), 6.5);
    let id = PointerId(20);
    mounted.pointer(
        "level",
        AgentAction::PointerDown { id, pointer: PointerKind::Mouse, pos: at, button: Button::Primary, modifiers: Modifiers::empty() },
    );
    mounted.pointer("level", AgentAction::PointerMove { id, pos: Point::new(225.0, at.y), modifiers: Modifiers::empty() });
    assert!(mounted.update(|w| w.get(value)) > 6.5);
    mounted.pointer("level", AgentAction::PointerCancel { id });
    assert_eq!(mounted.update(|w| w.get(value)), 6.5);
}

#[test]
fn collapsible_progress_and_split_use_controlled_state_and_clock() {
    let mut driver = HeadlessDriver::default();
    let (open, split, value) = driver
        .app_mut()
        .build(|b| {
            let split = SplitPaneState::new(
                b,
                headless::core::control::Control::Uncontrolled(SplitPaneValue::new(180.0)),
                SplitPaneOptions::default(),
            );
            (b.signal(false), split, b.signal(None::<f64>))
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        vstack()
            .child(disclosure(open).id("details").header("Details").content(|_| text("Body")))
            .child(split_pane(split).id("panes").primary("First").secondary("Second").height(80.0))
            .child(progress(value).max(10.0).test_id("progress"))
            .child(list().child(list_item("Current").selected(true)))
    });
    assert!(mounted.a11y("details-trigger", A11yAction::Press));
    let mounted_content = mounted.node("details-content");
    assert!(mounted.a11y("details-trigger", A11yAction::Press));
    assert!(mounted.tree().test_ids("details-content").is_empty());
    assert!(mounted.a11y("details-trigger", A11yAction::Press));
    assert_ne!(mounted.node("details-content"), mounted_content);
    assert!(mounted.a11y("panes-divider", A11yAction::Focus));
    assert!(mounted.key(Key::Right));
    assert_eq!(mounted.update(|w| w.get(split.value())), SplitPaneValue::new(188.0));
    assert!(mounted.key(Key::Enter));
    assert_eq!(mounted.update(|w| w.get(split.value()).collapsed), Some(Pane::Primary));
    assert!(mounted.a11y("panes-primary-toggle", A11yAction::Press));
    assert_eq!(mounted.update(|w| w.get(split.value())), SplitPaneValue::new(188.0));
    let fixed = mounted.node("progress");
    let spinner_geometry = |mounted: &mut Mounted| {
        let observed = mounted.driver.with_sampled_frame(mounted.id, |sample| sample.observe()).unwrap().unwrap();
        observed
            .draws
            .into_iter()
            .filter(|draw| draw.role == DrawRole::Outline && draw.node.is_some_and(|node| mounted.tree().is_within(node, fixed)))
            .collect::<Vec<_>>()
    };
    let before = spinner_geometry(&mut mounted);
    assert!(!before.is_empty());
    mounted.driver.advance_to(Duration::from_millis(100)).unwrap();
    assert_ne!(before, spinner_geometry(&mut mounted));
    assert_eq!(mounted.tree().semantics(fixed).unwrap().numeric_range.unwrap().value, None);
    mounted.update(|w| w.set(value, Some(20.0)));
    assert_eq!(mounted.node("progress"), fixed);
    assert_eq!(mounted.tree().semantics(fixed).unwrap().numeric_range.unwrap().value, Some(10.0));
}

#[test]
fn tree_and_divider_project_their_actual_semantics() {
    use headless::{SelectionModel, TreeViewState, core::control::Control, data::tree_view::TreeItem};

    let mounted = Mounted::new(HeadlessDriver::default(), |b| {
        let selected = b.signal(None);
        let items = b.list_from([("branch", TreeItem::new("Branch")), ("leaf", TreeItem::new("Leaf").under("branch"))]);
        let tree = TreeViewState::new(b, items, Control::Uncontrolled(vec!["branch"]), SelectionModel::Single(selected.into()));
        vstack()
            .child(divider().test_id("separator"))
            .child(tree_view(tree).virtualized(VirtualOptions::default()).height(128.0).test_id("tree"))
    });
    let role = |app: &Mounted, name| app.tree().semantics(app.node(name)).unwrap().role;
    assert_eq!(role(&mounted, "separator"), Some(Role::Separator));
    assert_eq!(role(&mounted, "tree"), Some(Role::Tree));
    let subtree = mounted.tree().subtree(mounted.node("tree"));
    let labels: Vec<_> = subtree
        .filter_map(|node| {
            let slot = mounted.tree().semantics(node)?;
            (slot.role == Some(Role::TreeItem)).then(|| slot.label.as_deref().unwrap())
        })
        .collect();
    assert_eq!(labels, ["Branch", "Leaf"]);
}

#[test]
fn list_status_changes_preserve_rows_and_keyboard_actions() {
    let mut driver = HeadlessDriver::default();
    let (loading, empty) = driver.app_mut().build(|build| (build.signal(true), build.signal(true))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        list()
            .loading(loading)
            .empty(empty)
            .loading_view(text("Loading releases").test_id("loading"))
            .empty_view(text("No releases").test_id("empty"))
            .child(list_item("Cached release").test_id("cached").actions(button("Archive").test_id("archive")))
    });
    let cached = mounted.node("cached");
    let loading_slot = mounted.node("loading");
    let empty_slot = mounted.node("empty");
    assert!(mounted.tree().is_shown(loading_slot));
    assert!(!mounted.tree().is_shown(empty_slot));
    mounted.update(|write| write.set(loading, false));
    assert!(!mounted.tree().is_shown(loading_slot));
    assert!(mounted.tree().is_shown(empty_slot));
    mounted.update(|write| write.set(empty, false));
    assert!(!mounted.tree().is_shown(empty_slot));
    assert_eq!(mounted.node("cached"), cached);

    let actions = mounted.tree().physical_parent(mounted.node("archive")).unwrap();
    assert_eq!(mounted.tree().visual(actions).opacity, 0.0);
    assert!(mounted.a11y("archive", A11yAction::Focus));
    assert_eq!(mounted.tree().visual(actions).opacity, 1.0);
}
