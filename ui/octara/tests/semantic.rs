use octara::model::input::ContactTarget;
use octara::prelude::*;
use octara::tree::{NodeId, Tree, TreeDelta};
use octara::{CommitOutput, HostEngine, HostReply, Input, ProjectError, ProjectFeedback};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

struct Host;

impl HostEngine for Host {
    fn project(&mut self, _: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        Ok(ProjectFeedback::default())
    }

    fn commit(&mut self, _: &mut Tree, _: WindowViewport, _: Duration) -> CommitOutput {
        CommitOutput::default()
    }

    fn rollback(&mut self) {}

    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }

    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }
}

#[test]
fn semantic_projection_is_lazy_compact_guarded_and_redacted() {
    let mut app = App::new(|_, _| Box::new(Host));
    let reads = Rc::new(Cell::new(0));
    let reads_in_view = reads.clone();
    let value = app.build(|build| build.signal(0)).unwrap();
    let shown = app.build(|build| build.signal(true)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |_| {
            vstack()
                .child(hstack().child(vstack().child(show(
                    move |read| read.get(shown),
                    move |_| {
                        let reads = reads_in_view.clone();
                        hstack()
                            .semantic_key("jobs")
                            .semantic_role(SemanticRole::Region)
                            .semantic_label("Jobs")
                            .semantic_data(move |read| {
                                reads.set(reads.get() + 1);
                                read.get(value).into()
                            })
                            .semantic_action("add", "add(count)", move |write, args| {
                                let Some(count) = args.and_then(SemanticValue::as_i64) else { return false };
                                write.update(value, |value| *value += count);
                                true
                            })
                    },
                ))))
                .child(hstack().decorative().child(text("decorative")))
                .child(
                    hstack()
                        .sensitive()
                        .semantic_key("secret key")
                        .semantic_label(|_: &mut ReadCx<'_>| -> String { panic!("sensitive label evaluated") })
                        .semantic_data(|_| panic!("sensitive data evaluated"))
                        .child(text("secret contents")),
                )
        })
        .unwrap();
    app.update(|write| write.set(value, 1)).unwrap();
    assert_eq!(reads.get(), 0);

    let first = app.semantic_snapshot(window).unwrap();
    assert_eq!(first.protocol, SEMANTIC_PROTOCOL);
    assert_eq!(first.nodes.len(), 3);
    assert_eq!(reads.get(), 1);
    let control = &first.nodes[1];
    assert_eq!(control.key.as_deref(), Some("jobs"));
    assert_eq!(control.parent, Some(first.nodes[0].target));
    assert_eq!(control.data, Some(1.into()));
    assert_eq!(control.actions[0].hint, "add(count)");
    assert_eq!(first.nodes[2].text.as_deref(), Some("<redacted>"));
    assert!(first.nodes[2].key.is_none());

    let invoke = || HostReply::SemanticAction {
        target: control.target,
        action: SemanticAction::Invoke { command: "add".into(), args: Some(2.into()) },
    };
    assert!(app.dispatch(window, Input::Host(invoke())).unwrap().handled);
    let second = app.semantic_snapshot(window).unwrap();
    let delta = second.delta_from(&first).unwrap();
    assert_eq!(delta.upserted.len(), 1);
    assert_eq!(delta.upserted[0].data, Some(3.into()));
    assert!(delta.order.is_none());

    app.update(|write| write.set(shown, false)).unwrap();
    app.update(|write| write.set(shown, true)).unwrap();
    let third = app.semantic_snapshot(window).unwrap();
    assert!(third.delta_from(&second).unwrap().removed.contains(&control.target));
    assert!(!app.dispatch(window, Input::Host(invoke())).unwrap().delivered);
}

#[test]
fn semantic_text_actions_use_the_editor_commit_path() {
    let mut app = App::new(|_, _| Box::new(Host));
    let draft = app.build(|build| build.signal(String::from("old draft"))).unwrap();
    let password = app.build(|build| build.signal(String::from("existing secret"))).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |_| {
            vstack().child(input().bind_value(draft).semantic_key("draft")).child(input().bind_value(password).secure(true))
        })
        .unwrap();
    let snapshot = app.semantic_snapshot(window).unwrap();
    let draft_node = snapshot.nodes.iter().find(|node| node.key.as_deref() == Some("draft")).unwrap();
    let secret_node = snapshot.nodes.iter().find(|node| node.sensitive).unwrap();
    assert_eq!(secret_node.text.as_deref(), Some("<redacted>"));
    let event = |target, text: &str| Input::Host(HostReply::SemanticAction { target, action: SemanticAction::SetText(text.into()) });
    assert!(app.dispatch(window, event(draft_node.target, "새 초안")).unwrap().handled);
    assert_eq!(app.update(|write| write.get(draft)).unwrap(), "새 초안");
    assert!(!app.dispatch(window, event(secret_node.target, "new secret")).unwrap().handled);
    assert_eq!(app.update(|write| write.get(password)).unwrap(), "existing secret");
}
