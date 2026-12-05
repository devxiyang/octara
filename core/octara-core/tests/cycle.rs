use octara_core::model::geometry::{LayoutBox, Point, WindowViewport};
use octara_core::model::input::{ContactTarget, EditorEvent, HostReply, TextEdit};
use octara_core::model::style::State;
use octara_core::runtime::cycle::{AppError, WINDOW_ROUNDS};
use octara_core::runtime::{AppRuntime, CommitOutput, HandlerEvent, HostEngine, Input, ProjectError, ProjectFeedback, WindowOptions};
use octara_core::tree::editor::{EditorSession, EditorSlot};
use octara_core::tree::tables::HandlerKind;
use octara_core::tree::{NodeChange, NodeContent, NodeId, NodeSpec, RuntimeOp, Tree, TreeDelta};
use std::ops::Range;
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};

#[derive(Default)]
struct HostState {
    projects: Cell<usize>,
    live_resize: Cell<bool>,
    projected_resize: Cell<bool>,
    rollbacks: Cell<usize>,
    bounce: Cell<bool>,
    #[cfg(not(target_family = "wasm"))]
    publish_from_worker: Cell<Option<octara_core::runtime::task::Sender<()>>>,
    publish_locally: Cell<Option<octara_core::runtime::task::Sender<()>>>,
}

struct TestHost(Arc<HostState>);

impl HostEngine for TestHost {
    fn set_live_resize(&mut self, active: bool) {
        self.0.live_resize.set(active);
    }

    fn project(&mut self, tree: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        self.0.projects.set(self.0.projects.get() + 1);
        self.0.projected_resize.set(self.0.live_resize.get());
        if let Some(sender) = self.0.publish_locally.take() {
            sender.send(()).unwrap();
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(sender) = self.0.publish_from_worker.take() {
            std::thread::spawn(move || sender.send(()).unwrap()).join().unwrap();
        }
        let mut feedback = ProjectFeedback::default();
        if self.0.bounce.get() {
            let root = tree.root();
            feedback.updates.push(RuntimeOp::SetState {
                node: root,
                state: State::HOVER,
                on: !tree.node(root).unwrap().state.contains(State::HOVER),
            });
        }
        Ok(feedback)
    }

    fn commit(
        &mut self,
        _: &mut octara_core::tree::Tree,
        _: octara_core::model::geometry::WindowViewport,
        _: std::time::Duration,
    ) -> CommitOutput {
        CommitOutput::default()
    }
    fn rollback(&mut self) {
        self.0.rollbacks.set(self.0.rollbacks.get() + 1);
    }
    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }
    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }
}

#[test]
fn live_resize_phase_is_projected_even_when_the_final_size_is_unchanged() {
    let (mut app, host) = app();
    let options = WindowOptions::default();
    let viewport = options.viewport.clone();
    let window = app.open_window(options, |_| {}).unwrap();
    for active in [true, false] {
        let projects = host.projects.get();
        app.dispatch_frame_inputs(window, [Input::Host(HostReply::LiveResize { viewport: viewport.clone(), active })], None).unwrap();
        assert_eq!(app.window(window).unwrap().in_live_resize(), active);
        assert_eq!(host.projects.get(), projects + 1);
        assert_eq!(host.projected_resize.get(), active);
    }
}

fn app() -> (AppRuntime, Arc<HostState>) {
    #[expect(clippy::arc_with_non_send_sync, reason = "the test observes mock window state on the app thread")]
    let host = Arc::new(HostState::default());
    let engine = host.clone();
    (AppRuntime::with_namespace([1, 2], move |_, _| Box::new(TestHost(engine.clone()))), host)
}

