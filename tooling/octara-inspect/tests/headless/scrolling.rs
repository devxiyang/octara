use super::{HeadlessDriver, Input, InteractionEvent, PointerId, PointerKind, driver, options, target};
use octara::NodeId;
use octara::prelude::*;
use octara_core::model::{
    input::{HostReply, WheelPhase, WheelStage},
    motion::{Curve, Spring},
};
use octara_render::abi::{SCROLLBAR_ENGAGED, SCROLLBAR_VERTICAL, ScrollbarDesc};
use std::time::Duration;

fn node(driver: &HeadlessDriver, id: WindowId, name: &str) -> NodeId {
    target(driver, id, name).node().unwrap()
}

fn offset(driver: &HeadlessDriver, id: WindowId, port: NodeId) -> Vec2 {
    driver.app().runtime().window(id).unwrap().tree().scroll(port).unwrap().offset
}

fn top_row(driver: &HeadlessDriver, id: WindowId) -> NodeId {
    driver.app().runtime().window(id).unwrap().hit_test(Point::new(10.0, 1.0)).unwrap().hit.node().unwrap()
}

fn instant_wheel() -> ScrollPolicy {
    ScrollPolicy { axes: ScrollAxes::Y, smooth_wheel: false, ..Default::default() }
}

#[test]
fn fluent_anchors_compose_with_the_authored_scroll_policy() {
    let mut driver = driver();
    let policy = ScrollPolicy {
        axes: ScrollAxes::X,
        overscroll: OverscrollBehavior::Bounce,
        chaining: ScrollChaining::Stop,
        snap: Some(ScrollSnap::Page),
        smooth_wheel: false,
        anchor: ScrollAnchorPolicy::MaintainFirstVisible,
    };
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col().child((
                el().test_id("follow").scroll_policy(policy).follow_tail(),
                el().test_id("full").follow_tail().scroll_policy(policy),
                el().test_id("disabled").scroll_policy(policy).maintain_scroll_anchor(false),
                el().test_id("overflow").follow_tail().scroll_y(),
                el().test_id("plain").follow_tail(),
            ))
        })
        .unwrap();
    let tree = driver.app().runtime().window(id).unwrap().tree();
    let slot = |name| tree.scroll(node(&driver, id, name));
    let follow = slot("follow").unwrap();
    assert_eq!(follow.policy, ScrollPolicy { anchor: ScrollAnchorPolicy::FollowTail { threshold_px: 1.0 }, ..policy });
    assert!(follow.follow_tail_active);
    assert_eq!(slot("full").unwrap().policy, policy);
    assert_eq!(slot("disabled").unwrap().policy, ScrollPolicy { anchor: ScrollAnchorPolicy::None, ..policy });
    assert_eq!(slot("overflow").unwrap().policy.axes, ScrollAxes::Y);
    assert!(slot("plain").is_none());
}

#[test]
fn horizontal_touch_reports_two_dimensional_overscroll_and_rebound() {
    let mut driver = driver();
    let (event, state) = driver.app_mut().build(|b| (b.signal(None::<OverscrollEvent>), b.signal(ScrollState::default()))).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions { touch: true, ..options() }, move |_| {
            row()
                .w(120)
                .h(100)
                .scroll_policy(ScrollPolicy { axes: ScrollAxes::X, overscroll: OverscrollBehavior::Bounce, ..Default::default() })
                .observe_scroll_state(state)
                .on_overscroll(move |w, value| w.set(event, Some(value)))
                .child(el().w(240).h(100).shrink(0.0))
        })
        .unwrap();
    let start = Point::new(30.0, 30.0);
    let end = Point::new(75.0, 30.0);
    let contact = PointerId(42);
    let mods = Modifiers::empty();
    let hit = driver.app().runtime().window(id).unwrap().hit_test(start).unwrap();
    pointer(
        &mut driver,
        id,
        InteractionEvent::PointerDown { id: contact, pos: start, target: hit, kind: PointerKind::Touch, button: Button::Primary, mods },
    );
    pointer(&mut driver, id, InteractionEvent::PointerMove { id: contact, pos: end, mods });
    let read = |w: &mut WriteCx<'_>| (w.get(event).unwrap(), w.get(state));
    let (started, stretched) = driver.app_mut().update(read).unwrap();
    assert_eq!(started.phase, GesturePhase::Started);
    assert_eq!(started.displacement, stretched.overscroll);
    assert!(stretched.overscroll.x < 0.0);
    assert_eq!(stretched.overscroll.y, 0.0);
    assert_eq!(stretched.offset, Vec2::default());
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: end, mods });
    let (ended, rebounding) = driver.app_mut().update(read).unwrap();
    assert_eq!(ended, OverscrollEvent { phase: GesturePhase::Ended, ..started });
    assert_eq!(rebounding.activity, ScrollActivity::Rebounding);
    driver.advance_to(Duration::from_secs(1)).unwrap();
    assert_eq!(driver.app_mut().update(read).unwrap().1, ScrollState::default());
}

