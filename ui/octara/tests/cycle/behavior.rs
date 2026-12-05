use super::*;

#[test]
fn typography_styles_inherit_and_builder_overrides_reset_them() {
    let (mut app, _) = app();
    let id = app
        .open_window(WindowOptions::default(), |_| {
            vstack()
                .letter_spacing_em(0.05)
                .italic(true)
                .underline(true)
                .strike(true)
                .monospaced_digits(true)
                .font_size(20.0)
                .child(text("inherit").font_size(30.0).test_id("inherit-typography"))
                .child(
                    text("override")
                        .italic(false)
                        .underline(false)
                        .strike(false)
                        .letter_spacing(-2.0)
                        .monospaced_digits(false)
                        .test_id("override-typography"),
                )
                .child(
                    text("reset")
                        .italic(false)
                        .underline(false)
                        .strike(false)
                        .letter_spacing(-1.5)
                        .monospaced_digits(false)
                        .test_id("reset-typography"),
                )
        })
        .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let style = |name| tree.text_style(tree.test_ids(name)[0]);
    let inherited = style("inherit-typography");
    assert!(inherited.italic && inherited.underline && inherited.strike && inherited.tabular_nums);
    assert_eq!(inherited.letter_spacing, 1.0);
    for (name, spacing) in [("override-typography", -2.0), ("reset-typography", -1.5)] {
        let style = style(name);
        assert!(!style.italic && !style.underline && !style.strike && !style.tabular_nums);
        assert_eq!(style.letter_spacing, spacing);
    }
}

#[test]
fn mount_200_static_nodes_commits_exactly_one_transaction() {
    let (mut app, probe) = app();
    let id = app
        .open_window(WindowOptions::default(), |_| {
            let mut root = hstack().padding(16).test_id("mount");
            for _ in 0..199 {
                root = root.child(hstack().padding(4));
            }
            root
        })
        .unwrap();
    let window = app.window(id).unwrap();
    let tree = window.runtime().tree();
    let [root] = tree.test_ids("mount") else { panic!("mounted root is uniquely indexed") };
    assert_eq!(tree.subtree(*root).count(), 200);
    assert_eq!(window.runtime().transaction_count(), 1);
    assert_eq!(tree.revision(), TreeRev(1));
    assert_eq!(probe.lock().unwrap().projects, 1);
    assert_eq!(probe.lock().unwrap().commits, 1);
    // The host's first delta also includes the two built-in roots.
    assert_eq!(probe.lock().unwrap().created, 202);
    println!("200 authored nodes: {} transaction, {} projection", window.runtime().transaction_count(), probe.lock().unwrap().projects);
}

