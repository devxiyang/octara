#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

#[path = "headless/scrolling.rs"]
mod scrolling;

#[path = "headless/native_views.rs"]
mod native_views;

#[path = "headless/cutouts.rs"]
mod cutouts;

#[path = "headless/text_selection.rs"]
mod text_selection;

#[path = "headless/telemetry.rs"]
mod telemetry;

#[path = "headless/tooltip.rs"]
mod tooltip;

#[path = "headless/gestures.rs"]
mod gestures;

#[path = "headless/glass.rs"]
mod glass;

#[path = "headless/documents.rs"]
mod documents;

#[path = "headless/replay.rs"]
mod replay;

#[path = "headless/printing.rs"]
mod printing;

use octara::{
    prelude::*,
    runtime::{HandlerEvent, HandlerOutcome, HostCommand, Input},
    tree::{arbiter::InteractionPayload, overlay::LayerPolicy},
};
use octara_core::model::{
    capture::CaptureSource,
    input::{EditorEvent, HostReply, InteractionEvent, PointerId, PointerKind, TextEdit},
    motion::Animation,
    semantic::SemanticAction,
    style::{Overflow, StyleProp},
};
use octara_inspect::{
    AgentAction, AgentCommand, AgentReceipt, AgentRequest, HeadlessDriver, TargetRef,
    protocol::{Delivery, EditorSnapshot, TreeSnapshot},
};
use octara_pipeline::NativeEngineConfig;
use std::time::Duration;

fn driver() -> HeadlessDriver {
    HeadlessDriver::with_namespace([11, 29], NativeEngineConfig { check_layout_cache: true, ..Default::default() })
}