#[test]
fn frame_wheel_batch_retests_each_sample_as_a_nested_scrollport_moves() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            col()
                .test_id("outer")
                .w(120)
                .h(100)
                .scroll_policy(instant_wheel())
                .child(el().h(80).shrink(0.0))
                .child(col().test_id("inner").h(60).shrink(0.0).scroll_policy(instant_wheel()).child(el().h(180).shrink(0.0)))
                .child(el().h(140).shrink(0.0))
        })
        .unwrap();
    let outer = node(&driver, id, "outer");
    let inner = node(&driver, id, "inner");
    let runtime = driver.app().runtime().window(id).unwrap();
    assert!(!runtime.can_coalesce_wheel(Point::new(30.0, 70.0)));
    assert!(!runtime.can_coalesce_wheel(Point::new(30.0, 90.0)));
    let wheel = InteractionEvent::Wheel {
        pos: Point::new(30.0, 70.0),
        delta: Vec2::new(0.0, 20.0),
        phase: WheelPhase::Discrete,
        mods: Modifiers::empty(),
    };
    let receipt =
        driver.app_mut().runtime_mut().dispatch_frame_inputs(id, [Input::Interaction(wheel), Input::Interaction(wheel)], None).unwrap();
    assert!(receipt.handled);
    assert_eq!(offset(&driver, id, outer).y, 20.0);
    assert_eq!(offset(&driver, id, inner).y, 20.0);
}

#[test]
fn frame_wheel_batch_retests_after_geometry_feedback_outside_the_scrollport() {
    for observe_ancestor in [true, false] {
        let mut driver = driver();
        let (geometry, scroll) = driver.app_mut().build(|b| (b.signal(None::<LayoutBox>), b.signal(Vec2::default()))).unwrap();
        let id = driver
            .app_mut()
            .open_window(options(), move |_| {
                let port = col()
                    .test_id("port")
                    .w(120)
                    .h(60)
                    .shrink(0.0)
                    .scroll_policy(instant_wheel())
                    .observe_scroll(scroll)
                    .child(el().h(150).shrink(0.0));
                // The first sample grows the probe. Its geometry moves the port away from the pointer.
                let probe = el().shrink(0.0).style_with(move |r, style| style.h(if r.get(scroll).y > 0.0 { 60 } else { 20 }));
                let area = col().shrink(0.0).child(port);
                let (area, base_height) = if observe_ancestor {
                    (area.child(probe).observe_geometry(geometry), 80.0)
                } else {
                    (area.child(probe.observe_geometry(geometry)), 20.0)
                };
                col()
                    .child(el().shrink(0.0).style_with(move |r, style| style.h(r.get(geometry).map_or(0.0, |b| b.rect.h - base_height))))
                    .child(area)
            })
            .unwrap();
        let port = node(&driver, id, "port");
        let runtime = driver.app().runtime().window(id).unwrap();
        let pos = Point::new(30.0, 30.0);
        let hit = runtime.hit_test(pos).unwrap().hit.node().unwrap();
        assert!(runtime.tree().is_within(hit, port));
        assert!(!runtime.can_coalesce_wheel(pos), "ancestor observer: {observe_ancestor}");
        let wheel = InteractionEvent::Wheel { pos, delta: Vec2::new(0.0, 20.0), phase: WheelPhase::Discrete, mods: Modifiers::empty() };
        let receipt =
            driver.app_mut().runtime_mut().dispatch_frame_inputs(id, [Input::Interaction(wheel), Input::Interaction(wheel)], None).unwrap();
        assert!(receipt.handled);
        assert_eq!(offset(&driver, id, port).y, 20.0);
    }
}

#[test]
fn keyboard_focus_reveals_nested_scrollports_and_respects_a_request() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            col()
                .test_id("outer")
                .w(120)
                .h(80)
                .scroll_y()
                .child(el().test_id("start").h(130).shrink(0.0).focusable())
                .child(
                    col()
                        .test_id("inner")
                        .h(60)
                        .shrink(0.0)
                        .scroll_y()
                        .child(el().h(120).shrink(0.0))
                        .child(el().test_id("target").h(20).shrink(0.0).focusable()),
                )
                .child(el().h(140).shrink(0.0))
        })
        .unwrap();
    let outer = node(&driver, id, "outer");
    let inner = node(&driver, id, "inner");
    let end = target(&driver, id, "target");
    driver.dispatch(id, Input::Host(HostReply::FocusChanged { target: Some(end), visible: false })).unwrap();
    assert_eq!(offset(&driver, id, outer).y, 0.0);
    assert_eq!(offset(&driver, id, inner).y, 0.0);

    driver
        .app_mut()
        .update_window(id, |w| {
            w.scroll_to(outer, Vec2::new(0.0, 20.0));
            w.focus("target");
        })
        .unwrap();
    assert_eq!(offset(&driver, id, inner).y, 80.0);
    assert_eq!(offset(&driver, id, outer).y, 20.0);

    driver.app_mut().update_window(id, |w| w.focus("start")).unwrap();
    driver.dispatch(id, Input::Interaction(InteractionEvent::Key(KeyEvent::new(Key::Tab, Modifiers::empty())))).unwrap();
    assert_eq!(driver.app().runtime().window(id).unwrap().tree().focus(), end.node());
    assert_eq!(offset(&driver, id, inner).y, 80.0);
    assert_eq!(offset(&driver, id, outer).y, 110.0);
}

#[test]
fn keyboard_focus_reveals_a_new_inline_link_using_current_text_layout() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            col()
                .test_id("port")
                .w(220)
                .h(45)
                .scroll_y()
                .child(text(rich().text("one\ntwo\nthree\nfour\nfive\n").link("end", "#end")).test_id("rich-text").shrink(0.0))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    let rich_text = node(&driver, id, "rich-text");
    let link = driver.app().runtime().window(id).unwrap().tree().children(rich_text)[0];
    pointer(&mut driver, id, InteractionEvent::Key(KeyEvent::new(Key::Tab, Modifiers::empty())));
    assert_eq!(driver.app().runtime().window(id).unwrap().tree().focus(), Some(link));
    assert!(offset(&driver, id, port).y > 35.0);
}

