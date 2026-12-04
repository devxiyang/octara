//! Scroll areas and explicit or automatic virtual slots.

use super::{VIEWPORT, element, settle, style};
use octara::runtime::engine::HostEngine;
use octara::tree::{GeometryDemand, NodeChange, NodeContent, NodeFlags, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta, TreeId};
use octara_core::model::geometry::{Point, Rect, Size, SlotOrigin, Vec2, VirtualExtent};
use octara_core::model::scroll::ScrollAnchorPolicy;
use octara_core::model::style::{
    FlexDirection, LayoutLength, Length, Overflow, ScrollbarVisibility, StyleProp, Transform3D, TransformOrigin,
};
use octara_core::model::theme::Theme;
use octara_host_web::DomEngine;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::HtmlElement;

#[wasm_bindgen]
pub fn run_dom_scrolling() -> Result<(), JsValue> {
    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 1], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let port_style = |visibility, anchor| {
        style([
            StyleProp::Width(Length::Px(160.0)),
            StyleProp::Height(Length::Px(60.0)),
            StyleProp::Shrink(0.0),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::Scrollbar(visibility),
            StyleProp::ScrollAnchor(anchor),
        ])
    };
    let fixed_height = |height| style([StyleProp::Height(Length::Px(height)), StyleProp::Shrink(0.0)]);
    let anchored = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(anchored, NodeChange::TestId(Some("anchored-port".into())));
    tx.change(anchored, port_style(ScrollbarVisibility::Hidden, ScrollAnchorPolicy::MaintainFirstVisible));
    tx.place(root, 0, anchored);
    let mut clips = Vec::new();
    for (index, (name, height)) in
        [("leading-row", 100.0), ("anchor-row", 60.0), ("end-row", 30.0), ("tail-row", 100.0)].into_iter().enumerate()
    {
        let row = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(row, NodeChange::TestId(Some(name.into())));
        tx.change(row, fixed_height(height));
        if name == "end-row" {
            tx.change(row, NodeChange::Flags(NodeFlags::FOCUSABLE));
        }
        tx.place(anchored, index, row);
        clips.push(row);
    }
    let follow = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(follow, NodeChange::TestId(Some("follow-port".into())));
    tx.change(follow, port_style(ScrollbarVisibility::Always, ScrollAnchorPolicy::FollowTail { threshold_px: 1.0 }));
    tx.place(root, 1, follow);
    let stream = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(stream, fixed_height(160.0));
    tx.place(follow, 0, stream);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let anchored = receipt.node(anchored).unwrap();
    let focus = receipt.node(clips[2]).unwrap();
    let follow = receipt.node(follow).unwrap();
    let stream = receipt.node(stream).unwrap();
    delta.merge(
        tree.apply_runtime(RuntimeOp::UpdateScroll { node: anchored, update: ScrollUpdate::Request { target: Vec2::new(0.0, 105.0) } }),
    );
    settle(&mut engine, &mut tree, delta);
    let port = element(&surface, "anchored-port");
    let anchor = element(&surface, "anchor-row");
    let follow_port = element(&surface, "follow-port");
    assert_eq!(browser.get_computed_style(&port)?.unwrap().get_property_value("scrollbar-width")?, "none");
    assert_eq!(browser.get_computed_style(&port)?.unwrap().get_property_value("overflow-anchor")?, "auto");
    assert_eq!(browser.get_computed_style(&follow_port)?.unwrap().get_property_value("scrollbar-width")?, "thin");
    assert_eq!(browser.get_computed_style(&follow_port)?.unwrap().get_property_value("overflow-anchor")?, "none");
    assert_eq!(follow_port.scroll_top() as f32, 100.0);

    let previous = anchor.get_bounding_client_rect().y();
    let mut tx = tree.transaction();
    let inserted = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(inserted, fixed_height(25.0));
    tx.place(tree.node_ref(anchored), 0, inserted);
    tx.change(tree.node_ref(stream), fixed_height(260.0));
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(
        tree.apply_runtime(RuntimeOp::UpdateScroll { node: follow, update: ScrollUpdate::Request { target: Vec2::new(0.0, 100.0) } }),
    );
    settle(&mut engine, &mut tree, delta);
    assert_eq!(anchor.get_bounding_client_rect().y(), previous);
    assert_eq!(port.scroll_top() as f32, 130.0);
    assert_eq!(follow_port.scroll_top() as f32, 100.0);
    assert_eq!(browser.get_computed_style(&follow_port)?.unwrap().get_property_value("overflow-anchor")?, "auto");

    let delta = tree.apply_runtime(RuntimeOp::SetFocus { node: Some(focus), visible: true });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(port.scroll_top() as f32, 155.0);
    assert_eq!(document.active_element().as_ref(), Some(element(&surface, "end-row").as_ref()));
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_virtual_slots() -> Result<(), JsValue> {
    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 1], 2), Theme::default());
    let mut delta = tree.initial_delta();
    let id = |name: &'static str| NodeChange::TestId(Some(name.into()));
    let extent = |width, height| NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(width, height) }));
    let slot = |x, y| NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(x, y))));
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, id("virtual-port"));
    tx.change(
        port,
        style([
            StyleProp::Width(Length::Px(160.0)),
            StyleProp::Height(Length::Px(90.0)),
            StyleProp::OverflowX(Overflow::Scroll),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::ScrollAnchor(ScrollAnchorPolicy::MaintainFirstVisible),
            StyleProp::Scrollbar(ScrollbarVisibility::Hidden),
        ]),
    );
    tx.change(port, extent(600.0, 900.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(row, id("virtual-row"));
    tx.change(row, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(row, slot(110.0, 270.0));
    let transform = Transform3D::default().translate(7.0, 11.0, 0.0).scale(2.0, 1.5, 1.0).origin(TransformOrigin {
        x: LayoutLength::Px(0.0),
        y: LayoutLength::Px(0.0),
        z: 0.0,
    });
    tx.change(
        row,
        style([
            StyleProp::Width(Length::Px(30.0)),
            StyleProp::Height(Length::Px(20.0)),
            StyleProp::transform_3d(Some(transform)),
            StyleProp::Opacity(0.75),
        ]),
    );
    tx.place(port, 0, row);
    let label = tx.create(NodeSpec::new(NodeContent::Text("Before".into())));
    tx.place(row, 0, label);
    let sibling = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(sibling, id("virtual-sibling"));
    tx.change(sibling, slot(10.0, 10.0));
    tx.change(sibling, style([StyleProp::Width(Length::Px(10.0)), StyleProp::Height(Length::Px(10.0))]));
    tx.place(port, 1, sibling);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let port = receipt.node(port).unwrap();
    let row = receipt.node(row).unwrap();
    let label_ref = tree.node_ref(receipt.node(label).unwrap());
    let port_ref = tree.node_ref(port);
    let row_ref = tree.node_ref(row);
    settle(&mut engine, &mut tree, delta);
    let port_element = element(&surface, "virtual-port");
    let row_element = element(&surface, "virtual-row");
    let sibling_element = element(&surface, "virtual-sibling");
    let sizer = port_element.query_selector("[data-octara-virtual-extent]")?.unwrap();
    let scroll = || (port_element.scroll_left() as f32, port_element.scroll_top() as f32);
    let scroll_size = || (port_element.scroll_width(), port_element.scroll_height());
    let position = || {
        let rect = row_element.get_bounding_client_rect();
        let port = port_element.get_bounding_client_rect();
        (rect.x() - port.x(), rect.y() - port.y(), rect.width(), rect.height())
    };
    assert_eq!(port_element.style().get_property_value("position")?, "relative");
    assert_eq!(port_element.style().get_property_value("overflow-anchor")?, "none");
    assert_eq!(row_element.style().get_property_value("position")?, "absolute");
    assert_eq!(row_element.style().get_property_value("contain")?, "layout style paint");
    assert_eq!(row_element.style().get_property_value("opacity")?, "0.75");
    assert_eq!(scroll_size(), (600, 900));
    assert_eq!(tree.children(port).len(), 2);

    port_element.set_scroll_left(100_i16.into());
    port_element.set_scroll_top(250_i16.into());
    let mut delta = TreeDelta::default();
    delta.geometry_demands.insert(GeometryDemand::Scrollport(port));
    settle(&mut engine, &mut tree, delta);
    assert_eq!(tree.scroll(port).unwrap().offset, Vec2::new(100.0, 250.0));
    assert_eq!(position(), (17.0, 31.0, 60.0, 30.0));
    assert_eq!(engine.geometry(row).unwrap().rect, Rect::new(0.0, 0.0, 30.0, 20.0));

    let sibling_style = sibling_element.get_attribute("style");
    let mut tx = tree.transaction();
    tx.change(port_ref, extent(630.0, 940.0));
    tx.change(row_ref, slot(140.0, 310.0));
    tx.adjust_virtual_scroll(port_ref, Vec2::new(30.0, 40.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let feedback = engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert!(feedback.updates.is_empty());
    assert_eq!(scroll(), (130.0, 290.0));
    assert_eq!(scroll_size(), (630, 940));
    assert_eq!(position(), (17.0, 31.0, 60.0, 30.0));
    assert_eq!(engine.geometry(row).unwrap().rect, Rect::new(0.0, 0.0, 30.0, 20.0));
    assert_eq!(sibling_element.get_attribute("style"), sibling_style);
    assert!(sibling_element.is_same_node(Some(&element(&surface, "virtual-sibling"))));
    assert!(sizer.is_same_node(Some(&port_element.query_selector("[data-octara-virtual-extent]")?.unwrap())));
    engine.rollback();
    assert_eq!(scroll(), (100.0, 250.0));
    assert_eq!(scroll_size(), (600, 900));
    assert_eq!(position(), (17.0, 31.0, 60.0, 30.0));
    assert_eq!(engine.geometry(row).unwrap().rect, Rect::new(0.0, 0.0, 30.0, 20.0));
    settle(&mut engine, &mut tree, delta);

    row_element.focus()?;
    assert_eq!(document.active_element().as_ref(), Some(row_element.as_ref()));
    let mut tx = tree.transaction();
    tx.park(row_ref);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert!(!row_element.is_connected());
    assert!(engine.geometry(row).is_none());
    engine.rollback();
    assert!(row_element.is_connected());
    assert_eq!(document.active_element().as_ref(), Some(row_element.as_ref()));
    assert_eq!(engine.geometry(row).unwrap().rect, Rect::new(0.0, 0.0, 30.0, 20.0));
    settle(&mut engine, &mut tree, delta);

    let mut tx = tree.transaction();
    tx.change(port_ref, extent(220.0, 180.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert_eq!(scroll(), (60.0, 90.0));
    engine.rollback();
    assert_eq!(scroll(), (130.0, 290.0));
    assert_eq!(scroll_size(), (630, 940));
    let mut tx = tree.transaction();
    tx.change(port_ref, extent(630.0, 940.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);

    let mut tx = tree.transaction();
    tx.change(label_ref, NodeChange::Text("After".into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    let mut tx = tree.transaction();
    tx.change(row_ref, slot(140.0, 310.0));
    tx.place(port_ref, 0, row_ref);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert!(row_element.is_same_node(Some(&element(&surface, "virtual-row"))));
    assert_eq!(row_element.text_content().as_deref(), Some("After"));
    assert_eq!(position(), (17.0, 31.0, 60.0, 30.0));
    drop(engine);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_auto_virtual_slots() -> Result<(), JsValue> {
    use StyleProp::*;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 1], 3), Theme::default());
    let mut delta = tree.initial_delta();
    let extent = |height| NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(140.0, height) }));
    let popup_style = |height| style([Direction(FlexDirection::Column), Width(Length::Px(160.0)), MaxHeight(Length::Px(height))]);
    let mut tx = tree.transaction();
    let popup = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(popup, popup_style(150.0));
    tx.place(tree.node_ref(tree.root()), 0, popup);
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, NodeChange::TestId(Some("auto-virtual-port".into())));
    tx.change(
        port,
        style([
            Direction(FlexDirection::Column),
            MaxHeight(Length::Px(100.0)),
            BorderTop(Length::Px(2.0)),
            BorderBottom(Length::Px(3.0)),
            PaddingTop(Length::Px(4.0)),
            PaddingBottom(Length::Px(6.0)),
            OverflowY(Overflow::Scroll),
            Scrollbar(ScrollbarVisibility::Hidden),
        ]),
    );
    tx.change(port, extent(38.0));
    tx.place(popup, 0, port);
    let flow = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(flow, NodeChange::TestId(Some("virtual-flow".into())));
    tx.change(flow, style([Height(Length::Px(20.0)), Shrink(0.0)]));
    tx.place(port, 0, flow);
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(row, NodeChange::TestId(Some("auto-virtual-row".into())));
    tx.change(row, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(0.0, 18.0)))));
    tx.change(row, style([Height(Length::Px(10.0))]));
    tx.place(port, 1, row);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let port = receipt.node(port).unwrap();
    let port_ref = tree.node_ref(port);
    let popup_ref = tree.node_ref(receipt.node(popup).unwrap());
    delta.geometry_demands.insert(GeometryDemand::Bounds(port));
    settle(&mut engine, &mut tree, delta);

    let port_element = element(&surface, "auto-virtual-port");
    let flow_element = element(&surface, "virtual-flow");
    let row_element = element(&surface, "auto-virtual-row");
    let check_layout = |client_height, scroll_height| {
        let port = port_element.get_bounding_client_rect();
        let flow = flow_element.get_bounding_client_rect();
        let row = row_element.get_bounding_client_rect();
        assert_eq!(port.height(), f64::from(client_height + 5));
        assert_eq!(port_element.client_height(), client_height);
        assert_eq!(port_element.scroll_height(), scroll_height);
        assert_eq!((flow.y() - port.y(), flow.height()), (6.0, 20.0));
        assert_eq!((row.y() - port.y(), row.width()), (20.0, f64::from(port_element.client_width())));
    };
    check_layout(38, 38);

    let mut tx = tree.transaction();
    tx.change(port_ref, extent(800.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    check_layout(95, 800);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 705.0);

    let mut tx = tree.transaction();
    tx.change(popup_ref, popup_style(75.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    check_layout(70, 800);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 730.0);
    drop(engine);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_scroll_edge_feather() -> Result<(), JsValue> {
    use octara_core::model::{
        geometry::Edge,
        scroll::ScrollEdge,
        theme::{Color, Fill},
    };

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 4], 8), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, NodeChange::TestId(Some("feather-port".into())));
    tx.change(child, NodeChange::TestId(Some("feather-content".into())));
    tx.change(
        port,
        style([
            StyleProp::Width(100.into()),
            StyleProp::Height(80.into()),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowY(Overflow::Auto),
            StyleProp::ScrollEdge(Edge::Top, ScrollEdge::Soft),
            StyleProp::ScrollEdge(Edge::Bottom, ScrollEdge::Soft),
            StyleProp::background(Some(Fill::Solid(Color::WHITE.into()))),
        ]),
    );
    let content = |height| style([StyleProp::Height(height), StyleProp::Shrink(0.0)]);
    tx.change(child, content(180.into()));
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);

    let port = element(&surface, "feather-port");
    let child_element = element(&surface, "feather-content");
    let mask = || child_element.style().get_property_value("mask-image").unwrap();
    assert!(port.style().get_property_value("mask-image")?.is_empty());
    assert!(mask().contains("black") && mask().find("black") < mask().find("transparent"));

    let update = |offset| -> Result<(), JsValue> {
        port.set_scroll_top(offset);
        port.dispatch_event(&web_sys::Event::new("scroll")?)?;
        Ok(())
    };
    update(50.0)?;
    assert_eq!(mask().matches("transparent").count(), 2);
    update(100.0)?;
    assert_eq!(mask().matches("transparent").count(), 1);
    assert!(mask().find("transparent") < mask().find("black"));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(receipt.node(child).unwrap()), content(40.into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert!(mask().is_empty());
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_scaled_horizontal_feather() -> Result<(), JsValue> {
    use octara_core::model::{geometry::Edge, scroll::ScrollEdge, style::Direction};

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 4], 9), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    for (index, direction) in [Direction::Ltr, Direction::Rtl].into_iter().enumerate() {
        let port = tx.create(NodeSpec::new(NodeContent::Box));
        let child = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(port, NodeChange::TestId(Some(format!("scaled-port-{index}").into())));
        tx.change(child, NodeChange::TestId(Some(format!("scaled-content-{index}").into())));
        tx.change(
            port,
            style([
                StyleProp::Width(100.into()),
                StyleProp::Height(60.into()),
                StyleProp::TextDirection(direction),
                StyleProp::OverflowX(Overflow::Auto),
                StyleProp::ScrollEdge(Edge::Leading, ScrollEdge::Soft),
                StyleProp::ScrollEdge(Edge::Trailing, ScrollEdge::Soft),
                StyleProp::transform_3d(Some(Transform3D::default().scale(2.0, 2.0, 1.0))),
            ]),
        );
        tx.change(child, style([StyleProp::Width(200.into()), StyleProp::Height(40.into()), StyleProp::Shrink(0.0)]));
        tx.place(tree.node_ref(tree.root()), index, port);
        tx.place(port, 0, child);
    }
    let (_, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);

    for index in 0..2 {
        let port = element(&surface, &format!("scaled-port-{index}"));
        let child = element(&surface, &format!("scaled-content-{index}"));
        let mask = || child.style().get_property_value("mask-image").unwrap();
        let update = |offset| -> Result<(), JsValue> {
            port.set_scroll_left(offset);
            port.dispatch_event(&web_sys::Event::new("scroll")?)?;
            Ok(())
        };
        assert_eq!(browser.get_computed_style(&port)?.unwrap().get_property_value("direction")?, "ltr");
        assert_eq!(port.get_bounding_client_rect().width(), 200.0);
        assert!(mask().contains("88px") && mask().contains("100px"), "{}", mask());
        update(50.0)?;
        for stop in ["50px", "62px", "138px", "150px"] {
            assert!(mask().contains(stop), "missing {stop} from {}", mask());
        }
        update(100.0)?;
        assert_eq!(mask().matches("transparent").count(), 1);
        assert!(mask().find("transparent") < mask().find("black"));

        if index == 1 {
            port.style().set_property("direction", "rtl")?;
            update(0.0)?;
            assert!(mask().find("transparent") < mask().find("black"));
            update(-100.0)?;
            assert!(mask().find("black") < mask().find("transparent"));
        }
    }
    surface.remove();
    Ok(())
}