fn options() -> WindowOptions {
    WindowOptions {
        viewport: WindowViewport { size: Size::new(260.0, 180.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() },
        ..Default::default()
    }
}

fn run(driver: &mut HeadlessDriver, id: WindowId, command: AgentCommand) -> AgentReceipt {
    let request = AgentRequest::new(Some(id), command);
    let receipt = driver.execute(request.clone());
    octara_inspect::conformance::verify_receipt(&request, &receipt).unwrap();
    receipt
}

fn observe(driver: &mut HeadlessDriver, id: WindowId) -> TreeSnapshot {
    let receipt = run(driver, id, AgentCommand::Observe);
    assert!(receipt.ok && receipt.progress.settled, "{receipt:?}");
    receipt.snapshot.unwrap()
}

fn target(driver: &HeadlessDriver, id: WindowId, test_id: &str) -> TargetRef {
    let tree = driver.app().runtime().window(id).unwrap().tree();
    let [node] = tree.test_ids(test_id) else { panic!("expected a single node for {test_id}") };
    tree.guard(*node)
}

#[test]
fn pointer_moves_within_the_current_hover_keep_the_logical_frame() {
    use std::{cell::RefCell, rc::Rc};

    let mut driver = driver();
    let hover = Rc::new(RefCell::new(Vec::new()));
    let observed = hover.clone();
    let window = driver
        .app_mut()
        .open_window(options(), move |_| {
            let observed = observed.clone();
            vstack()
                .child(hstack().width(40).height(40).test_id("first").on_hover(move |_, active| observed.borrow_mut().push(active)))
                .child(hstack().width(40).height(40).test_id("second"))
        })
        .unwrap();

    let mouse = |pos| Input::Interaction(InteractionEvent::PointerMove { id: PointerId(1), pos, mods: Modifiers::empty() });
    let first = Point::new(8.0, 8.0);
    driver.app_mut().dispatch(window, mouse(first)).unwrap();
    assert_eq!(*hover.borrow(), [true]);

    let window_state = |driver: &HeadlessDriver| {
        let runtime = driver.app().runtime();
        let window = runtime.window(window).unwrap();
        (runtime.now(), window.tree().revision(), window.last_commit().unwrap().frame)
    };
    let settled = window_state(&driver);
    let within = Point::new(12.0, 12.0);
    let boundary = Point::new(8.0, 48.0);
    let at = Duration::from_millis(1);
    assert!(driver.app_mut().runtime_mut().move_pointer_within_hover(window, within, at));
    assert_eq!(window_state(&driver), settled);
    assert_eq!(*hover.borrow(), [true]);

    assert!(!driver.app_mut().runtime_mut().move_pointer_within_hover(window, boundary, at));
    assert_eq!(window_state(&driver), settled);
    driver.app_mut().dispatch(window, mouse(boundary)).unwrap();
    assert_eq!(*hover.borrow(), [true, false]);
}

#[test]
fn painted_capture_reports_when_no_gpu_provider_is_installed() {
    let mut driver = driver();
    let window = driver.app_mut().open_window(options(), |_| hstack().background(rgb(0x0066ff))).unwrap();
    let receipt = run(&mut driver, window, AgentCommand::Capture { source: CaptureSource::Painted, settle_ms: 0 });
    assert_eq!(receipt.code.as_deref(), Some("CAPTURE_UNAVAILABLE"));
    assert!(receipt.capture.is_none());
}

#[test]
fn authored_external_texture_updates_the_retained_image_without_loading_pixels() {
    use octara_render::frame::{DrawPayload, assets::ImageBindingSource};
    let mut driver = HeadlessDriver::default();
    let first = ExternalTextureHandle::new(ExternalTextureKind::Metal, (40, 20), ());
    let texture = driver.app_mut().build(|b| b.signal(first.clone())).unwrap();
    let window = driver
        .app_mut()
        .open_window(options(), move |_| {
            image_source(move |r: &mut ReadCx<'_>| ImageSource::External(r.get(texture)))
                .width(100)
                .height(80)
                .object_fit(ObjectFit::Contain)
                .test_id("external")
        })
        .unwrap();
    let sample = |driver: &mut HeadlessDriver| {
        let runtime = driver.app().runtime().window(window).unwrap();
        let [node] = runtime.tree().test_ids("external") else { panic!("expected the external image node") };
        let node = *node;
        let state = runtime.tree().media_source(node).unwrap().state.clone();
        let (texture, rect) = driver
            .with_sampled_frame(window, |sample| {
                let observed = sample.observe().unwrap();
                let mut draws = observed.draws_for(node).filter_map(|draw| {
                    let DrawPayload::Image(image) = draw.item.decoded_payload()? else { return None };
                    let ImageBindingSource::External(texture) = observed.assets.image(image.texture_slot)? else {
                        panic!("external image became a CPU image");
                    };
                    Some((texture.clone(), draw.local_bounds()))
                });
                let draw = draws.next().expect("external image reaches the frame");
                assert!(draws.next().is_none());
                draw
            })
            .unwrap();
        (state, texture, rect)
    };
    driver.advance_to(std::time::Duration::from_millis(1)).unwrap();
    let (state, published_texture, rect) = sample(&mut driver);
    assert_eq!(state, ImageState::Ready { natural_size: (40, 20) });
    assert_eq!(published_texture, first);
    assert_eq!(rect, Rect::new(0.0, 15.0, 100.0, 50.0));

    let next = ExternalTextureHandle::new(ExternalTextureKind::Metal, (40, 20), ());
    driver.app_mut().update(|w| w.set(texture, next.clone())).unwrap();
    driver.advance_to(std::time::Duration::from_millis(2)).unwrap();
    assert_eq!(sample(&mut driver).1, next);
}

#[test]
fn overlay_stack_places_children_in_one_cell_and_dividers_follow_parent_axis() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            vstack().child((
                zstack()
                    .width(60)
                    .height(40)
                    .child((hstack().size(10).test_id("overlay-first"), hstack().size(12).test_id("overlay-second"))),
                hstack().width(60).height(24).child(divider().test_id("vertical-divider")),
                vstack().width(60).height(24).child(divider().test_id("horizontal-divider")),
            ))
        })
        .unwrap();
    let window = driver.app().runtime().window(id).unwrap();
    let geometry = |key| window.geometry(window.tree().test_ids(key)[0]).unwrap().rect;
    let first = geometry("overlay-first");
    let second = geometry("overlay-second");
    assert_eq!((first.x, first.y), (second.x, second.y));
    let vertical = geometry("vertical-divider");
    assert_eq!((vertical.w, vertical.h), (1.0, 24.0));
    let horizontal = geometry("horizontal-divider");
    assert_eq!((horizontal.w, horizontal.h), (60.0, 1.0));
}

