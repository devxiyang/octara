use super::*;
use headless::Choice;
use octara_render::abi::{CurvePayload, GlyphPayload, PrimKind, QuadPayload, SolidPayload};

#[test]
fn controls_update_bindings_before_application_handlers() {
    let mut driver = HeadlessDriver::default();
    let (checked, switched, draft, observed) =
        driver.app_mut().build(|b| (b.signal(false), b.signal(false), b.signal(String::new()), b.signal(Vec::<String>::new()))).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let accepted_draft = b.binding(move |r| r.get(draft), move |w, value: String| w.set(draft, format!("[{value}]")));
        col()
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
            .child(button("Confirm").primary().test_id("primary").on_press(|_| {}))
            .child(button("Disabled").test_id("disabled").disabled(true).on_press(|_| panic!("disabled button activated")))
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
fn field_validation_preserves_the_editor_and_combines_errors() {
    let mut driver = HeadlessDriver::default();
    let (draft, label, info) = driver
        .app_mut()
        .build(|b| {
            (
                b.signal("bad".to_owned()),
                b.signal("Quantity".to_owned()),
                b.signal(FieldInfo { description: "Whole units".into(), error: Some("Review".into()), required: true }),
            )
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let editor = number_field(draft).range(0.0, 10.0).step(0.5).build(b);
        field(label).test_id("amount").control(editor).info(info)
    });
    let amount = mounted.node("amount");
    assert!(mounted.a11y("amount-label", A11yAction::Press));
    mounted.focus_is("amount");
    let sem = mounted.tree().semantics(amount).unwrap();
    assert_eq!(sem.description.as_deref(), Some("Whole units\nReview"));
    assert_eq!(sem.relations.labelled_by, mounted.tree().provenance(mounted.node("amount-label")).unwrap().id);
    assert_eq!(sem.required, Some(true));
    assert_eq!(sem.invalid, Some(true));
    assert!(mounted.a11y(
        "amount",
        A11yAction::SetTextSelection { anchor: TextPosition { node: amount, offset: 0 }, focus: TextPosition { node: amount, offset: 3 } },
    ));
    mounted.mark("日");
    assert!(!mounted.key(Key::Up));
    mounted.update(|w| {
        w.set(label, "Weight".into());
        w.update(info, |info| info.error = None);
    });
    assert_eq!(mounted.node("amount"), amount);
    assert!(mounted.tree().editor(amount).unwrap().composition().is_some());
    assert_eq!(mounted.tree().semantics(amount).unwrap().invalid, Some(true));
    assert!(mounted.tree().test_ids("amount-error").is_empty());
    mounted.commit("2.25");
    assert_eq!(mounted.update(|w| w.get(draft)), "2.25");
    assert!(mounted.key(Key::Enter));
    assert_eq!(mounted.update(|w| w.get(draft)), "2.5");
    assert_eq!(mounted.tree().semantics(amount).unwrap().invalid, Some(false));
    assert!(mounted.a11y("amount", A11yAction::SetNumericValue(12.0)));
    assert_eq!(mounted.update(|w| w.get(draft)), "10");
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
        col()
            .child(button("Before").test_id("before").on_press(|_| {}))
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
    assert_eq!(mounted.tree().text(retained).unwrap().text.as_ref(), "Renamed");
    assert!(mounted.key(Key::Tab));
    mounted.focus_is("segments-option-b");
    assert!(mounted.key(Key::Left));
    mounted.focus_is("segments-option-a");
    assert_eq!(mounted.update(|w| w.get(radio)).as_deref(), Some("a"));
}

#[test]
fn control_labels_center_within_their_vertical_bounds() {
    let mounted = Mounted::new(HeadlessDriver::default(), |b| {
        let active = b.signal(Some("a"));
        let options = b.list_from([("a", Choice::new("Label"))]);
        col()
            .child(text("Label").text_size(FontSizeToken::Sm).text_weight(500).bg(ColorToken::Background).test_id("control-label"))
            .child(text("Label").text_size(FontSizeToken::Xs).text_weight(600).bg(ColorToken::Background).test_id("badge-label"))
            .child(button("Label").test_id("button").build().min_h(60))
            .child(tabs(active.into(), options.read_only()).id("tabs").label("Tabs").panel(|_, _, _| el()))
            .child(segmented(active.into(), options.read_only()).id("segments").label("Segments"))
            .child(badge("Label").tone(Tone::Success).test_id("badge").min_h(60))
    });
    let engine = mounted.driver.native_engine(mounted.id).unwrap();
    assert!(mounted.tree().text(mounted.node("button")).is_none(), "the button styles a flex container");
    let baseline_from_center = |name, background| {
        let node = mounted.node(name);
        let background = mounted.node(background);
        engine
            .with_gpu_scene(|projection, _| {
                let world_y = |spatial, local| {
                    let world = projection.static_world(spatial).unwrap();
                    world.world_origin[1] + local * world.world_scale[1]
                };
                let (header, rect) = projection
                    .primitives()
                    .find_map(|(source, header, payload)| {
                        if source != Some(background) {
                            return None;
                        }
                        let rect = match header.kind()? {
                            PrimKind::RoundedQuad => QuadPayload::from(*payload).rect,
                            PrimKind::SolidOpaque => SolidPayload::from(*payload).rect,
                            _ => return None,
                        };
                        Some((header, rect))
                    })
                    .expect("background is visible in the GPU scene");
                let center = world_y(header.spatial_id, (rect[1] + rect[3]) * 0.5);
                let baseline = projection
                    .primitives()
                    .find_map(|(source, header, payload)| {
                        (header.kind() == Some(PrimKind::GlyphPrim) && source.is_some_and(|source| mounted.tree().is_within(source, node)))
                            .then(|| world_y(header.spatial_id, GlyphPayload::from(*payload).rect[1]))
                    })
                    .expect("control label glyphs");
                baseline - center
            })
            .unwrap()
    };
    for (name, background, label) in [
        ("button", "button", "control-label"),
        ("tabs-tab-a", "tabs-indicator", "control-label"),
        ("segments-option-a", "segments-indicator", "control-label"),
        ("badge", "badge", "badge-label"),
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
        col().p(20).child(row().p(35).child(slider(value).range(0.0, 10.0).step(0.5).test_id("level").build(b).w(200)))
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
    use headless::{core::numeric::Range, input::number_field::parse_number};
    assert_eq!(parse_number(" 0.375 ").map(|value| Range::new(0.0, 2.0, 0.25).normalize_text(value)).as_deref(), Some("0.5"));
    assert_eq!(parse_number("NaN"), None);
    assert_eq!(parse_number("-"), None);
}

#[test]
fn collapsible_progress_and_split_use_controlled_state_and_clock() {
    let mut driver = HeadlessDriver::default();
    let (open, split, value) = driver
        .app_mut()
        .build(|b| {
            let split = SplitPaneState::new(b, headless::Control::Uncontrolled(SplitPaneValue::new(180.0)), SplitPaneOptions::default());
            (b.signal(false), split, b.signal(None::<f64>))
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        col()
            .child(disclosure(open).id("details").header("Details").content(|_| text("Body")))
            .child(split_pane(split).id("panes").primary("First").secondary("Second").h(80.0))
            .child(progress(value).max(10.0).test_id("progress"))
            .child(list().child(list_item("Current").selected(true)))
            .child(callout("Warning").tone(Tone::Warning).detail("Detail"))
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
    let spinner_geometry = |mounted: &Mounted| {
        mounted
            .driver
            .native_engine(mounted.id)
            .unwrap()
            .with_gpu_scene(|projection, _| {
                projection
                    .primitives()
                    .filter(|(source, header, _)| {
                        header.kind() == Some(PrimKind::AnalyticCurve) && source.is_some_and(|node| mounted.tree().is_within(node, fixed))
                    })
                    .map(|(_, _, payload)| CurvePayload::from(*payload))
                    .collect::<Vec<_>>()
            })
            .unwrap()
    };
    let before = spinner_geometry(&mounted);
    assert!(!before.is_empty());
    mounted.driver.advance_to(Duration::from_millis(100)).unwrap();
    assert_ne!(before, spinner_geometry(&mounted));
    assert_eq!(mounted.tree().semantics(fixed).unwrap().numeric_range.unwrap().value, None);
    mounted.update(|w| w.set(value, Some(20.0)));
    assert_eq!(mounted.node("progress"), fixed);
    assert_eq!(mounted.tree().semantics(fixed).unwrap().numeric_range.unwrap().value, Some(10.0));
}

#[test]
fn data_widgets_and_breadcrumbs_project_their_actual_semantics() {
    use headless::{
        Control, DataTableState, SelectionModel, TreeViewState,
        data::{
            data_table::{Column, ColumnWidth, SortMode},
            tree_view::TreeItem,
        },
    };

    let mut mounted = Mounted::new(HeadlessDriver::default(), |b| {
        let selected = b.signal(None);
        let items = b.list_from([("branch", TreeItem::new("Branch")), ("leaf", TreeItem::new("Leaf").under("branch"))]);
        let tree = TreeViewState::new(b, items, Control::Uncontrolled(vec!["branch"]), SelectionModel::Single(selected.into()));
        let table = DataTableState::new(
            b,
            [("value", Column::new("Value").sortable().resizable(ColumnWidth::new(100.0, 80.0, 200.0)))],
            SortMode::Single,
            Control::Uncontrolled(Vec::new()),
            None,
        );
        let values = b.list_from([(1_u32, 30), (2, 10), (3, 20)]);
        col()
            .child(breadcrumb([text("Project"), text("Review")]).test_id("crumbs"))
            .child(separator().test_id("separator"))
            .child(tree_view(tree).virtualized(VirtualOptions::default()).h(128.0).test_id("tree"))
            .child(
                data_table(table, values.read_only())
                    .virtualized(VirtualOptions::default())
                    .sort_by(|_, left, right| left.cmp(right))
                    .cell(|_, _, key, value| {
                        text(bind(move |r| r.try_get(value).unwrap_or_default().to_string())).test_id(format!("cell-{key}"))
                    })
                    .test_id("table")
                    .h(360.0),
            )
    });
    let role = |app: &Mounted, name| app.tree().semantics(app.node(name)).unwrap().role;
    assert_eq!(role(&mounted, "crumbs"), Some(Role::Navigation));
    assert_eq!(role(&mounted, "separator"), Some(Role::Separator));
    assert_eq!(role(&mounted, "tree"), Some(Role::Tree));
    assert_eq!(role(&mounted, "table"), Some(Role::Table));
    let subtree = mounted.tree().subtree(mounted.node("tree"));
    let labels: Vec<_> = subtree
        .filter_map(|node| {
            let slot = mounted.tree().semantics(node)?;
            (slot.role == Some(Role::TreeItem)).then(|| slot.label.as_deref().unwrap())
        })
        .collect();
    assert_eq!(labels, ["Branch", "Leaf"]);
    let positions = |app: &Mounted| {
        ["cell-1", "cell-2", "cell-3"].map(|id| {
            let cell = app.node(id);
            let row = app.tree().physical_parent(cell).unwrap();
            app.tree().slot_origin(row).unwrap().0.y
        })
    };
    let cells = ["cell-1", "cell-2", "cell-3"];
    let initial_cells = cells.map(|name| mounted.node(name));
    let initial = positions(&mounted);
    assert!(initial[0] < initial[1] && initial[1] < initial[2]);
    let sort = mounted
        .tree()
        .subtree(mounted.node("table"))
        .find(|&node| mounted.tree().semantics(node).is_some_and(|slot| slot.label.as_deref() == Some("Sort by Value")))
        .unwrap();
    let target = mounted.tree().guard(sort);
    let reply = HostReply::AccessibilityAction { target, action: A11yAction::Press };
    assert!(mounted.driver.dispatch(mounted.id, Input::Host(reply)).unwrap().handled);
    let sorted = positions(&mounted);
    assert!(sorted[1] < sorted[2] && sorted[2] < sorted[0]);
    assert_eq!(cells.map(|name| mounted.node(name)), initial_cells);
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
            .empty_view(empty_state("No releases").configure(|element| element.test_id("empty")))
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

#[test]
fn card_corners_follow_theme_tokens_and_density() {
    let mounted = Mounted::new(HeadlessDriver::default(), |_| {
        col().theme_patch(ThemePatch::default().radius(RadiusToken::Xl2, 21.0).density(Density::Comfortable)).child(
            card().inset(2.0).configure(|element| element.test_id("card")).body(list().child(list_item("Release").test_id("nested-row"))),
        )
    });
    assert_eq!(mounted.tree().visual(mounted.node("card")).radius, [21.0; 4]);
    assert_eq!(mounted.tree().visual(mounted.node("nested-row")).radius, [11.0; 4]);
}
