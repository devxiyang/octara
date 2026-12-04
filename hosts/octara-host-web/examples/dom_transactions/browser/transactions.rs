//! Atomic DOM projection, editor rollback, and keyed reordering.

use super::{VIEWPORT, drawing, element, pixel_at, settle, style};
use js_sys::{Function, Reflect};
use octara::runtime::engine::HostEngine;
use octara::tree::editor::EditorSlot;
use octara::tree::tables::SemanticsSlot;
use octara::tree::transaction::OverlaySpec;
use octara::tree::{NodeChange, NodeContent, NodeId, NodeSpec, Retirement, RuntimeOp, ScrollUpdate, Tree, TreeDelta, TreeId};
use octara_core::model::geometry::{Placement, Point, Rect, Vec2};
use octara_core::model::paint::{Icon, Image, NodeIcon, ObjectFit, Path};
use octara_core::model::semantics::Relations;
use octara_core::model::style::{FlexDirection, Length, Overflow, StyleProp};
use octara_core::model::text::{InputTraits, KeyboardType, TextContentType};
use octara_core::model::theme::Theme;
use octara_host_web::{DomEngine, MeasureMode};
use std::sync::Arc;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::{HtmlElement, HtmlInputElement};

#[wasm_bindgen]
pub fn run_dom_transactions(force_fallback: bool) -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|panic| {
        let document = web_sys::window().unwrap().document().unwrap();
        document.body().unwrap().set_attribute("data-panic", &panic.to_string()).unwrap();
    }));
    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;margin:20px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let root_proto = js_sys::Object::get_prototype_of(&surface);
    let move_before = Reflect::get(&root_proto, &"moveBefore".into())?;
    if force_fallback {
        Reflect::set(&root_proto, &"moveBefore".into(), &JsValue::UNDEFINED)?;
    }

    let mut tree = Tree::new(TreeId::new([4, 7], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let left = tx.create(NodeSpec::new(NodeContent::Box));
    let right = tx.create(NodeSpec::new(NodeContent::Box));
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("a界😀z")))));
    let text = tx.create(NodeSpec::new(NodeContent::Text("initial".into())));
    let scroll = tx.create(NodeSpec::new(NodeContent::Box));
    let tall = tx.create(NodeSpec::new(NodeContent::Box));
    let overlay = tx.create(NodeSpec::new(NodeContent::Box));
    let image = Image::rgba(1, 1, [100, 30, 20, 255]);
    let picture = tx.create(NodeSpec::new(NodeContent::Image { image: image.clone(), fit: ObjectFit::Contain }));
    let drawing_node = tx.create(NodeSpec::new(NodeContent::Canvas(drawing(0x336699))));
    let icon = NodeIcon::new(&Icon::path(Path::rect(Rect::new(0.0, 0.0, 20.0, 20.0))), None);
    let icon_node = tx.create(NodeSpec::new(NodeContent::Icon(Arc::new(icon))));
    let id = |value: &'static str| NodeChange::TestId(Some(value.into()));
    for (index, parent, child) in [(0, left, editor), (1, left, text), (2, left, scroll), (0, right, picture), (0, scroll, tall)] {
        tx.place(parent, index, child);
    }
    tx.place(right, 1, drawing_node);
    tx.place(right, 2, icon_node);
    tx.place(tree.node_ref(tree.root()), 0, left);
    tx.place(tree.node_ref(tree.root()), 1, right);
    tx.place(tree.node_ref(tree.overlay_root()), 0, overlay);
    tx.change(left, id("left"));
    tx.change(right, id("right"));
    tx.change(editor, id("editor"));
    tx.change(
        editor,
        NodeChange::Semantics(Box::new(SemanticsSlot {
            relations: Relations { labelled_by: Some("text".into()), ..Default::default() },
            ..Default::default()
        })),
    );
    tx.change(text, id("text"));
    tx.change(scroll, id("scroll"));
    tx.change(picture, id("image"));
    tx.change(drawing_node, id("drawing"));
    tx.change(drawing_node, style([StyleProp::Width(Length::Px(40.0)), StyleProp::Height(Length::Px(30.0))]));
    tx.change(icon_node, id("icon"));
    tx.change(left, style([StyleProp::Width(Length::Px(170.0)), StyleProp::Direction(FlexDirection::Column)]));
    tx.change(right, style([StyleProp::Direction(FlexDirection::Column)]));
    tx.change(
        editor,
        style([
            StyleProp::Width(Length::Px(120.0)),
            StyleProp::Height(Length::Px(30.0)),
            StyleProp::PaddingLeft(Length::Px(3.0)),
            StyleProp::BorderTop(Length::Px(1.0)),
            StyleProp::BorderRight(Length::Px(2.0)),
            StyleProp::BorderBottom(Length::Px(3.0)),
            StyleProp::BorderLeft(Length::Px(4.0)),
            StyleProp::RingWidth(Length::Px(2.0)),
            StyleProp::RingOffset(Length::Px(3.0)),
        ]),
    );
    tx.change(
        scroll,
        style([
            StyleProp::Width(Length::Px(100.0)),
            StyleProp::Height(Length::Px(40.0)),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowY(Overflow::Scroll),
        ]),
    );
    tx.change(tall, style([StyleProp::Height(Length::Px(240.0)), StyleProp::Shrink(0.0)]));
    tx.change(overlay, style([StyleProp::Width(Length::Px(40.0)), StyleProp::Height(Length::Px(40.0))]));
    tx.change(
        overlay,
        NodeChange::Overlay(OverlaySpec {
            target: Some((octara_core::model::overlay::AnchorTarget::Node(editor.into()), Placement::BELOW)),
            ..Default::default()
        }),
    );
    let (receipt, authored) = tree.apply(tx.finish()).unwrap();
    delta.merge(authored);
    let right = receipt.node(right).unwrap();
    let editor = receipt.node(editor).unwrap();
    let overlay = receipt.node(overlay).unwrap();
    let text = receipt.node(text).unwrap();
    let scroll = receipt.node(scroll).unwrap();
    let field = |node: NodeId| tree.node_ref(node);
    let (editor_ref, right_ref, text_ref, drawing_ref) =
        (field(editor), field(right), field(text), field(receipt.node(drawing_node).unwrap()));
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(editor), visible: true }));
    settle(&mut engine, &mut tree, delta);

    let input = element(&surface, "editor").dyn_into::<HtmlInputElement>()?;
    assert!(!input.has_attribute("inputmode"));
    assert!(!input.has_attribute("autocapitalize"));
    let label = element(&surface, "text");
    let canvas = element(&surface, "image");
    let drawing_wrapper = element(&surface, "drawing");
    let bitmap = || drawing_wrapper.query_selector("canvas").unwrap().unwrap().dyn_into::<HtmlElement>().unwrap();
    let original_bitmap = bitmap();
    assert!(element(&surface, "icon").query_selector("svg path")?.is_some());
    let left_el = element(&surface, "left");
    let right_el = element(&surface, "right");
    let scroll_el = element(&surface, "scroll");
    let mounted_rect = engine.geometry(editor).unwrap();
    assert_eq!(mounted_rect.rect.w, 120.0);
    assert_eq!(mounted_rect.padding.left, 3.0);
    assert_eq!(mounted_rect.border, [1.0, 2.0, 3.0, 4.0].into());
    assert_eq!(input.style().get_property_value("outline-width")?, "2px");
    assert_eq!(input.style().get_property_value("outline-offset")?, "3px");
    assert_eq!(engine.scroll_range(scroll).unwrap().max.y, 200.0);
    assert_eq!(tree.overlay(overlay).unwrap().placed.unwrap().y, 34.0);
    assert_eq!(engine.hit_test(&tree, Point::new(10.0, 10.0)).unwrap().hit.node(), Some(editor));
    assert_eq!(pixel_at(&canvas, 0), vec![100, 30, 20, 255]);
    assert_eq!(pixel_at(&original_bitmap, 3), vec![51, 102, 153, 255]);
    assert_eq!(input.get_attribute("aria-labelledby"), Some(label.id()));
    let delta =
        tree.apply_runtime(RuntimeOp::UpdateScroll { node: scroll, update: ScrollUpdate::Request { target: Vec2::new(0.0, 75.0) } });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(scroll_el.scroll_top() as f32, 75.0);

    input.set_selection_range_with_direction(1, 4, "backward")?;
    let selection = || (input.selection_start().unwrap(), input.selection_end().unwrap(), input.selection_direction().unwrap());
    let previous = selection();
    let mut tx = tree.transaction();
    tx.place(right_ref, 0, editor_ref);
    tx.change(
        editor_ref,
        NodeChange::EditorInputTraits(InputTraits {
            keyboard_type: KeyboardType::Number,
            content_type: TextContentType::Password,
            ..Default::default()
        }),
    );
    tx.change(text_ref, NodeChange::Text("tentative".into()));
    tx.change(drawing_ref, NodeChange::Canvas(drawing(0x993366)));
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(
        tree.apply_runtime(RuntimeOp::UpdateScroll { node: scroll, update: ScrollUpdate::Request { target: Vec2::new(0.0, 135.0) } }),
    );
    image.set(1, 1, [40, 50, 60, 255]);
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert_eq!(input.parent_element().as_ref(), Some(right_el.as_ref()));
    assert_eq!(input.get_attribute("inputmode").as_deref(), Some("numeric"));
    assert_eq!(input.get_attribute("autocomplete").as_deref(), Some("current-password"));
    assert_eq!(input.type_(), "text");
    assert_eq!(label.text_content().as_deref(), Some("tentative"));
    assert_eq!(scroll_el.scroll_top() as f32, 135.0);
    assert_eq!(pixel_at(&canvas, 0), vec![40, 50, 60, 255]);
    assert_eq!(pixel_at(&bitmap(), 3), vec![153, 51, 102, 255]);
    if !force_fallback {
        assert_eq!(document.active_element().as_ref(), Some(input.as_ref()));
        assert_eq!(selection(), previous);
    }
    engine.rollback();
    assert_eq!(document.active_element().as_ref(), Some(input.as_ref()));
    assert!(!input.has_attribute("inputmode"));
    assert!(!input.has_attribute("autocomplete"));
    assert_eq!(selection(), previous);
    assert_eq!(input.parent_element().as_ref(), Some(left_el.as_ref()));
    assert_eq!(label.text_content().as_deref(), Some("initial"));
    assert_eq!(scroll_el.scroll_top() as f32, 75.0);
    assert_eq!(pixel_at(&canvas, 0), vec![100, 30, 20, 255]);
    assert_eq!(pixel_at(&original_bitmap, 3), vec![51, 102, 153, 255]);
    assert_eq!(input.get_attribute("aria-labelledby"), Some(label.id()));
    assert!(bitmap().is_same_node(Some(&original_bitmap)));
    assert_eq!(engine.geometry(editor), Some(mounted_rect));
    settle(&mut engine, &mut tree, delta);
    assert_eq!(input.parent_element().as_ref(), Some(right_el.as_ref()));
    assert_eq!(input.get_attribute("autocomplete").as_deref(), Some("current-password"));

    let previous = selection();
    let mut tx = tree.transaction();
    tx.change(editor_ref, NodeChange::EditorInputTraits(InputTraits::default()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert!(!input.has_attribute("inputmode"));
    assert!(!input.has_attribute("autocomplete"));
    assert_eq!(selection(), previous);

    let mut tx = tree.transaction();
    tx.change(editor_ref, NodeChange::Disabled(true));
    tx.retire(text_ref, Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert!(!label.is_connected());
    assert!(element(&surface, "editor").get_attribute("aria-labelledby").is_none());
    if !force_fallback {
        assert_eq!(document.active_element().as_ref(), Some(input.as_ref()));
    }
    engine.rollback();
    assert!(!input.disabled());
    assert!(label.is_connected());
    assert_eq!(document.active_element().as_ref(), Some(input.as_ref()));

    engine.set_measure_mode(MeasureMode::VerifyFullCssom);
    let mut cssom = input.get_attribute("style").unwrap();
    cssom.push_str("width:111px;border-left-width:7px;");
    input.set_attribute("style", &cssom)?;
    engine.project(&tree, &TreeDelta::default(), VIEWPORT, 0.0).unwrap();
    let changed = engine.geometry(editor).unwrap();
    assert_eq!((changed.rect.w, changed.border.left), (111.0, 7.0));
    engine.rollback();

    verify_dom_each_reorder(&document)?;
    if force_fallback {
        Reflect::set(&root_proto, &"moveBefore".into(), &move_before)?;
    }
    drop(engine);
    surface.remove();
    Ok(())
}

fn verify_dom_each_reorder(document: &web_sys::Document) -> Result<(), JsValue> {
    use octara::prelude::*;
    use std::{cell::Cell, rc::Rc};

    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let rows = Rc::new(Cell::new(None));
    let list_handle = rows.clone();
    let app = octara_host_web::WebApp::mount(surface.clone(), move |b| {
        let list = b.list::<usize, ()>();
        list_handle.set(Some(list));
        vstack().test_id("keyed-list").child(each(list, |_, key, _| {
            vstack().test_id(format!("keyed-{key}")).child(input().value("a界😀z".to_owned()).test_id(format!("keyed-editor-{key}")))
        }))
    })?;
    let list = rows.get().unwrap();
    app.update(|w| {
        for key in 0..4 {
            w.push_row(list, key, ());
        }
    })
    .unwrap();
    app.update(|w| w.focus("keyed-editor-0")).unwrap();
    let editor = element(&surface, "keyed-editor-0").dyn_into::<HtmlInputElement>()?;
    editor.set_selection_range_with_direction(1, 4, "backward")?;
    assert_eq!(document.active_element().as_ref(), Some(editor.as_ref()));

    let parent = element(&surface, "keyed-list");
    let moves = Function::new_with_args(
        "parent",
        "const observer = new MutationObserver(() => {});
             observer.observe(parent, { childList: true });
             return () => {
                 const added = observer.takeRecords().flatMap(record => [...record.addedNodes]);
                 observer.disconnect();
                 return added.map(node => node.getAttribute('data-octara-id')).join(',');
             };",
    )
    .call1(&JsValue::UNDEFINED, &parent)?
    .dyn_into::<Function>()?;
    app.update(|w| w.move_row(list, &0, 3)).unwrap();
    assert_eq!(moves.call0(&JsValue::UNDEFINED)?.as_string().as_deref(), Some("keyed-0"));
    let last = parent.last_element_child().unwrap();
    assert!(last.is_same_node(Some(&element(&surface, "keyed-0"))));
    assert_eq!(document.active_element().as_ref(), Some(editor.as_ref()));
    assert_eq!(editor.selection_start()?, Some(1));
    assert_eq!(editor.selection_end()?, Some(4));
    assert_eq!(editor.selection_direction()?.as_deref(), Some("backward"));
    drop(app);
    surface.remove();
    Ok(())
}