#[test]
fn locale_and_text_scale_reach_logical_portals_and_update_native_layout() {
    let mut driver = driver();
    let window = driver
        .app_mut()
        .open_window(options(), |_| {
            hstack()
                .child(hstack().portal(
                    |_| true,
                    |_| {
                        vstack().child(
                            text("View 42")
                                .test_id("portal-text")
                                .padding_start(6)
                                .border_end(2)
                                .font_size(16)
                                .line_height(LineHeight::Len(logical_pixels(20.0))),
                        )
                    },
                ))
                .child(
                    hstack()
                        .text_direction(Direction::Ltr)
                        .portal(|_| true, |_| vstack().child(text("Fixed direction").test_id("fixed").padding_start(7))),
                )
        })
        .unwrap();
    let portal = target(&driver, window, "portal-text").node().unwrap();
    let fixed = target(&driver, window, "fixed").node().unwrap();
    let tree = driver.app().runtime().window(window).unwrap().tree();
    assert_eq!(tree.text_style(portal).direction, Direction::Ltr);
    assert_eq!(tree.layout_style(portal).padding.left, LayoutLength::Px(6.0));

    let prefs = SystemPreferences { locale: "fa-IR".into(), text_scale: 1.5, ..SystemPreferences::default() };
    driver.dispatch(window, Input::Host(HostReply::SystemPreferencesChanged(prefs))).unwrap();
    let runtime = driver.app().runtime().window(window).unwrap();
    let tree = runtime.tree();
    let layout = runtime.geometry(portal).unwrap();
    assert_eq!(tree.text_style(portal).direction, Direction::Rtl);
    assert_eq!(tree.text_style(portal).font_size, 24.0);
    assert_eq!(tree.text_style(portal).line_height, 30.0);
    assert_eq!((layout.padding.left, layout.padding.right), (0.0, 6.0));
    assert_eq!((layout.border.left, layout.border.right), (2.0, 0.0));
    assert_eq!(tree.text_style(fixed).direction, Direction::Ltr);
    assert_eq!(tree.layout_style(fixed).padding.left, LayoutLength::Px(7.0));
}

#[test]
fn tri_state_and_description_are_observed_on_the_authoring_node() {
    let mut driver = driver();
    let checked = driver.app_mut().build(|b| b.signal(Checked::Mixed)).unwrap();
    let window = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack()
                .child(hstack().test_id("check").semantic_role(SemanticRole::Toggle).checked(checked).described_by("description"))
                .child(text("Changes apply to all rows").test_id("description").semantic_role(SemanticRole::Status))
        })
        .unwrap();
    let check = target(&driver, window, "check");
    let description = target(&driver, window, "description");
    for value in [Checked::Mixed, Checked::Checked, Checked::Unchecked] {
        driver.app_mut().update(|w| w.set(checked, value)).unwrap();
        let snapshot = observe(&mut driver, window);
        let node = snapshot.nodes.iter().find(|node| node.target == check).unwrap();
        assert_eq!(node.checked, Some(value));
        assert_eq!(node.relations.described_by, Some(description));
        assert_eq!(node.role, Some(SemanticRole::Toggle));
    }
}

fn act(driver: &mut HeadlessDriver, id: WindowId, target: TargetRef, action: AgentAction) -> AgentReceipt {
    run(driver, id, AgentCommand::Act { target, action })
}

fn handled(driver: &mut HeadlessDriver, id: WindowId, target: TargetRef, action: AgentAction) {
    let receipt = act(driver, id, target, action);
    assert!(receipt.ok, "{receipt:?}");
    assert_eq!(receipt.handled, Some(true), "{receipt:?}");
}

fn active_editor(driver: &mut HeadlessDriver, id: WindowId) -> EditorSnapshot {
    observe(driver, id).editor.expect("active editor")
}