#[test]
fn programmatic_scroll_precedes_follow_tail_when_the_range_changes_in_the_same_cycle() {
    let mut driver = driver();
    let height = driver.app_mut().build(|b| b.signal(180)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col()
                .test_id("port")
                .w(120)
                .h(80)
                .scroll_y()
                .follow_tail()
                .child(el().test_id("old-content").h(180).shrink(0.0))
                .child(el().shrink(0.0).style_with(move |r, style| style.h(r.get(height) - 180)))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    assert_eq!(offset(&driver, id, port).y, 100.0);
    driver
        .app_mut()
        .update_window(id, |w| {
            w.set(height, 280);
            w.scroll_to(port, Vec2::new(0.0, 100.0));
        })
        .unwrap();
    assert_eq!(offset(&driver, id, port).y, 100.0);
    assert!(!driver.app().runtime().window(id).unwrap().tree().scroll(port).unwrap().follow_tail_active);
    driver.app_mut().update_window(id, |w| w.scroll_to_end("port")).unwrap();
    assert_eq!(offset(&driver, id, port).y, 200.0);
}

#[test]
fn a_scroll_to_end_glide_keeps_follow_tail_alive_until_it_arrives() {
    let mut driver = driver();
    let observed = driver.app_mut().build(|b| b.signal(Vec2::default())).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col()
                .test_id("port")
                .w(120)
                .h(80)
                .scroll_policy(ScrollPolicy { anchor: ScrollAnchorPolicy::FollowTail { threshold_px: 1.0 }, ..instant_wheel() })
                .observe_scroll(observed)
                .style(StyleProp::LayoutMotion(Curve::Spring(Spring::GLIDE)))
                .child(el().test_id("long-row").h(320).shrink(0.0).bg(rgb(0x224466)))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    let row = node(&driver, id, "long-row");
    let mods = Modifiers::empty();
    pointer(
        &mut driver,
        id,
        InteractionEvent::Wheel { pos: Point::new(30.0, 20.0), delta: Vec2::new(0.0, -80.0), phase: WheelPhase::Discrete, mods },
    );
    assert_eq!(offset(&driver, id, port).y, 160.0);
    driver.app_mut().update_window(id, |w| w.scroll_to_end("port")).unwrap();
    assert_eq!(offset(&driver, id, port).y, 160.0);
    driver.advance_to(Duration::from_millis(70)).unwrap();
    let current = offset(&driver, id, port).y;
    assert!((160.0..240.0).contains(&current));
    driver
        .native_engine(id)
        .unwrap()
        .with_gpu_scene(|projection, _| {
            let scene = &projection.scene;
            let port_spatial = &scene.spatial_nodes[port.index() as usize];
            assert!((port_spatial.local_scroll[1] - current).abs() < 0.001 || port_spatial.track_offset_id != u32::MAX);
            assert!(projection.primitives().any(|(source, header, _)| {
                source == Some(row)
                    && std::iter::successors(scene.spatial_nodes.get(header.spatial_id as usize), |node| {
                        scene.spatial_nodes.get(node.parent as usize)
                    })
                    .any(|node| std::ptr::eq(node, port_spatial))
            }));
        })
        .unwrap();
    driver.advance_to(Duration::from_secs(1)).unwrap();
    assert_eq!(offset(&driver, id, port).y, 240.0);
    assert!(driver.app().runtime().window(id).unwrap().tree().scroll(port).unwrap().follow_tail_active);
}

#[test]
fn virtual_anchor_preserves_identity_and_uses_measured_row_changes_once() {
    let mut driver = driver();
    let rows = driver.app_mut().build(|b| b.list::<usize, u16>()).unwrap();
    driver
        .app_mut()
        .update(|w| {
            for i in 0..80 {
                w.push_row(rows, i, 20);
            }
        })
        .unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col().test_id("virtual-port").w(120).h(70).scroll_y().maintain_scroll_anchor(true).child(virtual_each(
                rows,
                VirtualOptions { estimated_row_height: 20.0, ..Default::default() },
                |_, &key, row| {
                    el().test_id(format!("row-{key}")).style_with(move |r, style| style.h(i32::from(r.try_get(row).unwrap_or(20))))
                },
            ))
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    driver.app_mut().update_window(id, |w| w.scroll_to(port, Vec2::new(0.0, 405.0))).unwrap();
    let anchor = node(&driver, id, "row-20");
    assert_eq!(top_row(&driver, id), anchor);
    let anchor_layout = driver.app().runtime().window(id).unwrap().geometry(anchor);
    let assert_anchor = |driver: &HeadlessDriver, expected| {
        assert_eq!(node(driver, id, "row-20"), anchor);
        assert_eq!(top_row(driver, id), anchor);
        assert_eq!(offset(driver, id, port).y, expected);
        let window = driver.app().runtime().window(id).unwrap();
        assert_eq!(window.geometry(anchor), anchor_layout);
        assert_eq!(window.tree().slot_origin(anchor).unwrap().0.y - expected, -5.0);
    };
    driver.app_mut().update(|w| w.insert_row(rows, 0, 90, 20)).unwrap();
    assert_anchor(&driver, 425.0);
    driver.app_mut().update(|w| w.update_row(rows, &19, |height| *height = 35)).unwrap();
    assert_anchor(&driver, 440.0);
    driver
        .app_mut()
        .update(|w| {
            w.remove_row(rows, &0);
            w.move_row(rows, &70, 0);
            w.move_row(rows, &20, 30);
        })
        .unwrap();
    assert_anchor(&driver, 620.0);
}

#[test]
fn virtual_width_oracle_opens_at_end_and_keeps_the_host_sampled_row_on_resize() {
    use std::{cell::RefCell, rc::Rc};

    let mut driver = driver();
    let (rows, cache) = driver.app_mut().build(|b| (b.list_from((0..100).map(|key| (key, 4.0f32))), ExtentCache::new(b))).unwrap();
    let viewport = |width| WindowViewport { size: Size::new(width, 180.0), ..options().viewport };
    let mounts = Rc::new(RefCell::new(Vec::new()));
    let id = driver
        .app_mut()
        .open_window(WindowOptions { viewport: viewport(120.0), ..options() }, {
            let mounts = mounts.clone();
            move |_| {
                col().w(rel(1.0)).h(75).scroll_y().follow_tail().test_id("virtual-port").child(virtual_each(
                    rows,
                    VirtualOptions { prefetch_viewports: 0.0, ..Default::default() }
                        .extent_cache(cache)
                        .measure_height(|_, ratio, width| width / ratio),
                    move |_, &key, row| {
                        mounts.borrow_mut().push(key);
                        el().w(rel(1.0))
                            .style_with(move |r, style| style.aspect_ratio(r.try_get(row).unwrap_or(4.0)))
                            .test_id(format!("row-{key}"))
                    },
                ))
            }
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    assert_eq!(&*mounts.borrow(), &[97, 98, 99]);
    assert_eq!(offset(&driver, id, port).y, 2_925.0);
    let resize = |driver: &mut HeadlessDriver, width, active| {
        driver.dispatch(id, Input::Host(HostReply::LiveResize { viewport: viewport(width), active })).unwrap();
    };
    resize(&mut driver, 160.0, true);
    assert_eq!(offset(&driver, id, port).y, 3_925.0);
    assert_eq!(&*mounts.borrow(), &[97, 98, 99]);
    driver.app_mut().update(|w| w.update_row(rows, &99, |ratio| *ratio = 2.0)).unwrap();
    assert_eq!(offset(&driver, id, port).y, 3_965.0);
    resize(&mut driver, 160.0, false);

    driver.app_mut().update_window(id, |w| w.scroll_to(port, Vec2::new(0.0, 807.75))).unwrap();
    let target = driver.app().runtime().window(id).unwrap().tree().guard(port);
    driver.dispatch(id, Input::Host(HostReply::ScrollChanged { target, offset: Vec2::new(0.0, 808.0), at_end: false })).unwrap();
    let anchored_row = node(&driver, id, "row-20");
    assert_eq!(top_row(&driver, id), anchored_row);
    let mut within_row = 8.0;
    for (width, active) in [(124.25, true), (152.0, true), (148.0, true), (148.0, false)] {
        resize(&mut driver, width, active);
        let window = driver.app().runtime().window(id).unwrap();
        let row_start = 20.0 * (width / 4.0);
        let expected = row_start + within_row;
        assert_eq!(offset(&driver, id, port).y, expected);
        assert_eq!(window.tree().slot_origin(anchored_row).unwrap().0.y - expected, -within_row);
        assert_eq!(top_row(&driver, id), anchored_row);
        let rounded = expected.round();
        driver.dispatch(id, Input::Host(HostReply::ScrollChanged { target, offset: Vec2::new(0.0, rounded), at_end: false })).unwrap();
        within_row = rounded - row_start;
    }
    driver.app_mut().update_window(id, |w| w.reveal_row("virtual-port", 61)).unwrap();
    assert_eq!(offset(&driver, id, port).y, 61.0 * 37.0);
    assert_eq!(top_row(&driver, id), node(&driver, id, "row-61"));
}

#[test]
fn virtual_prefetch_mounts_visible_rows_first_and_resumes_on_frame_ticks() {
    use std::{cell::RefCell, rc::Rc};

    let mut driver = driver();
    let rows = driver.app_mut().build(|b| b.list_from((0..100).map(|key| (key, ())))).unwrap();
    let mounts = Rc::new(RefCell::new(Vec::new()));
    let id = driver
        .app_mut()
        .open_window(options(), {
            let mounts = mounts.clone();
            move |_| {
                col().w(120).h(50).scroll_y().test_id("virtual-port").child(virtual_each(
                    rows,
                    VirtualOptions {
                        estimated_row_height: 20.0,
                        prefetch_viewports: 2.0,
                        mount_budget: Some(MountBudget::Items(1)),
                        ..Default::default()
                    },
                    move |_, &key, _| {
                        mounts.borrow_mut().push(key);
                        el().h(20).test_id(format!("row-{key}"))
                    },
                ))
            }
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    assert_eq!(&*mounts.borrow(), &[0, 1, 2, 3]);
    let interval = driver.app().runtime().frame_interval();
    for frame in 1..=3 {
        driver.advance_to(interval * frame).unwrap();
        assert_eq!(mounts.borrow().len(), 4 + frame as usize);
    }
    let window = driver.app().runtime().window(id).unwrap();
    assert_eq!(window.tree().children(port).len(), 7);
    assert_eq!(window.tree().virtual_extent(port).unwrap().content_size.height, 2_000.0);
    assert_eq!(window.tree().slot_origin(node(&driver, id, "row-6")).unwrap().0.y, 120.0);
}

#[test]
fn virtual_parked_rows_resume_by_identity_and_cache_restores_the_latest_scroll() {
    use octara_core::model::telemetry::VirtualSlotResidency;
    use std::{cell::Cell, rc::Rc};

    let mut driver = driver();
    driver.app_mut().runtime_mut().enable_frame_telemetry();
    let (rows, mounted, cache) = driver
        .app_mut()
        .build(|b| (b.list_from((0..100).map(|key| (key, if key == 20 { 35 } else { 20 }))), b.signal(true), ExtentCache::new(b)))
        .unwrap();
    let estimates = Rc::new(Cell::new(0));
    let id = driver
        .app_mut()
        .open_window(options(), {
            let estimates = estimates.clone();
            move |_| {
                col().w(120).h(75).scroll_y().test_id("virtual-port").child(show(
                    move |r| r.get(mounted),
                    move |_| {
                        let estimates = estimates.clone();
                        virtual_each(
                            rows,
                            VirtualOptions {
                                estimated_row_height: 20.0,
                                park_capacity: 8,
                                mount_budget: Some(MountBudget::Items(20)),
                                ..Default::default()
                            }
                            .extent_cache(cache)
                            .measure_height(move |_, _, _| {
                                estimates.set(estimates.get() + 1);
                                20.0
                            }),
                            |_, &key, row| {
                                el().style_with(move |r, style| style.h(r.try_get(row).unwrap_or(20))).test_id(format!("row-{key}"))
                            },
                        )
                    },
                ))
            }
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    let first = node(&driver, id, "row-0");
    let jump = |driver: &mut HeadlessDriver, y| driver.app_mut().update_window(id, |w| w.scroll_to(port, Vec2::new(0.0, y))).unwrap();
    jump(&mut driver, 405.0);
    {
        let state = driver.app().runtime().window(id).unwrap();
        let tree = state.tree();
        assert!(tree.is_parked(first));
        assert!(tree.test_ids("row-0").is_empty());
        let snapshot = state.frame_telemetry().unwrap().snapshot();
        let counts = snapshot.frames.last().unwrap().work.virtual_slots.unwrap();
        assert_eq!(counts, VirtualSlotResidency { active: tree.children(port).len(), parked: tree.parked_children(port).len() });
        assert!(counts.active > 0 && counts.parked > 0);
    }
    driver.app_mut().update(|w| w.update_row(rows, &0, |height| *height = 23)).unwrap();
    jump(&mut driver, 0.0);
    assert_eq!(node(&driver, id, "row-0"), first);
    assert_eq!(driver.app().runtime().window(id).unwrap().geometry(first).unwrap().rect.h, 23.0);
    jump(&mut driver, 405.0);
    jump(&mut driver, 408.0);
    let expected = offset(&driver, id, port);
    let expected_estimates = estimates.get();
    let geometry = driver.app().runtime().window(id).unwrap().geometry(node(&driver, id, "row-20")).unwrap();
    assert_eq!(geometry.rect.h, 35.0);

    driver.app_mut().update(|w| w.set(mounted, false)).unwrap();
    {
        let tree = driver.app().runtime().window(id).unwrap().tree();
        assert!(tree.virtual_extent(port).is_none());
        assert!(tree.parked_children(port).is_empty());
        assert!(tree.node(first).is_none());
    }
    driver.app_mut().update(|w| w.set(mounted, true)).unwrap();
    let state = driver.app().runtime().window(id).unwrap();
    assert_eq!(offset(&driver, id, port), expected);
    assert_eq!(state.geometry(node(&driver, id, "row-20")), Some(geometry));
    assert!(estimates.get() - expected_estimates < 90, "measured rows must skip the estimator on route return");

    driver.app_mut().update(|w| w.set(mounted, false)).unwrap();
    driver.app_mut().dispatch_system(None, octara::SystemEvent::MemoryPressure(octara::MemoryPressure::Warning)).unwrap();
    let after_warning = estimates.get();
    driver.app_mut().update(|w| w.set(mounted, true)).unwrap();
    assert_eq!(estimates.get() - after_warning, 100);
    assert_eq!(top_row(&driver, id), node(&driver, id, "row-20"));
}

#[test]
fn virtual_cache_restores_a_browsing_position_on_a_new_follow_tail_port() {
    let mut driver = driver();
    let (rows, mounted, cache) =
        driver.app_mut().build(|b| (b.list_from((0..100).map(|key| (key, ()))), b.signal(true), ExtentCache::new(b))).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col().child(show(
                move |r| r.get(mounted),
                move |_| {
                    col().w(120).h(75).scroll_y().follow_tail().test_id("virtual-port").child(virtual_each(
                        rows,
                        VirtualOptions { estimated_row_height: 20.0, ..Default::default() }.extent_cache(cache),
                        |_, &key, _| el().h(20).test_id(format!("row-{key}")),
                    ))
                },
            ))
        })
        .unwrap();
    let original = node(&driver, id, "virtual-port");
    assert_eq!(offset(&driver, id, original).y, 1_925.0);
    driver.app_mut().update_window(id, |w| w.scroll_to(original, Vec2::new(0.0, 408.0))).unwrap();
    assert_eq!(offset(&driver, id, original).y, 408.0);
    driver.app_mut().update(|w| w.set(mounted, false)).unwrap();
    driver.app_mut().update(|w| w.set(mounted, true)).unwrap();
    let reopened = node(&driver, id, "virtual-port");
    assert_ne!(reopened, original);
    assert_eq!(offset(&driver, id, reopened).y, 408.0);
    driver.app_mut().update(|w| w.push_row(rows, 100, ())).unwrap();
    assert_eq!(offset(&driver, id, reopened).y, 408.0);
    assert_eq!(top_row(&driver, id), node(&driver, id, "row-20"));

    driver.app_mut().update_window(id, |w| w.scroll_to_end("virtual-port")).unwrap();
    assert_eq!(offset(&driver, id, reopened).y, 1_945.0);
    driver.app_mut().update(|w| w.set(mounted, false)).unwrap();
    driver.app_mut().update(|w| w.push_row(rows, 101, ())).unwrap();
    driver.app_mut().update(|w| w.set(mounted, true)).unwrap();
    let reopened = node(&driver, id, "virtual-port");
    assert_eq!(offset(&driver, id, reopened).y, 1_965.0);
    assert!(driver.app().runtime().window(id).unwrap().tree().scroll(reopened).unwrap().follow_tail_active);
}

#[test]
fn virtual_auto_height_scrollport_bootstraps_from_its_sparse_extent() {
    let mut driver = driver();
    let rows = driver.app_mut().build(|b| b.list_from((0..100).map(|key| (key, ())))).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col().child(col().w(120).max_h(75).scroll_y().test_id("virtual-port").child(virtual_each(
                rows,
                VirtualOptions { estimated_row_height: 20.0, ..Default::default() },
                |_, &key, _| el().h(20).test_id(format!("row-{key}")),
            )))
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    let state = driver.app().runtime().window(id).unwrap();
    assert_eq!(state.geometry(port).unwrap().rect.h, 75.0);
    assert_eq!(top_row(&driver, id), node(&driver, id, "row-0"));
}

#[test]
fn virtual_fast_thumb_placeholders_hydrate_on_a_frame_after_the_gesture() {
    let mut driver = driver();
    let rows = driver.app_mut().build(|b| b.list_from((0..100).map(|key| (key, ())))).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col().w(120).h(75).scroll_y().scrollbar(ScrollbarVisibility::Always).test_id("virtual-port").child(virtual_each(
                rows,
                VirtualOptions { estimated_row_height: 20.0, prefetch_viewports: 0.0, fast_fling_threshold: 100.0, ..Default::default() }
                    .placeholder(|_, &key, _| el().test_id(format!("placeholder-{key}"))),
                |_, &key, _| el().h(20).test_id(format!("row-{key}")),
            ))
        })
        .unwrap();
    let port = node(&driver, id, "virtual-port");
    let grab = thumb_center(&driver, id, port);
    let contact = PointerId(1);
    let mods = Modifiers::empty();
    down(&mut driver, id, contact, grab);
    driver.advance_to(Duration::from_millis(20)).unwrap();
    let move_to = Point::new(grab.x, grab.y + 25.0);
    pointer(&mut driver, id, InteractionEvent::PointerMove { id: contact, pos: move_to, mods });
    let expected = offset(&driver, id, port);
    assert!(expected.y > 300.0);
    let key = (expected.y / 20.0) as usize;
    let placeholder = node(&driver, id, &format!("placeholder-{key}"));
    assert_eq!(driver.app().runtime().window(id).unwrap().geometry(placeholder).unwrap().rect.h, 20.0);
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: move_to, mods });
    driver.advance_to(Duration::from_millis(70)).unwrap();
    assert_eq!(top_row(&driver, id), node(&driver, id, &format!("row-{key}")));
    let tree = driver.app().runtime().window(id).unwrap().tree();
    assert!(tree.node(placeholder).is_none());
    assert_eq!(offset(&driver, id, port), expected);
}

fn scrollbar(driver: &HeadlessDriver, id: WindowId, port: NodeId) -> Option<ScrollbarDesc> {
    driver.native_engine(id)?.with_gpu_scene(|projection, _| {
        projection
            .scene
            .scrollbars
            .iter()
            .find(|bar| {
                bar.scroll_spatial_id == port.index()
                    && bar.axis & !SCROLLBAR_ENGAGED == SCROLLBAR_VERTICAL
                    && bar.target_page_prim_ref != u32::MAX
            })
            .copied()
    })?
}

fn thumb_center(driver: &HeadlessDriver, id: WindowId, port: NodeId) -> Point {
    let bar = scrollbar(driver, id, port).expect("structured vertical scrollbar");
    let bounds = driver.app().runtime().window(id).unwrap().geometry(port).unwrap().rect;
    let [top, right, bottom, _] = bar.track_insets;
    let track = bounds.h - top - bottom;
    let thumb = (track * bar.viewport_extent / bar.content_extent).clamp(bar.min_thumb_px, track);
    let progress = offset(driver, id, port).y / (bar.content_extent - bar.viewport_extent);
    Point::new(bounds.right() - right - 2.5, bounds.y + top + (track - thumb) * progress + thumb * 0.5)
}

fn pointer(driver: &mut HeadlessDriver, id: WindowId, event: InteractionEvent) {
    driver.dispatch(id, Input::Interaction(event)).unwrap();
}

fn wheel(driver: &mut HeadlessDriver, id: WindowId, pos: Point, y: f32, phase: WheelPhase) {
    pointer(driver, id, InteractionEvent::Wheel { pos, delta: Vec2::new(0.0, y), phase, mods: Modifiers::empty() });
}

#[test]
fn trackpad_momentum_stays_with_the_original_port_until_the_next_gesture() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            col()
                .test_id("outer")
                .w(120)
                .h(100)
                .scroll_y()
                .child(el().h(80).shrink(0.0))
                .child(col().test_id("inner").h(60).shrink(0.0).scroll_y().child(el().h(220).shrink(0.0)))
                .child(el().h(300).shrink(0.0))
        })
        .unwrap();
    let outer = node(&driver, id, "outer");
    let inner = node(&driver, id, "inner");
    let prefix = Point::new(30.0, 20.0);
    let nested = Point::new(30.0, 80.0);
    wheel(&mut driver, id, prefix, 0.0, WheelPhase::Direct(WheelStage::Start));
    wheel(&mut driver, id, prefix, 20.0, WheelPhase::Direct(WheelStage::Move));
    wheel(&mut driver, id, prefix, 0.0, WheelPhase::Direct(WheelStage::End));
    let state = driver.app().runtime().window(id).unwrap();
    assert!(state.tree().is_within(state.hit_test(nested).unwrap().hit.node().unwrap(), inner));
    wheel(&mut driver, id, nested, 10.0, WheelPhase::Momentum(WheelStage::Start));
    wheel(&mut driver, id, nested, 10.0, WheelPhase::Momentum(WheelStage::Move));
    wheel(&mut driver, id, nested, 0.0, WheelPhase::Momentum(WheelStage::End));
    assert_eq!(offset(&driver, id, outer).y, 40.0);
    assert_eq!(offset(&driver, id, inner).y, 0.0);

    wheel(&mut driver, id, nested, 0.0, WheelPhase::Direct(WheelStage::Start));
    wheel(&mut driver, id, nested, 12.0, WheelPhase::Direct(WheelStage::Move));
    assert_eq!(offset(&driver, id, outer).y, 40.0);
    assert_eq!(offset(&driver, id, inner).y, 12.0);
}