#[test]
fn display_frame_mount_requests_wait_for_distinct_host_ticks() {
    use std::time::Duration;

    let (mut app, _) = app();
    let start = app.build(|build| build.signal(false)).unwrap();
    let mounts = Arc::new(AtomicUsize::new(0));
    let check = mounts.clone();
    let window = app
        .open_window(WindowOptions::default(), move |mount| {
            let tick = mount.build(|build| build.trigger());
            mount.structure(
                move |read| {
                    read.track(tick);
                    read.get(start).then(|| check.fetch_add(1, Relaxed) + 1)
                },
                move |mount, count| {
                    if *count != Some(3) && count.is_some() {
                        mount.request_next_frame(tick);
                        mount.request_next_frame(tick);
                    }
                },
            );
        })
        .unwrap();
    app.use_display_frames(window);
    app.update(Some(window), |write| write.set(start, true)).unwrap();
    assert_eq!(mounts.load(Relaxed), 1);
    assert!(app.needs_display_frame(window));

    let now = Duration::from_millis(50);
    assert_eq!(app.advance_host_to(now).unwrap().rounds, 0);
    assert_eq!(mounts.load(Relaxed), 1);
    for (time, expected) in [(now, 2), (now, 2), (now + Duration::from_millis(7), 3)] {
        app.display_frame(window, time);
        app.advance_host_to(time).unwrap();
        assert_eq!(mounts.load(Relaxed), expected);
    }
    assert!(!app.needs_display_frame(window));
}

#[test]
fn feedback_loop_rolls_back_at_the_causal_round_limit() {
    let (mut app, host) = app();
    host.bounce.set(true);
    assert_eq!(app.open_window(WindowOptions::default(), |_| {}), Err(AppError::LayoutLoop));
    assert_eq!(host.projects.get(), WINDOW_ROUNDS);
    assert_eq!(host.rollbacks.get(), 1);
    assert_eq!(app.windows().count(), 0);
    assert!(app.take_host_commands().is_empty());

    host.bounce.set(false);
    app.open_window(WindowOptions::default(), |_| {}).unwrap();
    assert_eq!(app.windows().count(), 1);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn worker_wakes_during_projection_wait_for_next_cycle_and_notify_host() {
    use octara_core::runtime::task::channel;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let (mut app, host) = app();
    let (local, mut local_rx) = channel();
    let (worker, mut worker_rx) = channel();
    let local_arrived = Arc::new(AtomicBool::new(false));
    let worker_arrived = Arc::new(AtomicBool::new(false));
    let saw_local = local_arrived.clone();
    let saw_worker = worker_arrived.clone();
    app.build(move |b| {
        b.spawn("local channel", move |task| async move {
            saw_local.store(task.recv(&mut local_rx).await.is_some(), Ordering::Relaxed);
        });
        b.spawn("external channel", move |task| async move {
            saw_worker.store(task.recv(&mut worker_rx).await.is_some(), Ordering::Relaxed);
        });
    })
    .unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let notified = wakes.clone();
    app.set_wake(Some(Arc::new(move || {
        notified.fetch_add(1, Ordering::Relaxed);
    })));
    host.publish_locally.set(Some(local));
    host.publish_from_worker.set(Some(worker));
    app.open_window(WindowOptions::default(), |_| {}).unwrap();
    assert!(local_arrived.load(Ordering::Relaxed), "same-thread wakes settle in the current cycle");
    assert!(!worker_arrived.load(Ordering::Relaxed), "off-thread arrivals cannot extend the current cycle");
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    app.settle().unwrap();
    assert!(worker_arrived.load(Ordering::Relaxed));
}

#[test]
fn accepted_ime_commit_keeps_the_session_through_a_bound_value_write() {
    let (mut app, _) = app();
    let value = app.build(|cx| cx.signal(String::new())).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |mount| {
            let node = mount.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("")))));
            mount.change(node, NodeChange::TestId(Some("editor".into())));
            mount.place(mount.root(), 0, node);
            mount.bind(node, move |read| NodeChange::EditorValue(read.get(value)));
            mount.on(node, HandlerKind::Input, move |write, event| {
                if let HandlerEvent::EditorInput { value: input, .. } = event {
                    write.set(value, (*input).to_owned());
                }
            });
        })
        .unwrap();

    app.update(Some(window), |write| write.focus("editor")).unwrap();
    let active = EditorSession::active(app.window(window).unwrap().tree()).unwrap();
    let (session, revision) = (active.id(), active.editor().document_rev());
    app.dispatch(
        window,
        Input::Editor(EditorEvent::Edit {
            session,
            expected_rev: revision,
            edit: TextEdit::Mark {
                text: "界".into(),
                selection: Some(Range { start: 3, end: 0 }),
                replacement: None,
                clauses: Default::default(),
            },
        }),
    )
    .unwrap();

    let active = EditorSession::active(app.window(window).unwrap().tree()).unwrap();
    assert_eq!(active.editor().value(), "");
    assert_eq!(active.editor().composition().unwrap().text(), "界");
    let revision = active.editor().document_rev();
    app.dispatch(
        window,
        Input::Editor(EditorEvent::Edit {
            session,
            expected_rev: revision,
            edit: TextEdit::Insert { text: "世界".into(), replacement: None },
        }),
    )
    .unwrap();

    let active = EditorSession::active(app.window(window).unwrap().tree()).unwrap();
    assert_eq!(active.id(), session);
    assert_eq!(active.editor().value(), "世界");
    assert_eq!(active.editor().document_rev(), revision + 1);
    assert!(active.editor().composition().is_none());
    assert_eq!(app.update(None, |write| write.get(value)).unwrap(), "世界");
}