#[test]
fn reopening_an_exiting_overlay_rejects_old_agent_targets_and_completion() {
    let mut driver = driver();
    let open = driver.app_mut().build(|b| b.signal(false)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            hstack().width(80).height(30).focusable().test_id("exit-opener").overlay(
                Placement::BELOW,
                move |r| r.get(open),
                move |_| {
                    vstack()
                        .width(120)
                        .height(50)
                        .style(StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                            Transition::fade().insert,
                            TransitionPhase::new(Animation::EaseInOut(0.5), 1.0, TransitionOffset::None),
                        ))))
                        .background(rgb(0x123456))
                        .layer(LayerPolicy::modal(), move |w| w.set(open, false))
                        .child(hstack().height(30).focusable().autofocus().test_id("exit-target"))
                        .test_id("exit-panel")
                },
            )
        })
        .unwrap();
    let opener = target(&driver, id, "exit-opener");
    handled(&mut driver, id, opener, AgentAction::Focus);
    driver.app_mut().update(|w| w.set(open, true)).unwrap();
    let old = target(&driver, id, "exit-target");
    let old_panel = target(&driver, id, "exit-panel").node().unwrap();
    driver.advance_to(std::time::Duration::from_millis(200)).unwrap();
    assert_eq!(observe(&mut driver, id).focus, Some(old));

    driver.app_mut().update(|w| w.set(open, false)).unwrap();
    let state = driver.app().runtime().window(id).unwrap();
    let ticket = state.tree().pending_exit(old_panel).expect("panel is still fading");
    assert!(state.tree().node(old.node().unwrap()).is_some());
    assert_eq!(observe(&mut driver, id).focus, Some(opener));
    let stale = act(&mut driver, id, old, AgentAction::Focus);
    assert_eq!(stale.code.as_deref(), Some("STALE_TARGET"));
    assert_eq!(stale.delivery, Delivery::Refused);

    driver.app_mut().update(|w| w.set(open, true)).unwrap();
    let replacement = target(&driver, id, "exit-target");
    assert_ne!(old, replacement);
    let stale_completion = driver.app_mut().dispatch(id, Input::Host(HostReply::ExitFinished(ticket))).unwrap();
    assert!(!stale_completion.delivered);
    assert_eq!(observe(&mut driver, id).focus, Some(replacement));
    assert!(driver.app().runtime().window(id).unwrap().tree().node(old_panel).is_none());
}

#[test]
fn cjk_ime_keeps_the_renamed_file_session_across_reorder_and_rejects_retired_target() {
    let mut driver = driver();
    let list = driver.app_mut().build(|cx| cx.list::<u64, String>()).unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.push_row(list, 1, "alpha".into());
            w.push_row(list, 2, "beta".into());
        })
        .unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack().test_id("files").child(each(list, move |_, key, name| {
                let key = *key;
                vstack().height(40).test_id(format!("row-{key}")).child(
                    input()
                        .test_id(format!("rename-{key}"))
                        .value(bind(move |r| r.try_get(name).unwrap_or_default()))
                        .on_input(move |w, value| w.update_row(list, &key, |name| *name = value.into())),
                )
            }))
        })
        .unwrap();

    let rename = target(&driver, id, "rename-1");
    handled(&mut driver, id, rename, AgentAction::Focus);
    let initial = active_editor(&mut driver, id);
    let composition = EditorEvent::Edit {
        session: initial.session,
        expected_rev: initial.document_rev,
        edit: octara::TextEdit::Mark {
            text: "日ほ".into(),
            selection: Some(std::ops::Range { start: 6, end: 3 }),
            replacement: Some(0..5),
            clauses: Default::default(),
        },
    };
    let receipt = act(&mut driver, id, rename, AgentAction::Editor { event: composition.into() });
    assert_eq!(receipt.handled, Some(true), "{receipt:?}");
    let composed = active_editor(&mut driver, id);
    assert_eq!(composed.marked, Some(0..6));
    driver.app_mut().update(|w| w.move_row(list, &1, 1)).unwrap();
    assert_eq!(target(&driver, id, "rename-1"), rename);
    assert_eq!(active_editor(&mut driver, id), composed);

    let commit = EditorEvent::Edit {
        session: composed.session,
        expected_rev: composed.document_rev,
        edit: octara::TextEdit::Insert { text: "日本語".into(), replacement: None },
    };
    let receipt = act(&mut driver, id, rename, AgentAction::Editor { event: commit.clone().into() });
    assert_eq!(receipt.handled, Some(true), "{receipt:?}");
    let renamed = active_editor(&mut driver, id);
    assert_eq!(renamed.value.as_deref(), Some("日本語"));
    assert!(renamed.marked.is_none());

    let old_revision = act(&mut driver, id, rename, AgentAction::Editor { event: commit.into() });
    assert!(!old_revision.ok);
    assert_eq!(old_revision.code.as_deref(), Some("STALE_TARGET"));
    assert_eq!(old_revision.delivery, Delivery::Refused);

    driver.app_mut().update(|w| w.remove_row(list, &1)).unwrap();
    driver.app_mut().update(|w| w.push_row(list, 1, "new file".into())).unwrap();
    let replacement = target(&driver, id, "rename-1");
    assert_ne!(replacement, rename);
    let stale = act(&mut driver, id, rename, AgentAction::Focus);
    assert!(!stale.ok);
    assert_eq!(stale.code.as_deref(), Some("STALE_TARGET"));
    assert_eq!(stale.delivery, Delivery::Refused);
}