#[test]
fn touch_fling_interrupt_rehits_the_point_on_the_analytic_trajectory() {
    let mut driver = driver();
    let pressed = driver.app_mut().build(|b| b.signal(None::<usize>)).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions { touch: true, ..options() }, move |_| {
            let mut port = col().test_id("port").w(120).h(100).scroll_y();
            for i in 0..60 {
                port = port.child(
                    el().h(20)
                        .shrink(0.0)
                        .bg(rgb(0x120000 | (i as u32) << 8))
                        .test_id(format!("row-{i}"))
                        .on_press(move |w| w.set(pressed, Some(i))),
                );
            }
            port
        })
        .unwrap();
    let port = node(&driver, id, "port");
    let mods = Modifiers::empty();
    let contact = PointerId(8);
    let start = Point::new(40.0, 88.0);
    let hit = driver.app().runtime().window(id).unwrap().hit_test(start).unwrap();
    pointer(
        &mut driver,
        id,
        InteractionEvent::PointerDown { id: contact, pos: start, target: hit, kind: PointerKind::Touch, button: Button::Primary, mods },
    );
    for (ms, y) in [(20, 68.0), (40, 48.0), (60, 28.0)] {
        driver.advance_to(Duration::from_millis(ms)).unwrap();
        pointer(&mut driver, id, InteractionEvent::PointerMove { id: contact, pos: Point::new(40.0, y), mods });
    }
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: Point::new(40.0, 28.0), mods });
    let initial = offset(&driver, id, port).y;
    let track = driver.app().runtime().window(id).unwrap().tree().scroll(port).unwrap().track.expect("touch release coasts");
    let click_at = Duration::from_millis(130);
    assert!(click_at.as_secs_f64() < track.horizon_time);
    let (position, _) = track.track.sample(click_at.as_secs_f64());
    assert!(position.y > initial + 20.0);
    let row = (position.y / 20.0).ceil() as usize;
    let click = Point::new(40.0, (row * 20 + 10) as f32 - position.y);
    let expected = node(&driver, id, &format!("row-{row}"));
    let stale = driver.app().runtime().window(id).unwrap().hit_test(click).unwrap();
    assert_ne!(stale.hit.node(), Some(expected));
    driver.advance_to(click_at).unwrap();
    let sampled_hit = driver.app().runtime().window(id).unwrap().hit_test(click).unwrap();
    assert_eq!(sampled_hit.hit.node(), Some(expected));
    let tap = PointerId(9);
    pointer(
        &mut driver,
        id,
        InteractionEvent::PointerDown { id: tap, pos: click, target: stale, kind: PointerKind::Touch, button: Button::Primary, mods },
    );
    let state = driver.app().runtime().window(id).unwrap();
    let slot = state.tree().scroll(port).unwrap();
    assert_eq!(slot.offset, position);
    assert_eq!(slot.activity, ScrollActivity::Idle);
    assert!(slot.track.is_none());
    let hit = state.hit_test(click).unwrap();
    assert_eq!(hit.hit.node(), Some(expected));
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: tap, target: Some(hit), pos: click, mods });
    assert_eq!(driver.app_mut().update(|w| w.get(pressed)).unwrap(), Some(row));
}