#[test]
fn a_projection_error_rolls_back_and_retries_the_retained_delta() {
    let (mut app, probe) = app();
    let title = app.build(|cx| cx.signal(String::from("initial"))).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |_| hstack().test_id("title").child(move |read: &mut ReadCx<'_>| read.get(title)))
        .unwrap();
    let before = app.window(id).unwrap().runtime().observation_revision();
    probe.lock().unwrap().fail = true;
    assert!(app.update(|write| write.set(title, "updated".to_owned())).is_err());
    assert_eq!(probe.lock().unwrap().rollbacks, 1);
    assert_eq!(probe.lock().unwrap().commits, 1);
    assert_eq!(app.window(id).unwrap().runtime().observation_revision(), before);
    probe.lock().unwrap().fail = false;
    app.runtime_mut().settle().unwrap();
    assert_eq!(probe.lock().unwrap().commits, 2);
    assert!(app.window(id).unwrap().runtime().settled().is_some());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestNativeCommand {
    EvaluateJs(&'static str),
    Reload,
    GoBack,
    GoForward,
}

fn test_native_view() -> El {
    typed_native_view("test.view", TypedNativeProps::new((), None))
}

#[test]
fn native_commands_resolve_live_test_ids_in_the_current_window() {
    use octara::model::identity::NativeId;

    let (mut app, _) = app();
    let id = app
        .open_window(WindowOptions::default(), |_| {
            hstack()
                .child(test_native_view().test_id("web"))
                .child(text("not an island").test_id("text"))
                .child(test_native_view().id("authoring-only"))
                .child(test_native_view().test_id("ambiguous"))
                .child(test_native_view().test_id("ambiguous"))
        })
        .unwrap();
    let second = app.open_window(WindowOptions::default(), |_| test_native_view().test_id("web")).unwrap();
    let send = |write: &mut WriteCx<'_>| write.send_typed_native_command("web", TestNativeCommand::EvaluateJs("42"), None);
    assert!(!app.update(send).unwrap());
    assert!(!app.update_window(id, send).unwrap());

    let tree = app.runtime().window(id).unwrap().tree();
    let node = tree.test_ids("web")[0];
    let target = tree.guard(node);
    app.dispatch(id, Input::Host(HostReply::NativeLive { target, live: true })).unwrap();
    assert!(!app.update_window(second, send).unwrap());
    assert!(
        app.update_window(id, |write| {
            for target in ["missing", "text", "authoring-only", "ambiguous"] {
                assert!(!write.send_typed_native_command(target, TestNativeCommand::Reload, None));
            }
            send(write)
        })
        .unwrap()
    );
    assert!(app.runtime_mut().take_host_commands().into_iter().any(|command| {
        matches!(command, octara::HostCommand::TypedNativeCommand { window, command }
            if window == id && command.id == NativeId::from(node)
                && command.payload.downcast_ref::<TestNativeCommand>() == Some(&TestNativeCommand::EvaluateJs("42")))
    }));

    app.update_window(id, |write| {
        assert!(send(write));
        write.close_window(id);
    })
    .unwrap();
    assert!(app.runtime_mut().take_typed_native_commands().is_empty());
}

#[test]
fn native_commands_from_watches_and_tasks_publish_only_after_settle() {
    use std::time::Duration;

    let (mut app, probe) = app();
    let requested = app.build(|build| build.signal(false)).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |build| {
            build.watch(
                move |read| read.get(requested),
                |write, requested, _| {
                    if *requested {
                        assert!(write.send_typed_native_command("web", TestNativeCommand::GoBack, None));
                        write.spawn("later native command", |task| async move {
                            task.sleep(Duration::from_millis(1)).await;
                            assert_eq!(
                                task.write(|write| write.send_typed_native_command("web", TestNativeCommand::GoForward, None)),
                                Some(true)
                            );
                        });
                    }
                },
            );
            test_native_view().test_id("web")
        })
        .unwrap();
    let tree = app.runtime().window(id).unwrap().tree();
    let target = tree.guard(tree.test_ids("web")[0]);
    app.dispatch(id, Input::Host(HostReply::NativeLive { target, live: true })).unwrap();

    let commands = |app: &mut App| {
        app.runtime_mut()
            .take_typed_native_commands()
            .into_iter()
            .map(|(window, command)| (window, *command.payload.downcast_ref::<TestNativeCommand>().unwrap()))
            .collect::<Vec<_>>()
    };
    app.update(|write| write.set(requested, true)).unwrap();
    assert_eq!(commands(&mut app), [(id, TestNativeCommand::GoBack)]);
    app.advance_to(Duration::from_millis(1)).unwrap();
    assert_eq!(commands(&mut app), [(id, TestNativeCommand::GoForward)]);

    probe.lock().unwrap().fail = true;
    app.runtime_mut().invalidate_projection(id).unwrap();
    assert!(app.update_window(id, |write| assert!(write.send_typed_native_command("web", TestNativeCommand::Reload, None))).is_err());
    assert!(commands(&mut app).is_empty());
    probe.lock().unwrap().fail = false;
    app.runtime_mut().settle().unwrap();
    assert!(commands(&mut app).is_empty());
}

fn menu(name: &str, enabled: bool) -> Menu {
    Menu {
        name: name.into(),
        items: vec![MenuItem::Action { id: "save".into(), label: "Save".into(), enabled, checked: None, shortcut: None }],
    }
}

fn published_menus(app: &mut App) -> Vec<Vec<Menu>> {
    app.runtime_mut()
        .take_host_commands()
        .into_iter()
        .filter_map(|command| match command {
            octara::HostCommand::Menus(menus) => Some(menus),
            _ => None,
        })
        .collect()
}

#[test]
fn window_menus_publish_on_settle_and_follow_the_active_window() {
    let (mut app, probe) = app();
    let enabled = app.build(|b| b.signal(true)).unwrap();
    let ids = AppDefinition::new()
        .window(
            WindowDefinition::new(WindowOptions::default(), move |_| {
                text(move |read: &mut ReadCx<'_>| if read.get(enabled) { "Ready" } else { "Waiting" })
            })
            .menus(move |read| vec![menu("First", read.get(enabled))])
            .menus(|_| vec![menu("Extra", true)]),
        )
        .window(WindowDefinition::new(WindowOptions::default(), |build| {
            build.menus(|_| vec![menu("Second", true)]);
            hstack()
        }))
        .launch(&mut app, None)
        .unwrap();

    assert_eq!(published_menus(&mut app), [vec![menu("First", true), menu("Extra", true)]]);
    probe.lock().unwrap().fail = true;
    assert!(app.update(|write| write.set(enabled, false)).is_err());
    assert!(published_menus(&mut app).is_empty());
    probe.lock().unwrap().fail = false;
    app.runtime_mut().settle().unwrap();
    assert_eq!(published_menus(&mut app), [vec![menu("First", false), menu("Extra", true)]]);

    app.dispatch(ids[1], octara::Input::Interaction(octara::InteractionEvent::WindowActive(true))).unwrap();
    assert_eq!(published_menus(&mut app), [vec![menu("Second", true)]]);
    app.close_window(ids[1]).unwrap();
    assert_eq!(published_menus(&mut app), [vec![menu("First", false), menu("Extra", true)]]);
    app.close_window(ids[0]).unwrap();
    assert_eq!(published_menus(&mut app), [Vec::<Menu>::new()]);
}

#[test]
fn window_shortcuts_use_the_host_modifier_and_retire_with_the_scope() {
    for (primary, other) in [(Modifiers::META, Modifiers::CTRL), (Modifiers::CTRL, Modifiers::META)] {
        let (mut app, probe) = app();
        probe.lock().unwrap().shortcut_modifier = primary;
        let (mounted, hits) = app.build(|b| (b.signal(true), b.signal(0))).unwrap();
        let [id] = AppDefinition::new()
            .window(
                WindowDefinition::new(WindowOptions::default(), move |_| {
                    vstack().child(input().autofocus()).child(show(
                        move |r| r.get(mounted),
                        move |b| {
                            b.on_chord("mod+k".parse().unwrap(), move |w| w.update(hits, |value| *value += 10));
                            text("Shortcut scope")
                        },
                    ))
                })
                .on_chord("mod+k".parse().unwrap(), move |w| w.update(hits, |value| *value += 100))
                .on_chord("mod+k".parse().unwrap(), move |w| w.update(hits, |value| *value += 1)),
            )
            .launch(&mut app, None)
            .unwrap()[..]
        else {
            panic!("one launched window")
        };

        let key = |modifier| octara::Input::Interaction(octara::InteractionEvent::Key(KeyEvent::new(Key::Char('K'), modifier)));
        assert!(!app.dispatch(id, key(other)).unwrap().handled);
        assert!(app.dispatch(id, key(primary)).unwrap().handled);
        assert_eq!(app.update(|w| w.get(hits)).unwrap(), 10);

        app.update(|w| w.set(mounted, false)).unwrap();
        assert!(app.dispatch(id, key(primary)).unwrap().handled);
        assert_eq!(app.update(|w| w.get(hits)).unwrap(), 11);
    }
}

#[test]
fn file_drop_accepts_the_nearest_receiver_and_rejects_invalid_delivery() {
    let (mut app, probe) = app();
    let (shown, disabled, modal, received) =
        app.build(|b| (b.signal(true), b.signal(false), b.signal(false), b.signal(Vec::<DroppedFile>::new()))).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |_| {
            vstack()
                .test_id("outer-zone")
                .on_file_drop(|_, _| panic!("outer receiver received a drop intended for the inner receiver"))
                .child(show(
                    move |r| r.get(shown),
                    move |_| {
                        vstack()
                            .test_id("inner-zone")
                            .disabled(disabled)
                            .on_file_drop(move |w, files| w.set(received, files.to_vec()))
                            .child(text("Drop files here").test_id("zone-content"))
                    },
                ))
                .portal(move |r| r.get(modal), |_| hstack().layer(LayerPolicy::modal(), |_| {}))
        })
        .unwrap();
    let other = app.open_window(WindowOptions::default(), |_| hstack()).unwrap();
    let window = app.window(id).unwrap();
    let tree = window.runtime().tree();
    probe.lock().unwrap().hit = Some(tree.test_ids("zone-content")[0]);
    let target = tree.guard(tree.test_ids("inner-zone")[0]);
    let outer = tree.guard(tree.test_ids("outer-zone")[0]);
    let at = point(10.0, 10.0);
    assert_eq!(window.runtime().file_drop_target(at), Some(target));

    let files = vec![DroppedFile::Path("/local/note.txt".into()), DroppedFile::Name("café.png".into())];
    let drop = || Input::Host(HostReply::FilesDropped { target, files: files.clone() });
    let delivered = app.dispatch(id, drop()).unwrap();
    assert!(delivered.delivered && delivered.handled);
    assert_eq!(app.update(|w| w.get(received)).unwrap(), files);

    let empty = app.dispatch(id, Input::Host(HostReply::FilesDropped { target, files: vec![] })).unwrap();
    assert!(!empty.delivered && !empty.handled);
    assert!(!app.dispatch(other, drop()).unwrap().delivered);

    app.update(|w| w.set(disabled, true)).unwrap();
    assert_eq!(app.window(id).unwrap().runtime().file_drop_target(at), Some(outer));
    assert!(!app.dispatch(id, drop()).unwrap().delivered);

    app.update(|w| {
        w.set(disabled, false);
        w.set(modal, true);
    })
    .unwrap();
    assert_eq!(app.window(id).unwrap().runtime().file_drop_target(at), None);
    assert!(!app.dispatch(id, drop()).unwrap().delivered);

    app.update(|w| {
        w.set(modal, false);
        w.set(shown, false);
    })
    .unwrap();
    app.update(|w| w.set(shown, true)).unwrap();
    assert_eq!(app.window(id).unwrap().runtime().file_drop_target(at), None);
    assert!(!app.dispatch(id, drop()).unwrap().delivered);
    assert_eq!(app.update(|w| w.get(received)).unwrap(), files);
}
