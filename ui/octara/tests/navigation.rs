use std::{
    any::Any,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

use octara::model::geometry::{LayoutBox, Point, WindowViewport};
use octara::model::input::ContactTarget;
use octara::module::{CallTicket, ModuleCallCx, ModuleError, ModuleEvent, ModuleId, ModuleInstallCx, OctaraModule};
use octara::prelude::*;
use octara::tree::{NodeId, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara::{BackPhase, CommitOutput, HostEngine, HostReply, Input, InteractionEvent, ProjectError, ProjectFeedback};

struct TestHost;

impl HostEngine for TestHost {
    fn project(&mut self, tree: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        let updates = tree
            .nodes()
            .filter_map(|(node, _)| {
                let (_, offset) = tree.scroll(node)?.requested?;
                Some(RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Resolve { offset, clamped: false } })
            })
            .collect();
        Ok(ProjectFeedback { updates, ..Default::default() })
    }

    fn commit(&mut self, _: &mut octara::tree::Tree, _: octara::WindowViewport, _: std::time::Duration) -> CommitOutput {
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

fn app() -> App {
    App::new(|_, _| Box::new(TestHost))
}

fn node(app: &App, window: WindowId, name: &str) -> NodeId {
    let [id] = app.window(window).unwrap().runtime().tree().test_ids(name) else { panic!("one {name} node") };
    *id
}

fn press(app: &mut App, window: WindowId, name: &str) {
    let id = node(app, window, name);
    let target = app.window(window).unwrap().runtime().tree().guard(id);
    assert!(app.dispatch(window, Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate })).unwrap().handled);
}

fn url_event(url: &str, source: UrlSource) -> SystemEvent {
    SystemEvent::OpenUrl(UrlPayload::new(url, source).unwrap())
}

#[test]
fn launch_urls_drain_in_order_and_live_urls_follow_window_preference() {
    let mut app = app();
    let log = app.build(|cx| cx.signal(Vec::new())).unwrap();
    let mut send = |url, source| app.dispatch_system(None, url_event(url, source)).unwrap();
    assert!(!send("octara://launch/1", UrlSource::ApplicationLaunch).delivered);
    assert!(!send("octara://launch/2", UrlSource::ApplicationLaunch).delivered);

    let mount = move |build: &mut BuildCx<'_>| {
        build.on_open_url(move |write, url| {
            let window = write.window_id().unwrap();
            write.update(log, |log| log.push((window, url.path_query_fragment().to_owned())));
            true
        });
        hstack()
    };
    let first = app.open_window(WindowOptions::default(), mount).unwrap();
    let second = app.open_window(WindowOptions::default(), mount).unwrap();
    app.dispatch(second, Input::Interaction(InteractionEvent::WindowActive(true))).unwrap();
    assert!(app.dispatch_system(None, url_event("octara://open/3", UrlSource::SingleInstance)).unwrap().handled);
    assert!(app.dispatch_system(Some(first), url_event("octara://open/4", UrlSource::Platform)).unwrap().handled);
    app.close_window(second).unwrap();
    assert!(app.dispatch_system(Some(second), url_event("octara://open/5", UrlSource::Platform)).unwrap().handled);

    let actual = app.update(|write| write.get(log)).unwrap();
    let expected = [(first, "/1"), (first, "/2"), (second, "/3"), (first, "/4"), (first, "/5")];
    assert!(actual.iter().map(|(window, path)| (*window, path.as_str())).eq(expected));
}

const COLD_LINKS: ModuleId = ModuleId("test.cold_links");

#[derive(Clone)]
struct Tap(&'static str);

impl ModuleEvent for Tap {
    const MODULE: ModuleId = COLD_LINKS;
    const EVENT: &'static str = "tap";
}

struct ColdLinks;

impl OctaraModule for ColdLinks {
    fn id(&self) -> ModuleId {
        COLD_LINKS
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        cx.dispatcher().emit_with_system(Tap("activate"), None, url_event("octara://launch/tap", UrlSource::ApplicationLaunch))
    }

    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        cx.reply_erased(Err(ModuleError::Unavailable)).unwrap();
    }
}

