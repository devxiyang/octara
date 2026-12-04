//! Visual exits and browser transitions.

use super::{VIEWPORT, element, settle, style};
use js_sys::{Array, Function, Promise, Reflect};
use octara::runtime::engine::HostEngine;
use octara::tree::transaction::OverlaySpec;
use octara::tree::{NodeChange, NodeContent, NodeSpec, Retirement, RuntimeOp, Tree, TreeDelta, TreeId};
use octara_core::model::geometry::Point;
use octara_core::model::input::HostReply;
use octara_core::model::motion::{Animation, Transition, TransitionOffset, TransitionPhase};
use octara_core::model::style::{Display, FlexDirection, Length, Position, StyleProp};
use octara_core::model::theme::Theme;
use octara_host_web::DomEngine;
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub async fn run_dom_exits(reduced: bool) -> Result<(), JsValue> {
    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;margin:20px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    engine.set_reduced_motion(reduced);
    let mut tree = Tree::new(TreeId::new([4, 8], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let pixels = |n| Length::Px(n);
    let root = tree.node_ref(tree.root());
    tx.change(root, style([StyleProp::Direction(FlexDirection::Column)]));
    let cases = [
        ("fade", Animation::EaseInOut(0.3), Display::Flex, 1.0),
        ("zero", Animation::EaseInOut(0.0), Display::Flex, 1.0),
        ("hidden", Animation::EaseInOut(0.3), Display::None, 1.0),
        ("transparent", Animation::EaseInOut(0.3), Display::Flex, 0.0),
        ("clipped", Animation::EaseInOut(0.3), Display::Flex, 1.0),
    ];
    let mut nodes = Vec::new();
    for (index, (name, curve, display, opacity)) in cases.into_iter().enumerate() {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, NodeChange::TestId(Some(name.into())));
        let mut properties = vec![
            StyleProp::Width(pixels(100.0)),
            StyleProp::Height(pixels(30.0)),
            StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                Transition::fade().insert,
                TransitionPhase::new(curve, 1.0, TransitionOffset::None),
            ))),
            StyleProp::Opacity(opacity),
            StyleProp::Display(display),
        ];
        if name == "clipped" {
            properties.extend([StyleProp::Position(Position::Absolute), StyleProp::Top(pixels(2000.0))]);
        }
        tx.change(node, style(properties));
        tx.place(root, index, node);
        nodes.push(node);
    }
    let survivor = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(survivor, NodeChange::TestId(Some("survivor".into())));
    tx.change(survivor, style([StyleProp::Width(pixels(100.0)), StyleProp::Height(pixels(30.0))]));
    tx.place(root, nodes.len(), survivor);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);

    let els: Vec<_> = cases.into_iter().map(|(name, ..)| element(&surface, name)).collect();
    let fade = &els[0];
    let survivor_el = element(&surface, "survivor");
    let original_style = fade.get_attribute("style");
    let rect = fade.get_bounding_client_rect();
    let retired: Vec<_> = nodes.iter().map(|&node| receipt.node(node).unwrap()).collect();
    let mut tx = tree.transaction();
    for &node in &retired {
        tx.retire(tree.node_ref(node), Retirement::VisibleExit);
    }
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let tickets: Vec<_> = retired.iter().map(|&node| tree.pending_exit(node)).collect();
    assert!(tickets[1].is_none(), "zero-duration exit is destroyed in the transaction");
    let check_instant = |feedback: &octara::runtime::engine::ProjectFeedback, offset| {
        assert_eq!(feedback.replies.len(), tickets[offset..].iter().flatten().count());
        for &ticket in tickets[offset..].iter().flatten() {
            assert!(feedback.replies.contains(&HostReply::ExitFinished(ticket)));
        }
        assert!(els[offset..].iter().all(|element| element.get_client_rects().length() == 0));
    };
    let feedback = engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    check_instant(&feedback, 1);
    assert_eq!(survivor_el.get_bounding_client_rect().y(), rect.y());
    if !reduced {
        assert!(fade.is_connected());
        assert!(fade.get_attribute("inert").is_some());
        assert_eq!(fade.get_attribute("aria-hidden").as_deref(), Some("true"));
        assert_eq!(fade.get_bounding_client_rect().x(), rect.x());
        assert_eq!(fade.get_bounding_client_rect().y(), rect.y());
        let point = Point::new(1.0, 1.0);
        assert_eq!(engine.hit_test(&tree, point).and_then(|target| target.hit.node()), receipt.node(survivor));
    }
    engine.rollback();
    assert_eq!(fade.get_attribute("style"), original_style);
    assert!(fade.get_attribute("inert").is_none());
    assert!(els.iter().all(|element| element.is_connected()));
    let animations = Reflect::get(fade, &"getAnimations".into())?.dyn_into::<Function>()?;
    let feedback = engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    check_instant(&feedback, 1);
    let performance = browser.performance().unwrap();
    let start = performance.now();
    engine.commit(&mut tree, VIEWPORT, Duration::ZERO);
    let native = animations.call0(fade)?.dyn_into::<Array>()?;
    {
        let duration = feedback.next_deadline.unwrap().as_secs_f64();
        let expected = if reduced { 0.14 } else { 0.3 };
        assert!((duration - expected).abs() < 0.001);
        assert_eq!(native.length(), 1);
        let animation = native.get(0);
        let opacity = || browser.get_computed_style(fade).unwrap().unwrap().get_property_value("opacity").unwrap().parse::<f64>().unwrap();
        Reflect::set(&animation, &"currentTime".into(), &JsValue::from_f64(expected * 500.0))?;
        assert!((0.0..1.0).contains(&opacity()));
        Reflect::set(&animation, &"currentTime".into(), &JsValue::from_f64(0.0))?;
        let beyond_prediction = duration + 0.01;
        let early = engine.project(&tree, &TreeDelta::default(), VIEWPORT, beyond_prediction).unwrap();
        assert!(early.replies.is_empty());
        assert!(early.next_deadline.unwrap().as_secs_f64() > beyond_prediction);
        assert!(fade.is_connected());
        engine.commit(&mut tree, VIEWPORT, Duration::from_secs_f64(beyond_prediction));
        JsFuture::from(Reflect::get(&animation, &"finished".into())?.dyn_into::<Promise>()?).await?;
        assert!(performance.now() - start >= expected * 1000.0 - 50.0);
        assert_eq!(opacity(), 0.0);
        let now = ((performance.now() - start) / 1000.0).max(beyond_prediction);
        let done = engine.project(&tree, &TreeDelta::default(), VIEWPORT, now).unwrap();
        assert_eq!(done.replies, [HostReply::ExitFinished(tickets[0].unwrap())]);
        assert!(done.next_deadline.is_none());
    }
    let mut finished = TreeDelta::default();
    for ticket in tickets.into_iter().flatten() {
        finished.merge(tree.apply_runtime(RuntimeOp::FinishExit(ticket)));
        assert!(tree.node(ticket.node).is_none());
    }
    settle(&mut engine, &mut tree, finished);
    assert!(els.iter().all(|element| !element.is_connected()));
    drop(engine);
    surface.remove();
    nested_exit_and_reopen(reduced)?;
    Ok(())
}

