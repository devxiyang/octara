use super::*;

#[test]
fn touch_controls_preserve_hit_targets_and_mixed_checkbox_semantics() {
    let mut driver = HeadlessDriver::default();
    let checked = driver.app_mut().build(|b| b.signal(Checked::Mixed)).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions { touch: true, ..Default::default() }, move |b| {
            let on = b.signal(false);
            row()
                .child(button("Small").sm().test_id("small"))
                .child(button("Delete").lg().destructive().test_id("danger"))
                .child(icon_button(octara_icons::X).label("Close").test_id("icon"))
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
    let mut mounted = Mounted::new(driver, move |_| toggle_button("Pin").pressed(pressed.into()).sm().ghost().test_id("toggle"));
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
        col()
            .child(search_field(query.into()).input_id("query").label("Find notes").configure_editor(move |editor| {
                editor.on_submit(move |w| {
                    let text = w.get(query);
                    w.set(submitted, text);
                })
            }))
            .child(password_field(password.into()).input_id("password").label("Password"))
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
        col()
            .child(text_field(value.into()).test_id("input"))
            .child(text_area(value.into()).test_id("textarea"))
            .child(search_field(value.into()).input_id("search").label("Search").test_id("search-group"))
            .child(password_field(value.into()).input_id("password").label("Password").test_id("password-group"))
            .child(button("Save").test_id("save").on_press(|_| {}))
    });
    let tap = |mounted: &mut Mounted, name| {
        let rect = mounted.window().geometry(mounted.node(name)).unwrap().rect;
        let pos = point(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        mounted.pointer(name, AgentAction::Tap { pos, modifiers: Modifiers::empty() });
    };
    let appearance = |mounted: &Mounted, name| mounted.tree().visual(mounted.node(name));
    let focus = Theme::default().get(ColorToken::Focus);
    let border = Theme::default().get(ColorToken::Border);
    tap(&mut mounted, "input");
    mounted.focus_is("input");
    assert_eq!(appearance(&mounted, "input").border, border);
    assert!(appearance(&mounted, "input").ring.is_none());
    assert_eq!(appearance(&mounted, "textarea").border, border);
    tap(&mut mounted, "textarea");
    mounted.focus_is("textarea");
    assert_eq!(appearance(&mounted, "textarea").border, border);
    assert!(appearance(&mounted, "textarea").ring.is_none());
    assert_eq!(appearance(&mounted, "input").border, border);
    assert!(mounted.a11y("input", A11yAction::Focus));
    assert_eq!(appearance(&mounted, "input").border, focus);
    assert!(appearance(&mounted, "input").ring.is_some());

    assert!(mounted.a11y("search-clear", A11yAction::Focus));
    assert_eq!(appearance(&mounted, "search-group").border, focus);
    assert!(appearance(&mounted, "search-group").ring.is_none());
    assert!(appearance(&mounted, "search-clear").ring.is_some());
    assert!(mounted.a11y("password-reveal", A11yAction::Focus));
    assert_eq!(appearance(&mounted, "password-group").border, focus);
    assert_eq!(appearance(&mounted, "search-group").border, border);
    assert!(mounted.key(Key::Tab));
    mounted.focus_is("save");
    assert!(appearance(&mounted, "save").ring.is_some());
    assert_eq!(appearance(&mounted, "password-group").border, border);
    tap(&mut mounted, "save");
    mounted.focus_is("save");
    assert!(appearance(&mounted, "save").ring.is_none());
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
                b.signal(FieldInfo { description: "Enter a display name".to_owned(), ..Default::default() }),
            )
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        fieldset("Profile")
            .test_id("profile")
            .disabled(disabled)
            .content(move |_| field("Name").test_id("name").control(text_field(value.into()).build()).info(info))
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
fn dropzone_routes_drop_and_application_chooser_action() {
    let mut driver = HeadlessDriver::default();
    let seen = driver.app_mut().build(|b| b.signal(Vec::new())).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        file_dropzone("Add an attachment")
            .test_id("files")
            .on_files(move |w, files| {
                assert_eq!(files, [DroppedFile::Name("dropped.txt".to_owned())]);
                w.update(seen, |seen| seen.push("dropped"));
            })
            .on_choose(move |w| w.update(seen, |seen| seen.push("choose")))
    });
    let node = mounted.node("files");
    let target = mounted.tree().guard(node);
    let rect = mounted.window().geometry(node).unwrap().rect;
    let pos = point(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    assert_eq!(mounted.window().file_drop_target(pos), Some(target));
    let drop = HostReply::FilesDropped { target, files: vec![DroppedFile::Name("dropped.txt".to_owned())] };
    assert!(mounted.driver.dispatch(mounted.id, Input::Host(drop)).unwrap().handled);
    assert!(mounted.a11y("files", A11yAction::Press));
    assert_eq!(mounted.update(|w| w.get(seen)), ["dropped", "choose"]);
}