#[test]
fn scrollbar_drag_keeps_its_progress_when_content_extent_changes() {
    let mut driver = driver();
    let height = driver.app_mut().build(|b| b.signal(400)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col()
                .test_id("port")
                .w(100)
                .h(80)
                .scroll_y()
                .scrollbar(ScrollbarVisibility::Always)
                .child(el().style_with(move |r, style| style.h(r.get(height))).shrink(0.0))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    let grab = thumb_center(&driver, id, port);
    let contact = PointerId(1);
    let mods = Modifiers::empty();
    down(&mut driver, id, contact, grab);
    let pointer_pos = Point::new(grab.x, grab.y + 23.0);
    pointer(&mut driver, id, InteractionEvent::PointerMove { id: contact, pos: pointer_pos, mods });
    let progress = offset(&driver, id, port).y / 320.0;
    assert!((0.1..0.9).contains(&progress));
    driver.app_mut().update(|w| w.set(height, 800)).unwrap();
    assert!((offset(&driver, id, port).y - progress * 720.0).abs() < 0.001);
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: pointer_pos, mods });
    assert!((offset(&driver, id, port).y - progress * 720.0).abs() < 0.001);
}

#[test]
fn scroll_window_subscription_leaves_reactive_observers_idle_until_exit() {
    use std::{cell::Cell, rc::Rc};

    let mut driver = driver();
    let reads = Rc::new(Cell::new(0));
    let (safe, observed, memo) = driver
        .app_mut()
        .build(|b| {
            let safe = b.signal(ScrollWindow { min: Vec2::default(), max: Vec2::new(0.0, 60.0) });
            let observed = b.signal(ScrollState::default());
            let reads = reads.clone();
            let memo = b.memo(move |r| {
                reads.set(reads.get() + 1);
                r.get(observed).offset.y
            });
            (safe, observed, memo)
        })
        .unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col()
                .test_id("port")
                .w(120)
                .h(80)
                .scroll_policy(instant_wheel())
                .observe_scroll_window(safe, observed)
                .child(el().shrink(0.0).style_with(move |r, s| s.h(400.0 + f64::from(r.get(memo)))))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    let pos = Point::new(30.0, 20.0);
    let baseline = reads.get();
    for _ in 0..3 {
        wheel(&mut driver, id, pos, 20.0, WheelPhase::Discrete);
    }
    assert_eq!(offset(&driver, id, port).y, 60.0);
    assert_eq!(reads.get(), baseline);
    wheel(&mut driver, id, pos, 15.0, WheelPhase::Discrete);
    assert_eq!(reads.get(), baseline + 1);
    assert_eq!(driver.app_mut().update(|w| w.get(observed)).unwrap().offset.y, 75.0);
}

