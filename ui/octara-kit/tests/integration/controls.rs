use super::*;

#[test]
fn touch_controls_preserve_hit_targets_and_mixed_checkbox_semantics() {
    let mut driver = HeadlessDriver::default();
    let checked = driver.app_mut().build(|b| b.signal(Checked::Mixed)).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions { touch: true, ..Default::default() }, move |b| {
            let on = b.signal(false);
            hstack()
                .child(button("Small").control_size(octara_kit::ControlSize::Small).test_id("small"))
                .child(button("Delete").control_size(octara_kit::ControlSize::Large).destructive().test_id("danger"))
                .child(icon_button(octara_kit::icons::X).label("Close").test_id("icon"))
                .child(checkbox(checked.into()).test_id("check").label("Select all"))
                .child(switch(on.into()).test_id("switch").label("Enabled"))
        })
        .unwrap();
    let mut mounted = Mounted { driver, id };
    for name in ["small", "danger", "icon", "check", "switch"] {
        let rect = mounted.window().geometry(mounted.node(name)).unwrap().rect;
        assert!(rect.w >= 44.0 && rect.h >= 44.0, "{name}: {rect:?}");
    }
    let node = mounted.node("check");
    assert_eq!(mounted.tree().semantics(node).unwrap().checked, Some(Checked::Mixed));
    assert!(mounted.a11y("check", A11yAction::Press));
    assert_eq!(mounted.update(|w| w.get(checked)), Checked::Checked);
    assert_eq!(mounted.node("check"), node);
    assert!(mounted.a11y("check", A11yAction::Press));
    assert_eq!(mounted.update(|w| w.get(checked)), Checked::Unchecked);
}

#[test]
fn toggle_button_commits_its_pressed_binding() {
    let mut driver = HeadlessDriver::default();
    let pressed = driver.app_mut().build(|b| b.signal(false)).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        toggle_button("Pin").pressed(pressed.into()).control_size(octara_kit::ControlSize::Small).ghost().test_id("toggle")
    });
    let node = mounted.node("toggle");
    assert_eq!(mounted.tree().semantics(node).unwrap().role, Some(Role::Button));
    assert!(mounted.a11y("toggle", A11yAction::Press));
    assert!(mounted.update(|w| w.get(pressed)));
    assert_eq!(mounted.tree().semantics(node).unwrap().checked, Some(Checked::Checked));
    assert!(mounted.a11y("toggle", A11yAction::Focus));
    assert!(mounted.key(Key::Space));
    assert!(!mounted.update(|w| w.get(pressed)));
}

#[test]
fn search_clears_and_password_reveal_retains_the_editor() {
    let mut driver = HeadlessDriver::default();
    let (query, password, submitted) =
        driver.app_mut().build(|b| (b.signal(String::new()), b.signal("test value".to_owned()), b.signal(String::new()))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        vstack()
            .child(search_field(query.into()).input_id("query").label("Find notes").configure_editor(move |editor| {
                editor.on_submit(move |w| {
                    let text = w.get(query);
                    w.set(submitted, text);
                })
            }))
            .child(secure_field(password.into()).input_id("password").label("Password"))
    });
    assert!(mounted.tree().test_ids("query-clear").is_empty());
    assert!(mounted.a11y("query", A11yAction::Focus));
    mounted.commit("notes");
    assert!(mounted.key(Key::Enter));
    assert_eq!(mounted.update(|w| w.get(submitted)), "notes");
    let query_node = mounted.node("query");
    assert!(mounted.a11y("query-clear", A11yAction::Focus));
    assert!(mounted.key(Key::Space));
    assert!(mounted.tree().test_ids("query-clear").is_empty());
    assert!(mounted.update(|w| w.get(query)).is_empty());
    assert_eq!(mounted.node("query"), query_node);
    mounted.focus_is("query");

    let password_node = mounted.node("password");
    assert!(mounted.tree().editor(password_node).unwrap().is_secure());
    assert!(mounted.a11y("password", A11yAction::Focus));
    assert!(mounted.a11y("password-reveal", A11yAction::Press));
    mounted.focus_is("password");
    assert!(!mounted.tree().editor(password_node).unwrap().is_secure());
    let reveal = mounted.node("password-reveal");
    assert_eq!(mounted.tree().semantics(reveal).unwrap().label.as_deref(), Some("Hide password"));
    assert!(mounted.a11y("password-reveal", A11yAction::Press));
    assert!(mounted.tree().editor(password_node).unwrap().is_secure());
    assert_eq!(mounted.node("password-reveal"), reveal);
    assert_eq!(mounted.node("password"), password_node);
    assert_eq!(mounted.update(|w| w.get(password)), "test value");
}