#[test]
fn touch_scroll_consumption_flows_through_panel_list_and_panel_remainder() {
    let mut driver = driver();
    let (panel, post) = driver.app_mut().build(|cx| (cx.signal(24_f32), cx.signal(0_f32))).unwrap();
    let options = WindowOptions { touch: true, ..options() };
    let id = driver
        .app_mut()
        .open_window(options, move |_| {
            vstack().height(124).child(hstack().style_with(move |r, style| style.height(f64::from(r.get(panel))))).child(
                vstack()
                    .test_id("list")
                    .style_with(move |r, style| style.height(124.0 - f64::from(r.get(panel))))
                    .overflow_y(Overflow::Scroll)
                    .shrink(0.0)
                    .handle(HandlerKind::TouchScrollPre, move |w, event| {
                        let HandlerEvent::Interaction { payload: InteractionPayload::TouchScroll { available }, .. } = *event else {
                            unreachable!()
                        };
                        let previous = w.get(panel);
                        let used = available.y.clamp(0.0, previous);
                        w.set(panel, previous - used);
                        HandlerOutcome { consumed: used != 0.0, scroll: Vec2::new(0.0, used) }
                    })
                    .handle(HandlerKind::TouchScrollPost, move |w, event| {
                        let HandlerEvent::Interaction { payload: InteractionPayload::TouchScroll { available }, .. } = *event else {
                            unreachable!()
                        };
                        w.update(post, |total| *total += available.y);
                        HandlerOutcome { consumed: true, scroll: available }
                    })
                    .child(hstack().test_id("content").height(180).shrink(0.0)),
            )
        })
        .unwrap();
    let down_at = Point::new(30.0, 105.0);
    let pointer = PointerId(8);
    let state = driver.app().runtime().window(id).unwrap();
    let hit = state.hit_test(down_at).unwrap();
    let receiver = hit.action.unwrap_or(hit.hit);
    for action in [
        AgentAction::PointerDown {
            id: pointer,
            pointer: PointerKind::Touch,
            pos: down_at,
            button: Button::Primary,
            modifiers: Modifiers::empty(),
        },
        AgentAction::PointerMove { id: pointer, pos: Point::new(30.0, 5.0), modifiers: Modifiers::empty() },
        AgentAction::PointerUp { id: pointer, pos: Point::new(30.0, 5.0), modifiers: Modifiers::empty() },
    ] {
        let receipt = act(&mut driver, id, receiver, action);
        assert!(receipt.ok, "{receipt:?}");
    }
    let (panel, post) = driver.app_mut().update(|w| (w.get(panel), w.get(post))).unwrap();
    let state = driver.app().runtime().window(id).unwrap();
    let scroll = state.tree().scroll(state.tree().test_ids("list")[0]).unwrap().offset.y;
    assert_eq!(panel, 0.0);
    assert_eq!(scroll, 56.0);
    assert_eq!(post, 20.0);
    assert_eq!(24.0 + scroll + post, 100.0);
}