#[test]
fn prepared_app_delivers_cold_module_events_and_urls_to_the_first_window() {
    let mut app = app();
    let log = app.build(|cx| cx.signal(Vec::<String>::new())).unwrap();
    let definition = AppDefinition::new().with_module(ColdLinks).window(WindowDefinition::new(WindowOptions::default(), move |cx| {
        cx.on_module_event::<Tap>(move |write, tap| {
            assert!(write.window_id().is_some());
            write.update(log, |log| log.push(tap.0.into()));
        });
        cx.on_open_url(move |write, url| {
            write.update(log, |log| log.push(url.path_query_fragment().into()));
            true
        });
        hstack()
    }));
    let prepared = definition.prepare(&mut app, None).unwrap();
    let dispatcher = app.runtime().module_dispatcher();
    dispatcher.dispatch_system(None, url_event("octara://launch/direct", UrlSource::ApplicationLaunch)).unwrap();
    assert!(!app.runtime_mut().settle().unwrap().delivered);
    assert!(app.update(|w| w.get(log)).unwrap().is_empty());

    assert_eq!(prepared.mount(&mut app, |_| {}).unwrap().len(), 1);
    assert_eq!(app.update(|w| w.get(log)).unwrap(), ["activate", "/tap", "/direct"]);
}

#[test]
fn router_round_trips_browser_and_native_urls_through_guards_and_restart() {
    let mut app = app();
    let slot = Arc::new(Mutex::new(None));
    let dirty = app.build(|cx| cx.signal(false)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), {
            let slot = slot.clone();
            move |build| {
                let router = Router::persisted(
                    build,
                    "test-router",
                    || "home".to_owned(),
                    RouteCodec::new(
                        |route| format!("/route/{route}"),
                        |url| {
                            if !matches!(url.scheme(), "octara" | "https") {
                                return None;
                            }
                            url.path_query_fragment().strip_prefix("/route/").map(str::to_owned)
                        },
                    ),
                );
                let navigator = router.navigator();
                *slot.lock().unwrap() = Some(navigator);
                build.on_before_leave(navigator, move |read, _, _| !read.get(dirty));
                route_stack(navigator, RouteMount::Unmount, |_, route| hstack().test_id(route.clone()))
            }
        })
        .unwrap();
    let send = |app: &mut App, url, source| app.dispatch_system(Some(window), url_event(url, source)).unwrap();
    let navigator = slot.lock().unwrap().unwrap();
    send(&mut app, "https://example.test/route/inbox", UrlSource::BrowserLocation);
    send(&mut app, "octara://open/route/details", UrlSource::Platform);
    assert_eq!(app.update(|w| w.read(|r| navigator.stack(r))).unwrap(), ["inbox", "details"]);
    app.update(|w| w.set(dirty, true)).unwrap();
    send(&mut app, "https://example.test/route/other", UrlSource::BrowserHistory);
    node(&app, window, "details");
    app.update(|w| w.set(dirty, false)).unwrap();
    assert!(app.update(|w| navigator.go(w, -1)).unwrap());
    send(&mut app, "https://example.test/route/inbox", UrlSource::BrowserTraversal);
    node(&app, window, "inbox");
    assert!(app.update(|w| w.read(|r| navigator.can_go_forward(r))).unwrap());
    assert!(!send(&mut app, "file:///route/other", UrlSource::Platform).handled);

    let mut restored = App::new(|_, _| Box::new(TestHost));
    assert!(restored.import_persisted(app.export_persisted()));
    let window = restored
        .open_window(WindowOptions::default(), |build| {
            let navigator = Router::persisted(
                build,
                "test-router",
                || "fallback".to_owned(),
                RouteCodec::new(|route| format!("/route/{route}"), |_| None),
            )
            .navigator();
            route_stack(navigator, RouteMount::Unmount, |_, route| hstack().test_id(route.clone()))
        })
        .unwrap();
    node(&restored, window, "inbox");
}