#[test]
fn editors_show_keyboard_focus_and_composites_follow_descendant_focus() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |b| {
        let value = b.signal("initial".to_owned());
        vstack()
            .child(text_field(value.into()).test_id("input"))
            .child(text_area(value.into()).test_id("textarea"))
            .child(search_field(value.into()).input_id("search").label("Search").test_id("search-group"))
            .child(secure_field(value.into()).input_id("password").label("Password").test_id("password-group"))
            .child(button("Save").test_id("save").on_tap(|_| {}))
    });
    let tap = |mounted: &mut Mounted, name| {
        let rect = mounted.window().geometry(mounted.node(name)).unwrap().rect;
        let pos = point(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        mounted.pointer(name, AgentAction::Tap { pos, modifiers: Modifiers::empty() });
    };
    let appearance = |mounted: &Mounted, name| mounted.tree().visual(mounted.node(name));
    let focused = |mounted: &Mounted, name| appearance(mounted, name).ring.is_some_and(|ring| ring.color.components[3] > 0.0);
    let borderless = |mounted: &Mounted, name| {
        let edge = mounted.tree().layout_style_ref(mounted.node(name)).border;
        assert_eq!(edge, octara::Edges::default());
    };
    tap(&mut mounted, "input");
    mounted.focus_is("input");
    borderless(&mounted, "input");
    assert!(!focused(&mounted, "input"));
    tap(&mut mounted, "textarea");
    mounted.focus_is("textarea");
    assert!(!focused(&mounted, "textarea"));
    assert!(mounted.a11y("input", A11yAction::Focus));
    assert!(focused(&mounted, "input"));

    assert!(mounted.a11y("search-clear", A11yAction::Focus));
    assert!(focused(&mounted, "search-group"));
    assert!(mounted.a11y("password-reveal", A11yAction::Focus));
    assert!(focused(&mounted, "password-group"));
    assert!(!focused(&mounted, "search-group"));
    assert!(mounted.key(Key::Tab));
    mounted.focus_is("save");
    assert!(focused(&mounted, "save"));
    tap(&mut mounted, "save");
    mounted.focus_is("save");
    assert!(!focused(&mounted, "save"));
}

#[test]
fn fieldset_disables_contained_fields_and_keeps_their_ids_and_relations() {
    let mut driver = HeadlessDriver::default();
    let (disabled, value, info) = driver
        .app_mut()
        .build(|b| {
            (
                b.signal(false),
                b.signal(String::new()),
                b.signal(FormRowInfo { description: "Enter a display name".to_owned(), ..Default::default() }),
            )
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        form_section("Profile")
            .test_id("profile")
            .disabled(disabled)
            .content(move |_| form_row("Name").test_id("name").control(text_field(value.into()).build()).info(info))
    });
    let name = mounted.node("name");
    let legend = mounted.node("profile-legend");
    let group = mounted.tree().semantics(mounted.node("profile")).unwrap();
    assert_eq!(group.role, Some(Role::Group));
    assert_eq!(group.relations.labelled_by, mounted.tree().provenance(legend).unwrap().id);
    assert!(mounted.tree().semantics(name).unwrap().relations.described_by.is_some());
    assert!(mounted.a11y("name-label", A11yAction::Press));
    mounted.focus_is("name");
    mounted.update(|w| w.set(disabled, true));
    assert!(!mounted.tree().is_interactive(name));
    assert!(!mounted.a11y("name", A11yAction::Focus));
    mounted.update(|w| w.set(disabled, false));
    assert_eq!(mounted.node("name"), name);
    assert!(mounted.a11y("name", A11yAction::Focus));
}

#[test]
fn loading_button_retains_content_geometry_and_blocks_activation() {
    let mut driver = HeadlessDriver::default();
    let (loading, disabled, presses) = driver.app_mut().build(|build| (build.signal(false), build.signal(false), build.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        hstack().child(
            button("Deploy changes")
                .primary()
                .control_size(octara_kit::ControlSize::Small)
                .leading(icon(octara_kit::icons::ROCKET.into()).test_id("deploy-icon"))
                .trailing(icon(octara_kit::icons::CARET_RIGHT.into()))
                .loading(loading)
                .disabled(disabled)
                .test_id("deploy")
                .on_tap(move |write| write.update(presses, |count| *count += 1)),
        )
    });
    let target = mounted.node("deploy");
    let leading = mounted.node("deploy-icon");
    let bounds = mounted.window().geometry(target).unwrap().rect;
    mounted.update(|write| write.set(loading, true));
    assert_eq!(mounted.node("deploy"), target);
    assert_eq!(mounted.node("deploy-icon"), leading);
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);
    assert!(mounted.tree().is_disabled(target));
    assert!(!mounted.a11y("deploy", A11yAction::Press));
    assert_eq!(mounted.update(|write| write.get(presses)), 0);

    mounted.update(|write| {
        write.set(disabled, true);
        write.set(loading, false);
    });
    assert!(mounted.tree().is_disabled(target));
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);
    mounted.update(|write| write.set(disabled, false));
    assert!(mounted.a11y("deploy", A11yAction::Press));
    assert_eq!(mounted.update(|write| write.get(presses)), 1);
}

#[test]
fn tactile_button_press_uses_a_centered_transform_that_respects_reduced_motion() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |_| hstack().child(button("Toggle").test_id("tactile").on_tap(|_| {})));
    let target = mounted.node("tactile");
    let bounds = mounted.window().geometry(target).unwrap().rect;
    let pos = point(bounds.x + bounds.w * 0.5, bounds.y + bounds.h * 0.5);
    mounted.pointer(
        "tactile",
        AgentAction::PointerDown {
            id: PointerId(1),
            pointer: PointerKind::Mouse,
            pos,
            button: Button::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let visual = mounted.tree().visual(target);
    assert_eq!(visual.transform, Some(Transform3D::default().scale(0.985, 0.985, 1.0)));
    assert_eq!(visual.animation, Animation::ease_out(0.06));
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);

    mounted
        .driver
        .app_mut()
        .runtime_mut()
        .set_system_preferences(SystemPreferences { reduced_motion: true, ..Default::default() })
        .unwrap();
    assert_eq!(mounted.tree().visual(target).transform, None);
    assert_eq!(mounted.window().geometry(target).unwrap().rect, bounds);
}