fn down(driver: &mut HeadlessDriver, window: WindowId, id: PointerId, pos: Point) {
    let target = driver.app().runtime().window(window).unwrap().hit_test(pos).unwrap();
    pointer(
        driver,
        window,
        InteractionEvent::PointerDown { id, pos, target, kind: PointerKind::Mouse, button: Button::Primary, mods: Modifiers::empty() },
    );
}

#[test]
fn scrollbar_pages_drags_detaches_and_cancels_when_hidden() {
    let mut driver = driver();
    let visible = driver.app_mut().build(|b| b.signal(true)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            col()
                .test_id("port")
                .w(100)
                .h(80)
                .scroll_y()
                .follow_tail()
                .style_with(move |r, style| {
                    style.style(StyleProp::Scrollbar(if r.get(visible) {
                        ScrollbarVisibility::Always
                    } else {
                        ScrollbarVisibility::Hidden
                    }))
                })
                .child(el().h(400).shrink(0.0))
        })
        .unwrap();
    let port = node(&driver, id, "port");
    assert_eq!(offset(&driver, id, port).y, 320.0);
    let contact = PointerId(1);
    let mods = Modifiers::empty();
    let track = Point::new(95.0, 5.0);
    down(&mut driver, id, contact, track);
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: track, mods });
    assert_eq!(offset(&driver, id, port).y, 240.0);
    assert!(!driver.app().runtime().window(id).unwrap().tree().scroll(port).unwrap().follow_tail_active);
    let grab = thumb_center(&driver, id, port);
    down(&mut driver, id, contact, grab);
    let at = Point::new(170.0, grab.y - 16.0);
    pointer(&mut driver, id, InteractionEvent::PointerMove { id: contact, pos: at, mods });
    let dragged = offset(&driver, id, port).y;
    assert!(dragged < 160.0, "{dragged}");
    driver.app_mut().update(|w| w.set(visible, false)).unwrap();
    assert!(scrollbar(&driver, id, port).is_none());
    pointer(&mut driver, id, InteractionEvent::PointerUp { id: contact, target: None, pos: Point::new(170.0, 0.0), mods });
    assert_eq!(offset(&driver, id, port).y, dragged);
}