#[test]
fn active_composition_owns_editor_keys_before_handlers_submit_and_modal_dismissal() {
    use octara_core::model::input::{EditorCommand, HostReply, InteractionEvent, Key, KeyEvent, Modifiers};
    use octara_core::tree::{overlay::LayerPolicy, transaction::OverlaySpec};
    let (mut app, _) = app();
    let (keys, submissions, dismissals, menu_hits) = app.build(|cx| (cx.signal(0), cx.signal(0), cx.signal(0), cx.signal(0))).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |mount| {
            let modal = mount.create(NodeSpec::new(NodeContent::Box));
            mount.change(modal, NodeChange::Overlay(OverlaySpec { layer: Some(LayerPolicy::modal()), ..Default::default() }));
            mount.place(mount.overlay_root(), 0, modal);
            mount.on(modal, HandlerKind::Dismiss, move |write, _| write.update(dismissals, |count| *count += 1));
            mount.on_command(modal, "menu.escape", move |write| write.update(menu_hits, |count| *count += 1));
            let mut editor = EditorSlot::new("A");
            editor.submit_on_enter = true;
            let node = mount.create(NodeSpec::new(NodeContent::TextInput(Box::new(editor))));
            mount.change(node, NodeChange::TestId(Some("editor".into())));
            mount.place(modal, 0, node);
            mount.on(node, HandlerKind::Key, move |write, _| write.update(keys, |count| *count += 1));
            mount.on(node, HandlerKind::Submit, move |write, _| write.update(submissions, |count| *count += 1));
        })
        .unwrap();
    app.update(Some(window), |write| write.focus("editor")).unwrap();
    let editor = EditorSession::active(app.window(window).unwrap().tree()).unwrap();
    let session = editor.id();
    let expected_rev = editor.editor().document_rev();
    let mark =
        TextEdit::Mark { text: "漢".into(), selection: Some(Range { start: 3, end: 0 }), replacement: None, clauses: Default::default() };
    assert!(app.dispatch(window, Input::Editor(EditorEvent::Edit { session, expected_rev, edit: mark })).unwrap().handled);
    let expected_rev = expected_rev + 1;
    for key in [Key::Enter, Key::Escape, Key::Space, Key::Left, Key::Backspace, Key::Char('1')] {
        let key = KeyEvent::new(key, Modifiers::empty());
        assert!(!app.dispatch(window, Input::Interaction(InteractionEvent::Key(key))).unwrap().handled);
        assert!(!app.dispatch(window, Input::Editor(EditorEvent::KeyIntercept { session, expected_rev, key })).unwrap().handled);
    }
    let command = EditorEvent::Command { session, expected_rev, command: EditorCommand::SelectAll };
    assert!(!app.dispatch(window, Input::Editor(command)).unwrap().handled);
    assert_eq!(app.update(None, |read| (read.get(keys), read.get(submissions), read.get(dismissals))).unwrap(), (0, 0, 0));
    let menu = |chord| Input::Host(HostReply::MenuCommand { name: "menu.escape".into(), chord });
    let chord = Some("escape".parse().unwrap());
    assert!(app.dispatch(window, menu(chord)).unwrap().handled);
    assert_eq!(app.update(None, |read| read.get(menu_hits)).unwrap(), 0);
    assert!(app.dispatch(window, menu(None)).unwrap().handled);
    assert_eq!(app.update(None, |read| read.get(menu_hits)).unwrap(), 1);
    let active = EditorSession::active(app.window(window).unwrap().tree()).unwrap();
    assert_eq!(active.editor().document_rev(), expected_rev);
    assert_eq!(active.editor().composition().unwrap().text(), "漢A");

    let event = EditorEvent::Edit { session, expected_rev, edit: TextEdit::Cancel };
    assert!(app.dispatch(window, Input::Editor(event)).unwrap().handled);
    assert!(app.dispatch(window, menu(chord)).unwrap().handled);
    assert_eq!(app.update(None, |read| read.get(menu_hits)).unwrap(), 2);
    for key in [Key::Enter, Key::Escape] {
        let key = KeyEvent::new(key, Modifiers::empty());
        assert!(app.dispatch(window, Input::Interaction(InteractionEvent::Key(key))).unwrap().handled);
    }
    assert_eq!(app.update(None, |read| (read.get(keys), read.get(submissions), read.get(dismissals))).unwrap(), (2, 1, 1));
}