#[test]
fn close_uses_the_nearest_live_provider_even_inside_a_portal() {
    let mut app = app();
    let (outer, inner) = app
        .build(|b| {
            assert!(b.close_handle().is_none());
            (b.signal(true), b.signal(true))
        })
        .unwrap();
    let saved = Arc::new(Mutex::new(None));
    let window = app
        .open_window(WindowOptions::default(), {
            let saved = saved.clone();
            move |_| {
                show(
                    move |r| r.get(outer),
                    move |b| {
                        b.provide_close(move |w| w.set(outer, false));
                        vstack()
                            .child(scoped(move |b| {
                                let close = b.close_handle().unwrap();
                                hstack()
                                    .test_id("close-outer")
                                    .semantic_role(SemanticRole::Button)
                                    .focusable()
                                    .on_tap(move |w| close.close(w))
                            }))
                            .child(hstack().portal(move |r| r.get(inner), {
                                let saved = saved.clone();
                                move |b| {
                                    let owner = b.scope();
                                    b.provide_close(move |w| {
                                        assert_eq!(w.scope(), owner);
                                        w.set(inner, false);
                                    });
                                    *saved.lock().unwrap() = b.close_handle();
                                    scoped(move |b| {
                                        let close = b.close_handle().unwrap();
                                        hstack()
                                            .test_id("close-inner")
                                            .semantic_role(SemanticRole::Button)
                                            .focusable()
                                            .on_tap(move |w| close.close(w))
                                    })
                                }
                            }))
                    },
                )
            }
        })
        .unwrap();

    press(&mut app, window, "close-inner");
    assert_eq!(app.update(|w| (w.get(outer), w.get(inner))).unwrap(), (true, false));
    let retired = saved.lock().unwrap().unwrap();
    app.update(|w| w.set(inner, true)).unwrap();
    app.update(|w| retired.close(w)).unwrap();
    assert!(app.update(|w| w.get(inner)).unwrap());
    press(&mut app, window, "close-outer");
    assert!(!app.update(|w| w.get(outer)).unwrap());
}

#[test]
fn navigator_guards_all_mutations_and_persists_back_and_forward_history() {
    let mut app = app();
    let (nav, block) = app
        .build(|b| {
            let nav = b.persisted_navigator("nav", || "home".to_owned());
            let block = b.signal(false);
            b.on_before_leave(nav, move |r, from, to| !(from == "form" && from != to && r.get(block)));
            (nav, block)
        })
        .unwrap();
    app.update(|w| {
        assert!(nav.push(w, "search".into()));
        assert!(nav.push(w, "form".into()));
        w.set(block, true);
        assert!(!nav.push(w, "new".into()));
        assert!(!nav.replace(w, "replacement".into()));
        assert!(!nav.pop(w));
        assert!(!nav.go(w, -2));
        assert!(!nav.pop_to_root(w));
        assert!(!nav.reset(w, ["discarded".into()]));
        assert_eq!(w.read(|r| (nav.current(r), nav.depth(r))), ("form".into(), 3));
        w.set(block, false);
        assert!(nav.pop(w));
        assert_eq!(w.read(|r| nav.stack(r)), ["home", "search"]);
    })
    .unwrap();

    let mut restored = restored_app(app.export_persisted());
    let nav: Navigator<String> = restored.build(|b| b.persisted_navigator("nav", || panic!("restored route"))).unwrap();
    restored
        .update(|w| {
            let state = w.read(|r| (nav.stack(r), nav.can_go_back(r), nav.can_go_forward(r)));
            assert_eq!(state, (vec!["home".to_owned(), "search".to_owned()], true, true));
            assert!(!nav.go(w, isize::MAX));
            assert!(nav.go(w, 1));
            assert_eq!(w.read(|r| nav.current(r)), "form");
            assert!(nav.pop_to_root(w));
            assert!(nav.replace(w, "root".into()));
            assert!(nav.push(w, "branch".into()));
            assert!(!w.read(|r| nav.can_go_forward(r)));
            assert!(!nav.reset(w, []));
            assert!(nav.reset(w, ["fresh".into(), "detail".into()]));
            assert_eq!(w.read(|r| nav.stack(r)), ["fresh", "detail"]);
        })
        .unwrap();
}

fn restored_app(state: RestartState) -> App {
    let mut restored = app();
    assert!(restored.import_persisted(state));
    restored
}