#[test]
fn modal_traps_focus_and_outside_touch_restores_opener() {
    let mut driver = driver();
    let open = driver.app_mut().build(|cx| cx.signal(false)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack()
                .child(hstack().width(120).height(30).focusable().test_id("opener").on_tap(move |w| w.set(open, true)).overlay(
                    Placement::BELOW,
                    move |r| r.get(open),
                    move |_| {
                        vstack()
                            .test_id("dialog")
                            .width(120)
                            .height(90)
                            .layer(LayerPolicy::modal(), move |w| w.set(open, false))
                            .child(input().height(30).autofocus().test_id("dialog-editor"))
                            .child(hstack().height(30).focusable().test_id("dialog-close"))
                    },
                ))
                .child(hstack().width(120).height(30).focusable().test_id("background"))
        })
        .unwrap();
    let opener = target(&driver, id, "opener");
    let background = target(&driver, id, "background");
    handled(&mut driver, id, opener, AgentAction::Focus);
    handled(&mut driver, id, opener, AgentAction::Semantic { action: SemanticAction::Activate });
    let dialog_editor = target(&driver, id, "dialog-editor");
    let dialog_close = target(&driver, id, "dialog-close");
    let snapshot = observe(&mut driver, id);
    assert_eq!(snapshot.focus, Some(dialog_editor));
    assert!(snapshot.modal.is_some());
    let rejected = act(&mut driver, id, background, AgentAction::Focus);
    assert!(!rejected.ok);
    assert_eq!(rejected.delivery, Delivery::Refused);
    for focus in [dialog_close, dialog_editor] {
        let tab = AgentAction::Key { event: KeyEvent::new(Key::Tab, Modifiers::empty()) };
        assert!(act(&mut driver, id, snapshot.target, tab).ok);
        assert_eq!(observe(&mut driver, id).focus, Some(focus));
    }
    let escape = AgentAction::Key { event: KeyEvent::new(Key::Escape, Modifiers::empty()) };
    assert!(act(&mut driver, id, snapshot.target, escape).ok);
    assert_eq!(observe(&mut driver, id).focus, Some(opener));

    handled(&mut driver, id, opener, AgentAction::Semantic { action: SemanticAction::Activate });
    let pos = Point::new(230.0, 150.0);
    let runtime = driver.app().runtime().window(id).unwrap();
    let hit = runtime.hit_test(pos).unwrap();
    driver
        .dispatch(
            id,
            Input::Interaction(InteractionEvent::PointerDown {
                id: PointerId(19),
                kind: PointerKind::Touch,
                target: hit,
                pos,
                button: Button::Primary,
                mods: Modifiers::empty(),
            }),
        )
        .unwrap();
    let snapshot = observe(&mut driver, id);
    assert_eq!(snapshot.focus, Some(opener));
    assert!(snapshot.modal.is_none());
}

#[test]
fn per_corner_styles_compose_and_descendant_z_indices_stay_local() {
    let mut driver = driver();
    let window = driver
        .app_mut()
        .open_window(options(), |_| {
            let bounded = || hstack().absolute().top(0).left(0).width(spacing_steps(20.0)).height(spacing_steps(16.0));
            hstack().child((
                bounded().z_index(-5).child(bounded().z_index(i32::MAX).background(rgb(0x3b82f6)).test_id("nested")),
                bounded()
                    .corner_radius(6)
                    .corner_radius_bottom(8)
                    .corner_radius_top_left(12)
                    .corner_radius_right(RadiusToken::None)
                    .z_index(10)
                    .background(rgb(0xef4444))
                    .test_id("top"),
            ))
        })
        .unwrap();
    let top = target(&driver, window, "top");
    let runtime = driver.app().runtime().window(window).unwrap();
    let tree = runtime.tree();
    assert_eq!(tree.visual(top.node().unwrap()).radius, [12.0, 0.0, 0.0, 8.0]);
    assert_eq!(runtime.hit_test(Point::new(20.0, 20.0)).map(|target| target.hit), Some(top));
}
