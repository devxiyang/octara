//! Geometry measurement, layout containment, and frame reporting.

use super::{VIEWPORT, element, settle, style};
use js_sys::{Function, Promise};
use octara::runtime::engine::HostEngine;
use octara::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeId};
use octara_core::model::geometry::Vec2;
use octara_core::model::style::{Display, FlexDirection, Length, Overflow, StyleProp};
use octara_core::model::theme::Theme;
use octara_host_web::DomEngine;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub fn run_dom_calc_lengths() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| {
        vstack().width(240).height(160).child(hstack().width(Length::calc(1.0, -24.0)).height(calc(0.5, 8.0)).test_id("calculated-lengths"))
    })?;

    let child = element(&surface, "calculated-lengths");
    assert_eq!(child.style().get_property_value("width")?, "calc(100% - 24px)");
    assert_eq!(child.style().get_property_value("height")?, "calc(50% + 8px)");
    let bounds = child.get_bounding_client_rect();
    assert_eq!((bounds.width(), bounds.height()), (216.0, 88.0));
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_paragraph_wrapping() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| {
        vstack().child((
            text("A short heading for narrow displays").width(90).line_limit(2).text_wrap(TextWrap::Balance).test_id("balance"),
            text("Body text wraps across the available width.").width(90).line_limit(3).text_wrap(TextWrap::Pretty).test_id("pretty"),
        ))
    })?;

    let probe = document.create_element("div")?.dyn_into::<HtmlElement>()?.style();
    for (mode, line_limit) in [("balance", "2"), ("pretty", "3")] {
        let style = element(&surface, mode).style();
        probe.remove_property("text-wrap")?;
        probe.set_property("text-wrap", mode)?;
        assert_eq!(style.get_property_value("text-wrap")?, probe.get_property_value("text-wrap")?);
        assert_eq!(style.get_property_value("white-space")?, "pre-wrap");
        assert_eq!(style.get_property_value("overflow-wrap")?, "break-word");
        assert_eq!(style.get_property_value("-webkit-line-clamp")?, line_limit);
    }
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub async fn run_dom_frame_telemetry() -> Result<(), JsValue> {
    use octara::prelude::text;
    use octara_core::model::telemetry::{FrameBackend, FrameCapabilities, VirtualSlotResidency};
    use octara_host_web::WebApp;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| text("Browser telemetry"))?;
    app.enable_frame_telemetry().unwrap();
    let snapshot = || app.with_app(|inner| inner.runtime().window(app.window_id()).unwrap().frame_telemetry().unwrap().snapshot()).unwrap();
    assert!(snapshot().frames.is_empty());
    app.refresh();
    for _ in 0..3 {
        JsFuture::from(Promise::new(&mut |resolve, reject| {
            if let Err(error) = browser.request_animation_frame(&resolve) {
                reject.call1(&JsValue::UNDEFINED, &error).unwrap();
            }
        }))
        .await?;
    }

    let snapshot = snapshot();
    assert_eq!(snapshot.capabilities, FrameCapabilities::for_backend(FrameBackend::WebDom));
    let frame = snapshot.frames.iter().find(|frame| frame.stages.project.is_some() && frame.display_tick.is_some()).unwrap();
    assert!(frame.display_tick.unwrap().received_at >= frame.display_tick.unwrap().target);
    assert!(frame.stages.react.is_some());
    assert!(frame.stages.commit.is_some());
    assert!(frame.stages.publish.is_some());
    assert_eq!(frame.stages.layout, None);
    assert_eq!(frame.stages.text, None);
    assert_eq!(frame.stages.paint, None);
    assert_eq!(frame.stages.encode, None);
    assert_eq!(frame.stages.gpu, None);
    assert_eq!(frame.stages.present, None);
    assert!(frame.work.cycle_rounds.unwrap() > 0);
    assert_eq!(frame.work.virtual_slots, Some(VirtualSlotResidency::default()));
    assert!(frame.work.render.is_none());
    assert!(!frame.accepted);
    assert!(frame.stamp.is_none());
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_containment() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use std::{cell::Cell, rc::Rc};

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "position:fixed;left:24px;top:32px;width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;

    let signals = Rc::new(Cell::new(None));
    let app = WebApp::mount(surface.clone(), {
        let signals = signals.clone();
        move |build| {
            let containment = build.signal(Some(Contain::CONTENT));
            let height = build.signal(88);
            signals.set(Some((containment, height)));
            let growing_child = || hstack().width(140).shrink(0.0).style_with(move |read, patch| patch.height(read.get(height)));
            let sizing = hstack().align(octara::Align::Start).child((
                vstack().test_id("contain-strict").contain_strict().width(80).height(42).child(growing_child().test_id("contain-growing")),
                vstack().test_id("contain-size").contain(Contain::SIZE).width(80).child(growing_child()),
                vstack().test_id("contain-control").width(80).child(growing_child()),
            ));
            let content = vstack()
                .test_id("contain-content")
                .width(100)
                .height(50)
                .style_with(move |read, patch| match read.get(containment) {
                    Some(Contain::CONTENT) => patch.contain_content(),
                    Some(contain) => patch.contain(contain),
                    None => patch,
                })
                .child((
                    hstack().test_id("contain-overflow").width(140).height(16).background(rgb(0x397bd6)),
                    hstack().test_id("contain-absolute").position(Position::Absolute).left(12).top(22).size(8).overlay_part(
                        Placement::BELOW,
                        |_| true,
                        |_| hstack().test_id("contain-overlay").size(8),
                    ),
                    hstack().test_id("contain-fixed").position(Position::Fixed).left(24).top(28).size(8),
                ));
            vstack().test_id("contain-stage").position(Position::Relative).fill_width().child((
                vstack().padding(octara::Edges::left(40)).padding(octara::Edges::top(12)).child(content),
                sizing,
                hstack().test_id("contain-layout").contain(Contain::LAYOUT),
                hstack().test_id("contain-paint").contain(Contain::PAINT),
                hstack().test_id("contain-layout-size").contain(Contain::LAYOUT | Contain::SIZE),
                hstack().test_id("contain-size-paint").contain(Contain::SIZE | Contain::PAINT),
            ))
        }
    })?;
    let (containment, height) = signals.get().unwrap();
    let computed = |element: &HtmlElement, property| browser.get_computed_style(element)?.unwrap().get_property_value(property);
    for (name, expected) in [
        ("contain-content", "content"),
        ("contain-strict", "strict"),
        ("contain-layout", "layout"),
        ("contain-size", "size"),
        ("contain-paint", "paint"),
        ("contain-layout-size", "size layout"),
        ("contain-size-paint", "size paint"),
    ] {
        let node = element(&surface, name);
        assert_eq!(node.style().get_property_value("contain")?, expected, "{name} inline style");
        assert_eq!(computed(&node, "contain")?, expected, "{name} computed style");
    }

    let content = element(&surface, "contain-content");
    let overflow = element(&surface, "contain-overflow");
    let position = |name| {
        let rect = element(&surface, name).get_bounding_client_rect();
        (rect.left(), rect.top())
    };
    let (x, y) = position("contain-content");
    let check_positioned = |absolute: (f64, f64), fixed| {
        assert_eq!(position("contain-absolute"), absolute);
        assert_eq!(position("contain-fixed"), fixed);
        assert_eq!(position("contain-overlay"), (absolute.0, absolute.1 + 8.0 + f64::from(Placement::BELOW.gap)));
    };
    assert_eq!(computed(&content, "position")?, "static");
    check_positioned((x + 12.0, y + 22.0), (x + 24.0, y + 28.0));
    let hits_overflow =
        |offset| document.element_from_point(x as f32 + offset, y as f32 + 8.0).is_some_and(|node| node.is_same_node(Some(&overflow)));
    assert_eq!(overflow.get_bounding_client_rect().width(), 140.0);
    assert!(hits_overflow(96.0));
    assert!(!hits_overflow(120.0));

    let dimensions = |name| {
        let rect = element(&surface, name).get_bounding_client_rect();
        (rect.width(), rect.height())
    };
    let check_size = |expected| {
        assert_eq!(dimensions("contain-growing"), (140.0, f64::from(expected)));
        assert_eq!(dimensions("contain-strict"), (80.0, 42.0));
        assert_eq!(dimensions("contain-size"), (80.0, 0.0));
        assert_eq!(dimensions("contain-control"), (80.0, f64::from(expected)));
    };
    check_size(88);
    app.update(|write| write.set(height, 124)).unwrap();
    check_size(124);

    app.update(|write| write.set(containment, Some(Contain::LAYOUT))).unwrap();
    assert_eq!(computed(&content, "contain")?, "layout");
    check_positioned((x + 12.0, y + 22.0), (x + 24.0, y + 28.0));
    assert!(hits_overflow(120.0));

    app.update(|write| write.set(containment, None)).unwrap();
    assert!(content.is_same_node(Some(&element(&surface, "contain-content"))));
    assert_eq!(content.style().get_property_value("contain")?, "");
    assert_eq!(computed(&content, "contain")?, "none");
    assert_eq!(position("contain-content"), (x, y));
    let (stage_x, stage_y) = position("contain-stage");
    check_positioned((stage_x + 12.0, stage_y + 22.0), (24.0, 28.0));

    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_glass_opacity() -> Result<(), JsValue> {
    use octara_core::model::{
        theme::{Color, ColorScheme, ColorToken, Fill, Material},
        window::SystemPreferences,
    };

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let theme = Theme::system(ColorScheme::Dark);
    let mut tree = Tree::new(TreeId::new([6, 1], 9), theme.clone());
    let mut delta = tree.initial_delta();
    delta.merge(tree.set_system_preferences(&SystemPreferences { glass_opacity: 0.25, ..Default::default() }));
    let mut tx = tree.transaction();
    let panels = ["host-glass", "scoped-glass", "direct-glass"].map(|name| {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, NodeChange::TestId(Some(name.into())));
        let translucent = Color::WHITE.with_alpha(0.25);
        let background = if name != "host-glass" {
            octara_core::model::theme::linear_gradient(
                90.0,
                octara_core::model::theme::linear_color_stop(translucent, 0.0),
                octara_core::model::theme::linear_color_stop(Color::BLACK.with_alpha(0.25), 1.0),
            )
        } else {
            Fill::Solid(translucent.into())
        };
        let mut props = vec![StyleProp::Width(48.into()), StyleProp::Height(48.into()), StyleProp::background(Some(background))];
        if name == "direct-glass" {
            use octara::tree::tables::{CustomPaintBinding, PaintSlot};
            use octara_core::model::{backdrop::BackdropFilter, custom::BackdropEffect, paint::PaintInput};
            tx.change(
                node,
                NodeChange::Paint(Box::new(PaintSlot {
                    custom: Some(CustomPaintBinding {
                        program: BackdropEffect::Builtin(BackdropFilter { tint: translucent, ..BackdropFilter::liquid_glass(16.0) }).into(),
                        input: PaintInput::from([0.0; 4]),
                        mount: Default::default(),
                    }),
                    transition: None,
                })),
            );
        } else {
            props.push(StyleProp::Material(Material::GlassRegular));
        }
        tx.change(node, style(props));
        tx.place(tree.node_ref(tree.root()), usize::MAX, node);
        node
    });
    let local = theme.clone().override_with(|theme| theme.set_glass_opacity(0.5));
    tx.change(panels[1], NodeChange::Theme(Some(Box::new(local))));
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    settle(&mut engine, &mut tree, delta);

    let host = element(&surface, "host-glass");
    let scoped = element(&surface, "scoped-glass");
    let backdrop = |element| browser.get_computed_style(element)?.unwrap().get_property_value("backdrop-filter");
    assert!(backdrop(&host)?.contains("blur("));
    assert!(backdrop(&scoped)?.contains("blur("));
    let background = |element| browser.get_computed_style(element)?.unwrap().get_property_value("background-color");
    assert_ne!(background(&host)?, background(&scoped)?);
    let local_tint = background(&scoped)?;

    let direct = element(&surface, "direct-glass");
    assert!(backdrop(&direct)?.contains("blur("));
    assert!(browser.get_computed_style(&direct)?.unwrap().get_property_value("background-image")?.contains("linear-gradient"));
    let delta = tree.set_system_preferences(&SystemPreferences { reduced_transparency: true, glass_opacity: 0.25, ..Default::default() });
    settle(&mut engine, &mut tree, delta);
    let [r, g, b, _] = theme.get(ColorToken::Elevated).to_rgba8().to_u8_array();
    for panel in [&host, &scoped, &direct] {
        let css = browser.get_computed_style(panel)?.unwrap();
        assert_eq!(css.get_property_value("backdrop-filter")?, "none");
        assert_eq!(css.get_property_value("background-image")?, "none");
        let expected = if panel == &direct { "rgb(255, 255, 255)".into() } else { format!("rgb({r}, {g}, {b})") };
        assert_eq!(background(panel)?, expected);
    }

    let delta = tree.set_system_preferences(&SystemPreferences { glass_opacity: 0.999, ..Default::default() });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(backdrop(&host)?, "none");
    assert!(backdrop(&scoped)?.contains("blur("));
    assert_eq!(background(&scoped)?, local_tint);

    let [r, g, b, _] = theme.get(ColorToken::Elevated).to_rgba8().to_u8_array();
    let opaque = theme.override_with(|theme| theme.set_glass_opacity(1.0));
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(receipt.node(panels[1]).unwrap()), NodeChange::Theme(Some(Box::new(opaque))));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!(backdrop(&scoped)?, "none");
    assert_eq!(background(&scoped)?, format!("rgb({r}, {g}, {b})"));
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_direction() -> Result<(), JsValue> {
    use octara_core::model::window::SystemPreferences;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 1], 8), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(row, NodeChange::TestId(Some("physical-row".into())));
    tx.change(row, style([StyleProp::Width(180.into())]));
    tx.place(tree.node_ref(tree.root()), 0, row);
    for (index, name) in ["first-label", "second-label"].into_iter().enumerate() {
        let label = tx.create(NodeSpec::new(NodeContent::Text("View 42".into())));
        tx.change(label, NodeChange::TestId(Some(name.into())));
        tx.change(label, style([StyleProp::Width(90.into()), StyleProp::PaddingStart(11.into())]));
        tx.place(row, index, label);
    }
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    let container = receipt.node(row).unwrap();
    delta.merge(created);
    settle(&mut engine, &mut tree, delta);
    let row = element(&surface, "physical-row");
    let first = element(&surface, "first-label");
    let second = element(&surface, "second-label");
    let before = [first.get_bounding_client_rect().left(), second.get_bounding_client_rect().left()];
    assert!(before[0] < before[1]);
    assert_eq!(first.get_attribute("dir").as_deref(), Some("ltr"));
    let prefs = SystemPreferences { locale: "ar".into(), text_scale: 1.5, ..SystemPreferences::default() };
    let delta = tree.set_system_preferences(&prefs);
    settle(&mut engine, &mut tree, delta);
    assert_eq!(row.get_attribute("dir").as_deref(), Some("rtl"));
    assert_eq!(first.get_attribute("dir").as_deref(), Some("rtl"));
    assert_eq!([first.get_bounding_client_rect().left(), second.get_bounding_client_rect().left()], before);
    let computed = browser.get_computed_style(&first)?.unwrap();
    assert_eq!(computed.get_property_value("direction")?, "rtl");
    assert_eq!(computed.get_property_value("padding-left")?, "0px");
    assert_eq!(computed.get_property_value("padding-right")?, "11px");
    assert_eq!(computed.get_property_value("font-size")?, "19.5px");
    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(container),
        style([StyleProp::Display(Display::Grid), StyleProp::Width(180.into()), StyleProp::GridColumns(2)]),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!([first.get_bounding_client_rect().left(), second.get_bounding_client_rect().left()], before);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub async fn run_dom_text_scale() -> Result<(), JsValue> {
    use octara::prelude::text;
    use octara_host_web::WebApp;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let body = document.body().unwrap();
    let root = document.document_element().unwrap().dyn_into::<HtmlElement>()?;
    let original_style = root.get_attribute("style");
    root.style().set_property("font-size", "16px")?;
    let sheet = document.create_element("style")?;
    document.query_selector("head")?.unwrap().append_child(&sheet)?;
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    body.append_child(&surface)?;
    let body_children = body.child_element_count();
    let app = WebApp::mount(surface.clone(), |_| text("Scaled label").test_id("host-text-scale"))?;
    let label = element(&surface, "host-text-scale");
    let font_size = || browser.get_computed_style(&label)?.unwrap().get_property_value("font-size");
    let next_frame = || {
        JsFuture::from(Promise::new(&mut |resolve, reject| {
            if let Err(error) = browser.request_animation_frame(&resolve) {
                reject.call1(&JsValue::UNDEFINED, &error).unwrap();
            }
        }))
    };
    for _ in 0..3 {
        next_frame().await?;
    }
    assert_eq!(font_size()?, "13px");
    let viewport = app.viewport();
    let wait_for_font = async |expected| {
        for _ in 0..12 {
            if font_size()? == expected {
                break;
            }
            next_frame().await?;
        }
        assert_eq!(font_size()?, expected);
        assert_eq!(app.viewport(), viewport);
        Ok::<(), JsValue>(())
    };

    root.style().set_property("font-size", "20px")?;
    wait_for_font("16.25px").await?;
    sheet.set_text_content(Some(":root { font-size: 24px !important; }"));
    wait_for_font("19.5px").await?;

    drop(app);
    assert_eq!(body.child_element_count(), body_children);
    surface.remove();
    sheet.remove();
    match original_style {
        Some(style) => root.set_attribute("style", &style)?,
        None => root.remove_attribute("style")?,
    }
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_measurements(clear_counts: &Function, reads: &Function) -> Result<(), JsValue> {
    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 9], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let mut ports = Vec::new();
    let mut contents = Vec::new();
    for (index, name) in ["changed-port", "unrelated-port"].into_iter().enumerate() {
        let port = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(port, NodeChange::TestId(Some(name.into())));
        tx.change(
            port,
            style([
                StyleProp::OverflowY(Overflow::Scroll),
                StyleProp::Direction(FlexDirection::Column),
                StyleProp::Width(Length::Px(170.0)),
                StyleProp::Height(Length::Px(70.0)),
            ]),
        );
        tx.place(root, index, port);
        let text = tx.create(NodeSpec::new(NodeContent::Text("scope".into())));
        let text_id = if index == 0 { "edited-text" } else { "unrelated-text" };
        tx.change(text, NodeChange::TestId(Some(text_id.into())));
        tx.place(port, 0, text);
        let filler = tx.create(NodeSpec::new(NodeContent::Box));
        let filler_id = if index == 0 { "untouched-row" } else { "unrelated-row" };
        tx.change(filler, NodeChange::TestId(Some(filler_id.into())));
        tx.change(filler, style([StyleProp::Height(Length::Px(140.0)), StyleProp::Shrink(0.0)]));
        tx.place(port, 1, filler);
        ports.push(port);
        contents.push((text, filler));
    }
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(ports[0]).unwrap();
    let port_ref = tree.node_ref(port);
    let (text, filler) = contents[0];
    let text_ref = tree.node_ref(receipt.node(text).unwrap());
    let filler_ref = tree.node_ref(receipt.node(filler).unwrap());
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);
    let port_element = element(&surface, "changed-port");
    let read_count = |id: &str| reads.call1(&JsValue::UNDEFINED, &id.into()).unwrap().as_f64().unwrap() as u32;
    let check_counts = |name| {
        // Three measured nodes and the surface origin.
        assert_eq!(read_count(""), 4);
        assert_eq!(read_count(name), 1);
        assert_eq!(read_count("changed-port"), 1);
        for id in ["untouched-row", "unrelated-port", "unrelated-text", "unrelated-row"] {
            assert_eq!(read_count(id), 0, "unexpectedly measured {id} during {name}");
        }
    };

    let mut tx = tree.transaction();
    tx.change(text_ref, NodeChange::Text("edited scope".into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    clear_counts.call0(&JsValue::UNDEFINED)?;
    settle(&mut engine, &mut tree, delta);
    check_counts("edited-text");

    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Text("inserted".into())));
    tx.change(node, NodeChange::TestId(Some("inserted-row".into())));
    tx.place(port_ref, 1, node);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    clear_counts.call0(&JsValue::UNDEFINED)?;
    settle(&mut engine, &mut tree, delta);
    check_counts("inserted-row");
    assert_eq!(read_count("edited-text"), 0);

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll { node: port, update: ScrollUpdate::Request { target: Vec2::new(0.0, 65.0) } });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(port_element.scroll_top() as f32, 65.0);
    let mut tx = tree.transaction();
    tx.change(filler_ref, style([StyleProp::Height(Length::Px(1.0)), StyleProp::Shrink(0.0)]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert!((port_element.scroll_top() as f32) < 65.0);
    engine.rollback();
    assert_eq!(port_element.scroll_top() as f32, 65.0);
    drop(engine);
    surface.remove();
    Ok(())
}