#[test]
fn a_panic_in_a_write_latches_publication_failure() {
    let (mut app, _) = app();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = app.update(None, |_| panic!("test callback panic"));
    }));
    assert!(outcome.is_err());
    assert!(app.is_failed());
    assert_eq!(app.settle(), Err(AppError::AppFailed));
}

#[test]
fn a_back_gesture_requires_the_same_window_contact_at_completion() {
    use octara_core::model::input::{BackPhase, InteractionEvent};
    let (mut app, _) = app();
    let visits = app.build(|cx| cx.signal(0)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |mount| {
            mount.on_command(mount.root(), "navigation.back", move |write| write.update(visits, |visits| *visits += 1));
        })
        .unwrap();
    let gesture = |id, phase| Input::Interaction(InteractionEvent::BackGesture { id, phase });
    assert!(app.dispatch(window, gesture(4, BackPhase::Started)).unwrap().handled);
    assert!(!app.dispatch(window, gesture(5, BackPhase::Completed)).unwrap().handled);
    assert!(app.dispatch(window, gesture(4, BackPhase::Progress(0.6))).unwrap().handled);
    assert!(app.dispatch(window, gesture(4, BackPhase::Completed)).unwrap().handled);
    assert!(!app.dispatch(window, gesture(4, BackPhase::Completed)).unwrap().handled);
    assert!(app.dispatch(window, gesture(7, BackPhase::Started)).unwrap().handled);
    app.dispatch(window, Input::Interaction(InteractionEvent::WindowActive(false))).unwrap();
    assert!(!app.dispatch(window, gesture(7, BackPhase::Completed)).unwrap().handled);
    assert_eq!(app.update(None, |write| write.get(visits)).unwrap(), 1);
}

#[test]
fn mounted_node_handles_resolve_only_allocations_in_the_receipt() {
    use octara_core::tree::{NodeRef, Retirement};

    let (mut app, _) = app();
    let handles = app.build(|build| build.alloc_scoped_state(None)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |mount| {
            let kept = mount.create(NodeSpec::new(NodeContent::Box));
            let discarded = mount.create(NodeSpec::new(NodeContent::Box));
            mount.place(mount.root(), 0, kept);
            mount.retire(discarded, Retirement::Destroy);
            let kept_handle = mount.retain_node(kept.into());
            let discarded_handle = mount.retain_node(discarded.into());
            assert_eq!(mount.resolve_node(kept_handle), Some(kept.into()));
            *mount.scoped_state_mut(handles).unwrap() = Some((kept_handle, discarded_handle));
        })
        .unwrap();

    let tree = app.window(window).unwrap().tree();
    let child = tree.node_ref(tree.children(tree.root())[0]);
    let (kept, discarded) = app
        .update(Some(window), |write| {
            let (kept, discarded) = write.scoped_state(handles).copied().flatten().unwrap();
            assert_eq!(write.resolve_node(kept), Some(child));
            assert_eq!(write.resolve_node(discarded), None);
            (kept, discarded)
        })
        .unwrap();
    assert!(matches!(child, NodeRef::Existing { .. }));
    app.close_window(window).unwrap();
    app.update(None, |write| {
        assert_eq!(write.resolve_node(kept), None);
        assert_eq!(write.resolve_node(discarded), None);
    })
    .unwrap();
}