fn nested_exit_and_reopen(reduced: bool) -> Result<(), JsValue> {
    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    engine.set_reduced_motion(reduced);
    let mut tree = Tree::new(TreeId::new([4, 7], 2), Theme::default());
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let owner = tx.create(NodeSpec::new(NodeContent::Box));
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let overlay = |owner| NodeChange::Overlay(OverlaySpec { mount: Some((owner, 1)), ..Default::default() });
    let fade = |seconds| {
        style([
            StyleProp::Width(100.into()),
            StyleProp::Height(40.into()),
            StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                Transition::fade().insert,
                TransitionPhase::new(Animation::EaseInOut(seconds), 1.0, TransitionOffset::None),
            ))),
        ])
    };
    tx.change(parent, NodeChange::TestId(Some("barrier".into())));
    tx.change(child, NodeChange::TestId(Some("participant".into())));
    tx.change(parent, fade(0.1));
    tx.change(child, fade(0.5));
    tx.change(parent, overlay(owner.into()));
    tx.place(tree.node_ref(tree.root()), 0, owner);
    tx.place(tree.node_ref(tree.overlay_root()), 0, parent);
    tx.place(parent, 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    initial.merge(mounted);
    let [owner, parent, child] = [owner, parent, child].map(|node| receipt.node(node).unwrap());
    settle(&mut engine, &mut tree, initial);
    let old = element(&surface, "barrier");
    let inner = element(&surface, "participant");

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(parent), Retirement::VisibleExit);
    let (_, closing) = tree.apply(tx.finish()).unwrap();
    let [parent_exit, child_exit] = [parent, child].map(|node| tree.pending_exit(node).unwrap());
    let feedback = engine.project(&tree, &closing, VIEWPORT, 0.0).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::ZERO);
    assert!(!tree.contains_target(tree.guard(child)));
    {
        assert!(feedback.replies.is_empty());
        assert!(feedback.next_deadline.is_some());
        assert_eq!(old.parent_element(), inner.parent_element());
        assert!(inner.has_attribute("inert"));
        let animation = |el: &HtmlElement| -> Result<JsValue, JsValue> {
            let animations = Reflect::get(el, &"getAnimations".into())?.dyn_into::<Function>()?;
            let list = animations.call0(el)?.dyn_into::<Array>()?;
            assert_eq!(list.length(), 1);
            Ok(list.get(0))
        };
        let parent_animation = animation(&old)?;
        let child_animation = animation(&inner)?;
        let finish = Reflect::get(&parent_animation, &"finish".into())?.dyn_into::<Function>()?;
        finish.call0(&parent_animation)?;
        Reflect::set(&child_animation, &"currentTime".into(), &JsValue::from_f64(50.0))?;
        let feedback = engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.15).unwrap();
        engine.commit(&mut tree, VIEWPORT, Duration::from_secs_f64(0.15));
        assert_eq!(feedback.replies, [HostReply::ExitFinished(parent_exit)]);
        assert!(tree.apply_runtime(RuntimeOp::FinishExit(parent_exit)).is_empty());
        assert!(old.is_connected() && inner.is_connected());
        assert!(tree.node(parent).is_some());
    }

    let mut tx = tree.transaction();
    let replacement = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(replacement, NodeChange::TestId(Some("barrier".into())));
    tx.change(replacement, overlay(tree.node_ref(owner)));
    tx.change(replacement, fade(0.1));
    tx.place(tree.node_ref(tree.overlay_root()), 0, replacement);
    let (receipt, reopened) = tree.apply(tx.finish()).unwrap();
    let replacement = receipt.node(replacement).unwrap();
    assert!(tree.apply_runtime(RuntimeOp::FinishExit(parent_exit)).is_empty());
    assert!(tree.apply_runtime(RuntimeOp::FinishExit(child_exit)).is_empty());
    let feedback = engine.project(&tree, &reopened, VIEWPORT, 0.16).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::from_secs_f64(0.16));
    assert!(feedback.replies.is_empty());
    assert!(!old.is_connected() && !inner.is_connected());
    assert!(!element(&surface, "barrier").has_attribute("inert"));
    assert!(tree.contains_target(tree.guard(replacement)));
    drop(engine);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_transitions() -> Result<(), JsValue> {
    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 9], 2), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(node, NodeChange::TestId(Some("transition".into())));
    tx.change(node, style([StyleProp::Animation(Animation::EaseInOut(0.15))]));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (_, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);

    let node = element(&surface, "transition");
    let properties = || browser.get_computed_style(&node).unwrap().unwrap().get_property_value("transition-property").unwrap();
    let color_properties = properties();
    assert!(color_properties.contains("background-color"));
    engine.set_reduced_motion(true);
    engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.0).unwrap();
    assert!(!properties().contains("transform"));
    engine.rollback();
    assert_eq!(properties(), color_properties);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert!(!properties().contains("transform"));
    engine.set_reduced_motion(false);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert_eq!(properties(), color_properties);
    drop(engine);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub async fn run_dom_kit_motion() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use octara_kit::{Choice, segmented, spinner, tabs};

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:550px;height:400px;")?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |build| {
        let selection = build.signal(Some("first"));
        let choices = build.list_from([("first", Choice::new("First selection")), ("second", Choice::new("Second"))]);
        vstack()
            .child(tabs(selection.into(), choices).id("review-tabs"))
            .child(segmented(selection.into(), choices).id("review-segments"))
            .child(spinner().test_id("visible-spinner"))
            .child(hstack().size(24).background(ColorToken::Accent).pulse(0.5..=1.0, Duration::from_secs(1)).test_id("visible-pulse"))
            .child(hstack().absolute().top(2000).size(24).spin(Duration::from_secs(1)).test_id("offscreen-spinner"))
    })?;

    let frame = || {
        let browser = browser.clone();
        JsFuture::from(Promise::new(&mut move |resolve, reject| {
            if let Err(error) = browser.request_animation_frame(&resolve) {
                let _ = reject.call1(&JsValue::UNDEFINED, &error);
            }
        }))
    };
    for _ in 0..3 {
        frame().await?;
    }
    let animation = |node: &HtmlElement| -> Result<JsValue, JsValue> {
        let getter = Reflect::get(node, &"getAnimations".into())?.dyn_into::<Function>()?;
        let options = js_sys::Object::new();
        Reflect::set(&options, &"subtree".into(), &JsValue::TRUE)?;
        let list = getter.call1(node, &options)?.dyn_into::<Array>()?;
        assert!(list.length() > 0, "missing periodic animation for {}", node.outer_html());
        Ok(list.get(0))
    };
    for (element, expected) in [
        (super::element(&surface, "visible-spinner"), "running"),
        (super::element(&surface, "visible-pulse"), "running"),
        (super::element(&surface, "offscreen-spinner"), "paused"),
    ] {
        let animation = animation(&element)?;
        assert_eq!(Reflect::get(&animation, &"playState".into())?.as_string().as_deref(), Some(expected));
    }

    let tabs = super::element(&surface, "review-tabs-indicator");
    let segments = super::element(&surface, "review-segments-indicator");
    let starts = [tabs.get_bounding_client_rect().x(), segments.get_bounding_client_rect().x()];
    super::element(&surface, "review-tabs-tab-second").click();
    frame().await?;
    let tab = super::element(&surface, "review-tabs-indicator");
    let segment = super::element(&surface, "review-segments-indicator");
    for (index, (indicator, option)) in
        [(tab, "review-tabs-tab-second"), (segment, "review-segments-option-second")].into_iter().enumerate()
    {
        assert!(indicator.has_attribute("data-octara-flipping"));
        let end = super::element(&surface, option).get_bounding_client_rect().x();
        assert!(end > starts[index] + 10.0);
        let current = indicator.get_bounding_client_rect().x();
        assert!((starts[index] - 1.0..end).contains(&current), "{option}: {current} vs {} .. {end}", starts[index]);
    }
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_exit_handoffs() -> Result<(), JsValue> {
    use octara_core::model::geometry::Edge;
    use octara_core::model::style::Transform3D;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 8], 11), Theme::default());
    let mut delta = tree.initial_delta();
    let owner = tree.node_ref(tree.root());
    let panel_style = |translation, angle| {
        style([
            StyleProp::Width(100.into()),
            StyleProp::Height(60.into()),
            StyleProp::transform_3d(Some(Transform3D::default().translate(translation, 0.0, 0.0).rotate_z(angle))),
            StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                TransitionPhase::new(Animation::smooth(), 0.90, TransitionOffset::FromEdge(Edge::Bottom, 0.8)),
                TransitionPhase::new(Animation::linear(0.4), 0.60, TransitionOffset::FromEdge(Edge::Trailing, 0.9)),
            ))),
        ])
    };
    let target = tree.node_ref(tree.overlay_root());
    let add_panel = |tx: &mut octara::tree::transaction::TxBuilder, translation, angle| {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, panel_style(translation, angle));
        tx.change(node, NodeChange::TestId(Some("handoff-panel".into())));
        tx.change(node, NodeChange::Overlay(OverlaySpec { mount: Some((owner, 5)), ..Default::default() }));
        tx.place(target, 0, node);
        node
    };
    let mut tx = tree.transaction();
    let panel = add_panel(&mut tx, 0.0, 180.0);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let panel = receipt.node(panel).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);
    let element = super::element(&surface, "handoff-panel");

    let animate_transform = Function::new_with_args(
        "element",
        "const a=element.animate([{transform:'translateX(0px) rotate(180deg)'},{transform:'translateX(60px) rotate(180deg)'}],{duration:300,fill:'both'}); a.pause(); a.currentTime=100; return a;",
    );
    let style_animation = animate_transform.call1(&JsValue::UNDEFINED, &element)?;
    let pose_before = element.get_bounding_client_rect();
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(panel), Retirement::Exit);
    let (_, exiting) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &exiting, VIEWPORT, 0.05).unwrap();
    Reflect::get(&style_animation, &"cancel".into())?.dyn_into::<Function>()?.call0(&style_animation)?;
    let frozen = element.get_bounding_client_rect();
    assert!((pose_before.x() - frozen.x()).abs() < 1.0, "computed transform must survive DOM removal");
    engine.commit(&mut tree, VIEWPORT, Duration::from_millis(50));

    let last_animation = Function::new_with_args("element", "return element.getAnimations().at(-1)");
    let exit = last_animation.call1(&JsValue::UNDEFINED, &element)?;
    Reflect::set(&exit, &"currentTime".into(), &JsValue::from_f64(130.0))?;
    let departure = element.get_bounding_client_rect();
    let alpha = |element: &HtmlElement| -> Result<f64, JsValue> {
        Ok(browser.get_computed_style(element)?.unwrap().get_property_value("opacity")?.parse().unwrap())
    };
    let outgoing_alpha = alpha(&element)?;
    let mut tx = tree.transaction();
    let replacement = add_panel(&mut tx, 5.0, 0.0);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let replacement = receipt.node(replacement).unwrap();
    assert_eq!(delta.exit_reentries, [(panel, replacement)]);
    engine.project(&tree, &delta, VIEWPORT, 0.18).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::from_millis(180));
    let reopened = super::element(&surface, "handoff-panel");
    let initial = reopened.get_bounding_client_rect();
    assert!((initial.x() - departure.x()).abs() < 1.0);
    assert!((initial.width() - departure.width()).abs() < 1.0);
    assert!((alpha(&reopened)? - outgoing_alpha).abs() < 0.02);
    engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.181).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::from_millis(181));
    assert!(reopened.get_bounding_client_rect().x() > initial.x(), "initial exit velocity survives reversal");

    let determinant =
        Function::new_with_args("element", "const m = new DOMMatrix(getComputedStyle(element).transform); return m.a*m.d - m.b*m.c;");
    let angle = Function::new_with_args("transform", "const m = new DOMMatrix(transform); return Math.atan2(m.b,m.a);");
    let rotation = |element| -> Result<f64, JsValue> {
        let transform = browser.get_computed_style(element)?.unwrap().get_property_value("transform")?;
        Ok(angle.call1(&JsValue::UNDEFINED, &transform.into())?.as_f64().unwrap())
    };
    let mut previous = rotation(&reopened)?;
    for elapsed in [190_u32, 200, 210, 220, 230, 239, 240] {
        engine.project(&tree, &TreeDelta::default(), VIEWPORT, f64::from(elapsed) / 1000.0).unwrap();
        engine.commit(&mut tree, VIEWPORT, Duration::from_millis(elapsed.into()));
        let area = determinant.call1(&JsValue::UNDEFINED, &reopened)?.as_f64().unwrap();
        assert!(area > 0.6, "180-degree reversal collapsed at {elapsed} ms: {area}");
        if elapsed == 239 {
            previous = rotation(&reopened)?;
        }
    }
    let outgoing_rotation = rotation(&reopened)? - previous;
    assert!(outgoing_rotation.abs() > 0.001, "fixture must interrupt a moving rotation");

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(replacement), Retirement::Exit);
    let (_, exiting) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &exiting, VIEWPORT, 0.24).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::from_millis(240));
    let exit = last_animation.call1(&JsValue::UNDEFINED, &reopened)?;
    Reflect::set(&exit, &"currentTime".into(), &JsValue::from_f64(0.0))?;
    let start_angle = rotation(&reopened)?;
    Reflect::set(&exit, &"currentTime".into(), &JsValue::from_f64(1.0))?;
    let exit_rotation = rotation(&reopened)? - start_angle;
    assert!(exit_rotation * outgoing_rotation > 0.0, "second exit lost the inline rotation velocity");
    Reflect::set(&exit, &"currentTime".into(), &JsValue::from_f64(80.0))?;
    let before_reduction = alpha(&reopened)?;
    engine.set_reduced_motion(true);
    let feedback = engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.32).unwrap();
    assert_eq!(feedback.next_deadline, Some(Duration::from_millis(460)));
    engine.commit(&mut tree, VIEWPORT, Duration::from_millis(320));
    let effect = Function::new_with_args(
        "element",
        "const e=element.getAnimations().at(-1).effect; return e.getTiming().duration===140 && e.getKeyframes().every(k => !('transform' in k));",
    );
    assert_eq!(effect.call1(&JsValue::UNDEFINED, &reopened)?.as_bool(), Some(true));
    assert!((alpha(&reopened)? - before_reduction).abs() < 0.02);
    surface.remove();
    Ok(())
}