#[test]
fn route_mount_modes_preserve_or_reset_page_identity_and_editor_state() {
    for mode in [RouteMount::KeepAlive, RouteMount::Unmount] {
        let mut app = app();
        let nav = app.build(|b| b.navigator("home")).unwrap();
        let draft = Arc::new(Mutex::new(None));
        let cleanups = Arc::new(AtomicUsize::new(0));
        let window = app
            .open_window(WindowOptions::default(), {
                let (draft, cleanups) = (draft.clone(), cleanups.clone());
                move |_| {
                    route_stack(nav, mode, move |b, route| {
                        if *route != "home" {
                            return text(*route).test_id("second");
                        }
                        let value = b.signal(String::new());
                        *draft.lock().unwrap() = Some(value);
                        let cleanups = cleanups.clone();
                        b.on_cleanup(move |_| {
                            cleanups.fetch_add(1, Relaxed);
                        });
                        vstack()
                            .overflow_y(Overflow::Scroll)
                            .test_id("scroll")
                            .child(input().test_id("draft").value(value))
                            .child(hstack().portal(|_| true, |_| text("portal").test_id("portal")))
                    })
                }
            })
            .unwrap();
        let original = node(&app, window, "draft");
        let value = draft.lock().unwrap().unwrap();
        let scroll = node(&app, window, "scroll");
        app.update_window(window, |w| {
            w.set(value, "draft text".to_owned());
            w.scroll_to(scroll, Vec2::new(0.0, 42.0));
        })
        .unwrap();
        app.update(|w| assert!(nav.push(w, "second"))).unwrap();
        let tree = app.window(window).unwrap().runtime().tree();
        if mode == RouteMount::KeepAlive {
            let [portal] = tree.test_ids("portal") else { panic!("retained page retains its portal") };
            assert!(!tree.is_shown(*portal));
            assert!(!tree.is_shown(original));
        } else {
            assert!(tree.node(original).is_none());
        }
        app.update(|w| assert!(nav.pop(w))).unwrap();

        let revisited = node(&app, window, "draft");
        let scroll = node(&app, window, "scroll");
        let tree = app.window(window).unwrap().runtime().tree();
        let editor = tree.editor(revisited).unwrap();
        if mode == RouteMount::KeepAlive {
            assert_eq!(revisited, original);
            assert_eq!(editor.value(), "draft text");
            assert_eq!(tree.scroll(scroll).unwrap().offset.y, 42.0);
            assert_eq!(cleanups.load(Relaxed), 0);
            assert!(tree.is_shown(node(&app, window, "portal")));
        } else {
            assert_ne!(revisited, original);
            assert_eq!(editor.value(), "");
            assert_eq!(tree.scroll(scroll).unwrap().offset.y, 0.0);
            assert_eq!(cleanups.load(Relaxed), 1);
        }
    }
}

#[test]
fn native_back_commits_once_and_uses_guards_for_the_active_page() {
    let mut app = app();
    let (nav, block) = app.build(|b| (b.navigator("root"), b.signal(true))).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |_| {
            route_stack(nav, RouteMount::KeepAlive, move |b, route| {
                if *route == "form" {
                    b.on_before_leave(nav, move |r, _, _| !r.get(block));
                }
                text(*route)
            })
        })
        .unwrap();
    let back = |app: &mut App, token, phase| {
        app.dispatch(window, Input::Interaction(InteractionEvent::BackGesture { id: token, phase })).unwrap().handled
    };

    assert!(app.window(window).unwrap().runtime().back_target().is_none());
    assert!(!back(&mut app, 1, BackPhase::Started));
    app.update(|w| assert!(nav.push(w, "form"))).unwrap();
    assert!(app.window(window).unwrap().runtime().back_target().is_some());
    assert!(back(&mut app, 2, BackPhase::Started));
    assert!(back(&mut app, 2, BackPhase::Progress(0.8)));
    assert!(!back(&mut app, 2, BackPhase::Completed));
    assert_eq!(app.update(|w| w.read(|r| nav.current(r))).unwrap(), "form");
    app.update(|w| w.set(block, false)).unwrap();
    assert!(back(&mut app, 3, BackPhase::Started));
    assert!(back(&mut app, 3, BackPhase::Cancelled));
    assert!(!back(&mut app, 3, BackPhase::Completed));
    assert!(back(&mut app, 4, BackPhase::Started));
    app.update(|w| assert!(nav.pop(w))).unwrap();
    app.update(|w| {
        w.set(block, true);
        assert!(nav.go(w, 1)); // The retained form's guard does not apply to root.
        w.set(block, false);
    })
    .unwrap();
    assert!(!back(&mut app, 4, BackPhase::Completed));
    assert!(back(&mut app, 5, BackPhase::Started));
    assert!(back(&mut app, 5, BackPhase::Completed));
    assert!(!back(&mut app, 5, BackPhase::Completed));
    assert!(app.window(window).unwrap().runtime().back_target().is_none());
    assert_eq!(app.update(|w| w.read(|r| nav.current(r))).unwrap(), "root");
}
#[test]
fn prepared_application_cannot_mount_into_another_runtime() {
    let mut original = App::new(|_, _| unreachable!("no window requested"));
    let mut different = App::new(|_, _| unreachable!("no window requested"));
    let prepared = AppDefinition::new().prepare(&mut original, None).unwrap();
    assert_eq!(prepared.mount(&mut different, |_| {}), Err(octara::AppError::PreparedAppMismatch));
}
