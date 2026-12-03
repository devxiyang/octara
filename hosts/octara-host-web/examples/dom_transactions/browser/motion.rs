//! Visual exits and browser transitions.

use super::{VIEWPORT, element, settle, style};
use js_sys::{Array, Function, Promise, Reflect};
use octara::runtime::engine::HostEngine;
use octara::tree::transaction::OverlaySpec;
use octara::tree::{NodeChange, NodeContent, NodeSpec, Retirement, RuntimeOp, Tree, TreeDelta, TreeId};
use octara_core::model::geometry::Point;
use octara_core::model::input::HostReply;
use octara_core::model::motion::Curve;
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
    let mut tree = Tree::new(TreeId::new([4, 8], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let pixels = |n| Length::Px(n);
    let root = tree.node_ref(tree.root());
    tx.change(root, style([StyleProp::Direction(FlexDirection::Column)]));
    let cases = [
        ("fade", Curve::Fade(0.3), Display::Flex, 1.0),
        ("zero", Curve::Fade(0.0), Display::Flex, 1.0),
        ("hidden", Curve::Fade(0.3), Display::None, 1.0),
        ("transparent", Curve::Fade(0.3), Display::Flex, 0.0),
        ("clipped", Curve::Fade(0.3), Display::Flex, 1.0),
    ];
    let mut nodes = Vec::new();
    for (index, (name, curve, display, opacity)) in cases.into_iter().enumerate() {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, NodeChange::TestId(Some(name.into())));
        let mut properties = vec![
            StyleProp::Width(pixels(100.0)),
            StyleProp::Height(pixels(30.0)),
            StyleProp::OpacityMotion(curve),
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
    check_instant(&feedback, usize::from(!reduced));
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
    check_instant(&feedback, usize::from(!reduced));
    let performance = browser.performance().unwrap();
    let start = performance.now();
    engine.commit(&mut tree, VIEWPORT, Duration::ZERO);
    let native = animations.call0(fade)?.dyn_into::<Array>()?;
    if reduced {
        assert!(feedback.next_deadline.is_none());
        assert_eq!(native.length(), 0);
    } else {
        let duration = feedback.next_deadline.unwrap().as_secs_f64();
        assert!((duration - 0.3).abs() < 0.001);
        assert_eq!(native.length(), 1);
        let animation = native.get(0);
        let opacity = || browser.get_computed_style(fade).unwrap().unwrap().get_property_value("opacity").unwrap().parse::<f64>().unwrap();
        Reflect::set(&animation, &"currentTime".into(), &JsValue::from_f64(150.0))?;
        assert!((opacity() - 0.5).abs() < 0.02);
        Reflect::set(&animation, &"currentTime".into(), &JsValue::from_f64(0.0))?;
        let beyond_prediction = duration + 0.01;
        let early = engine.project(&tree, &TreeDelta::default(), VIEWPORT, beyond_prediction).unwrap();
        assert!(early.replies.is_empty());
        assert!(early.next_deadline.unwrap().as_secs_f64() > beyond_prediction);
        assert!(fade.is_connected());
        engine.commit(&mut tree, VIEWPORT, Duration::from_secs_f64(beyond_prediction));
        JsFuture::from(Reflect::get(&animation, &"finished".into())?.dyn_into::<Promise>()?).await?;
        assert!(performance.now() - start >= 250.0);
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
    let mut tree = Tree::new(TreeId::new([4, 7], 2), Theme::default());
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let owner = tx.create(NodeSpec::new(NodeContent::Box));
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let overlay = |owner| NodeChange::Overlay(OverlaySpec { mount: Some((owner, 1)), ..Default::default() });
    let fade =
        |seconds| style([StyleProp::Width(100.into()), StyleProp::Height(40.into()), StyleProp::OpacityMotion(Curve::Fade(seconds))]);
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
    let expected = [HostReply::ExitFinished(parent_exit), HostReply::ExitFinished(child_exit)];
    let feedback = engine.project(&tree, &closing, VIEWPORT, 0.0).unwrap();
    engine.commit(&mut tree, VIEWPORT, Duration::ZERO);
    assert!(!tree.contains_target(tree.guard(child)));
    if reduced {
        assert_eq!(feedback.replies, expected);
        assert!(feedback.next_deadline.is_none());
    } else {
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
        Reflect::set(&child_animation, &"currentTime".into(), &JsValue::from_f64(150.0))?;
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
    assert!(feedback.next_deadline.is_none());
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
    tx.change(node, style([StyleProp::ColorMotion(Curve::Fade(0.15))]));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (_, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);

    let node = element(&surface, "transition");
    let properties = || browser.get_computed_style(&node).unwrap().unwrap().get_property_value("transition-property").unwrap();
    let color_properties = properties();
    assert_eq!(color_properties, "color, background-color, border-color, box-shadow, outline-color");
    engine.set_reduced_motion(true);
    engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.0).unwrap();
    assert_eq!(properties(), "none");
    engine.rollback();
    assert_eq!(properties(), color_properties);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert_eq!(properties(), "none");
    engine.set_reduced_motion(false);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert_eq!(properties(), color_properties);
    drop(engine);
    surface.remove();
    Ok(())
}