#[test]
fn status_components_publish_labels_and_removable_chips_activate() {
    let mut driver = HeadlessDriver::default();
    let removed = driver.app_mut().build(|b| b.signal(false)).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        col()
            .child(badge("Ready").tone(Tone::Success).test_id("badge"))
            .child(avatar("Ada Lovelace").test_id("avatar"))
            .child(skeleton().test_id("placeholder"))
            .child(callout("Could not save").tone(Tone::Danger).detail("Server unreachable").test_id("notice"))
            .child(
                chip("Attachment")
                    .remove_item("Attachment")
                    .configure_remove(move |target| target.test_id("remove").on_press(move |w| w.set(removed, true))),
            )
    });
    assert_eq!(mounted.tree().text(mounted.node("badge")).unwrap().text.as_ref(), "Ready");
    let avatar = mounted.node("avatar");
    assert_eq!(mounted.tree().semantics(avatar).unwrap().label.as_deref(), Some("Ada Lovelace"));
    let [initials] = mounted.tree().children(avatar) else { panic!("expected one avatar visual") };
    assert_eq!(mounted.tree().text(*initials).unwrap().text.as_ref(), "AL");
    let placeholder = mounted.node("placeholder");
    assert!(mounted.tree().node(placeholder).unwrap().flags.contains(octara::tree::NodeFlags::HIDDEN));
    let focus = mounted.tree().focus();
    mounted.a11y("placeholder", A11yAction::Focus);
    assert_eq!(mounted.tree().focus(), focus);
    let notice = mounted.tree().semantics(mounted.node("notice")).unwrap();
    assert_eq!((notice.role, notice.live), (Some(Role::Alert), Some(Live::Polite)));
    let theme = Theme::default();
    for (name, tone) in [("badge", ColorToken::Success), ("notice", ColorToken::Danger)] {
        let color = theme.get(tone);
        let visual = mounted.tree().visual(mounted.node(name));
        assert_eq!(visual.background, Some(color.multiply_alpha(0.10)));
        assert_eq!(visual.border, color.multiply_alpha(0.25));
    }
    assert_eq!(mounted.tree().semantics(mounted.node("remove")).unwrap().label.as_deref(), Some("Remove Attachment"));
    assert!(mounted.a11y("remove", A11yAction::Press));
    assert!(mounted.update(|w| w.get(removed)));
}