#[test]
fn auto_scrollbar_supplies_hover_and_wheel_activity_to_the_gpu() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| col().test_id("port").w(100).h(80).scroll_policy(instant_wheel()).child(el().h(400).shrink(0.0)))
        .unwrap();
    let port = node(&driver, id, "port");
    let initial = scrollbar(&driver, id, port).expect("auto scrollbar has reserved GPU geometry");
    let edge = Point::new(95.0, 30.0);
    let mods = Modifiers::empty();
    pointer(&mut driver, id, InteractionEvent::PointerMove { id: PointerId(1), pos: edge, mods });
    let hovered = scrollbar(&driver, id, port).unwrap();
    assert_ne!(hovered.last_active_time_s, initial.last_active_time_s);
    assert_ne!(hovered.axis & SCROLLBAR_ENGAGED, 0);
    driver.advance_to(Duration::from_secs(2)).unwrap();
    assert_eq!(scrollbar(&driver, id, port).unwrap(), hovered);
    pointer(&mut driver, id, InteractionEvent::PointerLeave);
    pointer(
        &mut driver,
        id,
        InteractionEvent::Wheel { pos: Point::new(50.0, 25.0), delta: Vec2::new(0.0, 40.0), phase: WheelPhase::Discrete, mods },
    );
    let scrolling = scrollbar(&driver, id, port).unwrap();
    assert_eq!(scrolling.last_active_time_s, 2.0);
    assert_eq!(scrolling.axis & SCROLLBAR_ENGAGED, 0);
    assert_eq!(scrolling.target_page_prim_ref, initial.target_page_prim_ref);
    driver.advance_to(Duration::from_secs(3)).unwrap();
    assert_eq!(scrollbar(&driver, id, port).unwrap(), scrolling, "only the GPU clock fades the thumb");
}