#[test]
fn retained_node_handles_check_window_and_end_at_node_destruction() {
    use octara_core::tree::Retirement;

    let (mut app, _) = app();
    let (remove, handle) = app.build(|build| (build.signal(false), build.alloc_scoped_state(None))).unwrap();
    let owner = app
        .open_window(WindowOptions::default(), move |mount| {
            let node = mount.create(NodeSpec::new(NodeContent::Box));
            mount.place(mount.root(), 0, node);
            let retained = mount.retain_node(node.into());
            *mount.scoped_state_mut(handle).unwrap() = Some(retained);
            mount.structure(
                move |read| read.get(remove),
                move |mount, &remove| {
                    if remove {
                        mount.retire(mount.resolve_node(retained).unwrap(), Retirement::Destroy);
                    }
                },
            );
        })
        .unwrap();
    let other = app
        .open_window(WindowOptions::default(), move |mount| {
            assert_eq!(mount.resolve_node(mount.scoped_state(handle).copied().flatten().unwrap()), None);
        })
        .unwrap();
    app.update(Some(other), |write| {
        assert_eq!(write.resolve_node(write.scoped_state(handle).copied().flatten().unwrap()), None);
    })
    .unwrap();
    let retained = app
        .update(Some(owner), |write| {
            let retained = write.scoped_state(handle).copied().flatten().unwrap();
            assert!(write.resolve_node(retained).is_some());
            write.set(remove, true);
            retained
        })
        .unwrap();
    app.update(Some(owner), |write| {
        assert_eq!(write.resolve_node(retained), None);
        write.read(|read| assert_eq!(read.resolve_node(retained), None));
    })
    .unwrap();
}

#[test]
fn caught_mount_scope_panic_restores_the_outer_owner() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (mut app, _) = app();
    let state = app.build(|build| build.alloc_scoped_state(None)).unwrap();
    app.open_window(WindowOptions::default(), move |mount| {
        let outer = mount.scope();
        let mut failed = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            mount.with_named_scope("failing-child", |mount| {
                failed = Some(mount.scope());
                panic!("child mount failed");
            });
        }));
        assert!(result.is_err());
        assert_eq!(mount.scope(), outer);
        mount.retire_scope(failed.unwrap());
        let outer_state = mount.alloc_scoped_state(42);
        *mount.scoped_state_mut(state).unwrap() = Some(outer_state);
    })
    .unwrap();
    app.update(None, |write| {
        let outer_state = write.scoped_state(state).copied().flatten().unwrap();
        assert_eq!(write.scoped_state(outer_state), Some(&42));
    })
    .unwrap();
}

#[test]
fn rejected_mount_invalidates_pending_handles_before_cleanup() {
    let (mut app, _) = app();
    let cleaned = Arc::new(AtomicBool::new(false));
    let observed = cleaned.clone();
    let result = app.open_window(WindowOptions::default(), move |mount| {
        let node = mount.create(NodeSpec::new(NodeContent::Box));
        let handle = mount.retain_node(node.into());
        mount.place(node, 0, node);
        mount.build(|build| {
            build.on_cleanup(move |cleanup| {
                cleanup.read(|read| assert_eq!(read.resolve_node(handle), None));
                observed.store(true, Relaxed);
            });
        });
    });
    assert!(matches!(result, Err(AppError::Transaction { .. })));
    assert!(cleaned.load(Relaxed));
    assert_eq!(app.windows().count(), 0);
}

#[test]
fn mount_panic_invalidates_pending_handles_before_shutdown() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (mut app, _) = app();
    let cleaned = Arc::new(AtomicBool::new(false));
    let observed = cleaned.clone();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        app.open_window(WindowOptions::default(), move |mount| {
            let node = mount.create(NodeSpec::new(NodeContent::Box));
            let handle = mount.retain_node(node.into());
            mount.build(|build| {
                build.on_cleanup(move |cleanup| {
                    cleanup.read(|read| assert_eq!(read.resolve_node(handle), None));
                    observed.store(true, Relaxed);
                });
            });
            panic!("mount panic before committing");
        })
    }));
    assert!(outcome.is_err());
    assert!(app.is_failed());
    app.shutdown();
    assert!(cleaned.load(Relaxed));
}