#[test]
fn localized_labels_follow_context_across_child_scopes_and_dialogs() {
    let mounted = Mounted::new(HeadlessDriver::default(), |b| {
        b.provide(KitLocale::zh_cn());
        let query = b.signal("Notes".to_owned());
        let open = b.signal(true);
        col()
            .child(search_field(query.into()).input_id("query").label("Find notes"))
            .child(chip("Attachment").remove_item("Attachment").configure_remove(|remove| remove.test_id("remove")))
            .child(spinner().test_id("loading"))
            .child(scoped(move |b| {
                b.provide(KitLocale { close: "Done", ..KitLocale::zh_cn() });
                dialog(DialogState::controlled(open.into()))
                    .test_id("summary")
                    .title("Summary")
                    .content(|_| breadcrumb([text("Home")]).test_id("breadcrumbs"))
            }))
    });
    let label = |name| mounted.tree().semantics(mounted.node(name)).unwrap().label.as_deref().unwrap();
    assert_eq!(mounted.tree().editor(mounted.node("query")).unwrap().placeholder.as_ref(), KitLocale::zh_cn().search);
    assert_eq!(label("query"), "Find notes");
    assert_eq!(label("query-clear"), KitLocale::zh_cn().clear_search);
    assert_eq!(label("remove"), KitLocale::zh_cn().remove_item.replace("{item}", "Attachment"));
    assert_eq!(label("loading"), KitLocale::zh_cn().loading);
    assert_eq!(label("summary-close"), "Done");
    assert_eq!(label("breadcrumbs"), KitLocale::zh_cn().breadcrumb);
    assert_eq!(mounted.tree().visual(mounted.node("summary")).background, Some(Theme::default().get(ColorToken::SurfaceElevated)));
}

#[test]
fn loading_button_retains_content_geometry_and_blocks_activation() {
    let mut driver = HeadlessDriver::default();
    let (loading, disabled, presses) = driver.app_mut().build(|build| (build.signal(false), build.signal(false), build.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        row().child(
            button("Deploy changes")
                .primary()
                .sm()
                .leading(icon(octara_icons::ROCKET.into()).test_id("deploy-icon"))
                .trailing(icon(octara_icons::CARET_RIGHT.into()))
                .loading(loading)
                .disabled(disabled)
                .test_id("deploy")
                .on_press(move |write| write.update(presses, |count| *count += 1)),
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
    let mut mounted = Mounted::new(HeadlessDriver::default(), |_| row().child(button("Toggle").test_id("tactile").on_press(|_| {})));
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
    assert_eq!(visual.transform, Some(Transform3D::default().scale(0.97, 0.97, 1.0)));
    assert_eq!(visual.motion, MotionToken::Tactile.resolve(1.0, false, false));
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

#[test]
fn icon_button_supports_independent_icon_size_and_kit_style_slots() {
    let mut driver = HeadlessDriver::default();
    let (enabled, open, commands) = driver
        .app_mut()
        .build(|build| {
            let enabled = build.signal(false);
            let open = build.signal(true);
            let commands = build.list_from([("cmd-new".into(), Command::new("New thread").group("Workspace").shortcut("⌘N"))]);
            (enabled, open, commands)
        })
        .unwrap();
    let mounted = Mounted::new(driver, move |build| {
        let palette = CommandPaletteState::new(build, open, commands, |_, _| {});
        col()
            .child(
                icon_button(octara_icons::PLUS)
                    .label("New")
                    .size(px(28.0))
                    .icon_size(px(14.0))
                    .test_id("compact-btn"),
            )
            .child(
                switch(enabled.into())
                    .label("Notifications")
                    .style_track(|s| s.border(1.0))
                    .style_thumb(|s| s.opacity(0.95))
                    .test_id("notify-switch"),
            )
            .child(
                empty_state("No messages")
                    .description("Start a conversation")
                    .icon(icon(octara_icons::CHAT_CIRCLE_TEXT.into()))
                    .style_icon(|s| s.opacity(0.6))
                    .style_title(|s| s.text_sm())
                    .style_description(|s| s.text_xs()),
            )
            .child(command_palette(palette).style_input(|s| s.border(0.0).bg(Color::TRANSPARENT)).test_id("kit-palette"))
    });
    let btn = mounted.node("compact-btn");
    let btn_rect = mounted.window().geometry(btn).unwrap().rect;
    assert_eq!((btn_rect.w, btn_rect.h), (28.0, 28.0));
    let glyph = mounted.tree().children(btn)[0];
    let glyph_rect = mounted.window().geometry(glyph).unwrap().rect;
    assert_eq!((glyph_rect.w, glyph_rect.h), (14.0, 14.0));
    let search = mounted.node("kit-palette-search");
    assert_eq!(mounted.tree().visual(search).background, Some(Color::TRANSPARENT));
}
