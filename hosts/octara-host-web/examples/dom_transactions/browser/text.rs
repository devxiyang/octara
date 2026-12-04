//! Rich and inline text, selection, editor anchors, and reveal.

use super::{drawing, element, settle, style};
use js_sys::Function;
use octara::runtime::engine::HostEngine;
use octara::tree::editor::EditorSlot;
use octara::tree::transaction::OverlaySpec;
use octara::tree::{NodeChange, NodeContent, NodeFlags, NodeSpec, RuntimeOp, Tree, TreeDelta, TreeId};
use octara_core::model::geometry::{Placement, Size};
use octara_core::model::style::StyleProp;
use octara_core::model::theme::Theme;
use octara_host_web::DomEngine;
use std::sync::Arc;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::{HtmlElement, HtmlInputElement};

#[wasm_bindgen]
pub fn run_dom_rich_pills() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| {
        text(
            rich()
                .text("Before ")
                .link_span(
                    "pill",
                    "#pill",
                    Span {
                        background: Some(rgb(0xf0f0f0).into()),
                        border_color: Some(rgb(0x284572).into()),
                        radius: Some(4.0),
                        padding_x: Some(5.0),
                        ..Default::default()
                    }
                    .padding_y(2.0),
                )
                .text(" after"),
        )
        .align(octara::Align::Center)
        .italic(true)
        .underline(true)
        .strike(true)
        .letter_spacing(1.5)
        .monospaced_digits(true)
        .min_height(64.0)
        .test_id("rich-pill")
    })?;
    let label = element(&surface, "rich-pill");
    assert_eq!(label.text_content().as_deref(), Some("Before pill after"));
    let label_style = browser.get_computed_style(&label)?.unwrap();
    assert_eq!(label_style.get_property_value("font-style")?, "italic");
    assert_eq!(label_style.get_property_value("text-decoration-line")?, "underline line-through");
    assert_eq!(label_style.get_property_value("letter-spacing")?, "1.5px");
    assert_eq!(label_style.get_property_value("font-variant-numeric")?, "tabular-nums");
    let span = label.query_selector("a > span")?.expect("an inline span inside the link");
    let style = browser.get_computed_style(&span)?.unwrap();
    assert_eq!(style.get_property_value("display")?, "inline");
    assert_eq!(style.get_property_value("border-top-left-radius")?, "4px");
    assert_eq!(style.get_property_value("padding-inline-start")?, "5px");
    assert_eq!(style.get_property_value("padding-inline-end")?, "5px");
    assert_eq!(style.get_property_value("padding-block-start")?, "2px");
    assert_eq!(style.get_property_value("padding-block-end")?, "2px");
    assert_eq!(style.get_property_value("box-decoration-break")?, "clone");
    assert_eq!(style.get_property_value("border-top-width")?, "1px");
    assert_eq!(style.get_property_value("border-top-style")?, "solid");
    assert_eq!(style.get_property_value("border-top-color")?, "rgb(40, 69, 114)");
    assert_eq!(style.get_property_value("background-color")?, "rgb(240, 240, 240)");
    let range = document.create_range()?;
    range.select_node_contents(&span)?;
    assert!((span.get_bounding_client_rect().width() - range.get_bounding_client_rect().width() - 12.0).abs() < 0.1);
    let label = label.get_bounding_client_rect();
    let glyphs = range.get_bounding_client_rect();
    assert!((glyphs.y() + glyphs.height() / 2.0 - label.y() - label.height() / 2.0).abs() < 2.0);
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_inline_pills() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_core::model::text::{InlinePill, PillStyle};
    use octara_core::model::theme::ColorToken;
    use octara_host_web::WebApp;
    use web_sys::{ClipboardEvent, Event};

    const LABEL: &str = "Wïffi  漢";
    const SOURCE: &str = "源🙂";
    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let body = document.body().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    body.append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| {
        let style = PillStyle {
            size: 20.0,
            weight: 650,
            color: Some(ColorToken::Accent.into()),
            background: Some(ColorToken::Surface.into()),
            border_color: Some(ColorToken::Border.into()),
            radius: 9.0,
            padding_x: 6.0,
            padding_y: 3.0,
            gap: 5.0,
        };
        let icon = NodeIcon::new(&Icon::path(Path::rect(Rect::new(0.0, 0.0, 20.0, 10.0))), None);
        let link_start = LABEL.len() + 1;
        let linked = InlinePill { icon: Some(icon.clone()), label: LABEL.into(), style };
        let label_only = InlinePill { icon: None, label: " \r\n ".into(), style };
        let icon_only = InlinePill { icon: Some(icon), label: "".into(), style };
        vstack()
            .test_id("pill-region")
            .selectable(true)
            .color_scheme(ColorScheme::Light)
            .theme(|theme| {
                theme.set_color(ColorToken::Accent, rgb(0x152637));
                theme.set_color(ColorToken::Surface, rgb(0xdce9fa));
                theme.set_color(ColorToken::Border, rgb(0x596a7b));
            })
            .child(
                text(
                    rich()
                        .span(LABEL, Span { size: Some(style.size), weight: Some(style.weight), ..Default::default() })
                        .text(" ")
                        .link(SOURCE, "#inline-pill")
                        .text(" tail")
                        .attachment(linked.attachment(link_start..link_start + SOURCE.len())),
                )
                .line_height(LineHeight::Len(logical_pixels(48.0)))
                .test_id("linked-pill"),
            )
            .child(
                text(rich().text("ab").attachment(label_only.attachment(0..1)).attachment(icon_only.attachment(1..2)))
                    .test_id("other-pills"),
            )
    })?;
    let owner = element(&surface, "linked-pill");
    let link = owner.query_selector("a")?.expect("link wrapper");
    let pill = link.query_selector(":scope > span[data-octara-pill]")?.expect("a single linked capsule");
    let label = pill.query_selector("span")?.expect("pill label");
    let icon = pill.query_selector("svg")?.expect("pill icon");
    assert_eq!(link.get_attribute("href").as_deref(), Some("#inline-pill"));
    assert_eq!(pill.get_attribute("data-octara-inline-source").as_deref(), Some(SOURCE));
    assert_eq!(pill.get_attribute("aria-label").as_deref(), Some(SOURCE));
    assert_eq!(icon.get_attribute("aria-hidden").as_deref(), Some("true"));
    assert_eq!(label.text_content().as_deref(), Some(LABEL));
    let style = browser.get_computed_style(&pill)?.unwrap();
    assert_eq!(style.get_property_value("display")?, "inline-flex");
    assert_eq!(style.get_property_value("font-size")?, "20px");
    assert_eq!(style.get_property_value("font-weight")?, "650");
    assert_eq!(style.get_property_value("line-height")?, "normal");
    assert_eq!(style.get_property_value("color")?, "rgb(21, 38, 55)");
    assert_eq!(style.get_property_value("background-color")?, "rgb(220, 233, 250)");
    assert_eq!(style.get_property_value("border-top-left-radius")?, "9px");
    let border = style.get_property_value("box-shadow")?;
    assert!(border.contains("inset") && border.contains("rgb(89, 106, 123)"));

    let rect = pill.get_bounding_client_rect();
    let text_rect = label.get_bounding_client_rect();
    assert!(text_rect.height() < 48.0);
    let icon = icon.get_bounding_client_rect();
    let close = |actual: f64, expected: f64| assert!((actual - expected).abs() < 0.1, "{actual} ≠ {expected}");
    close(icon.width(), 20.0);
    close(icon.height(), 20.0);
    close(rect.width(), 6.0 + icon.width() + 5.0 + text_rect.width() + 6.0);
    close(rect.height(), icon.height().max(text_rect.height()) + 6.0);
    close(icon.left(), rect.left() + 6.0);
    close(text_rect.left(), icon.right() + 5.0);
    close(icon.top() + icon.height() * 0.5, rect.top() + rect.height() * 0.5);
    close(text_rect.top() + text_rect.height() * 0.5, rect.top() + rect.height() * 0.5);

    let range = document.create_range()?;
    let reference = owner.first_element_child().expect("unboxed reference text");
    range.select_node_contents(&reference)?;
    let reference_text = reference.first_child().expect("reference glyphs");
    let reference = range.get_bounding_client_rect();
    range.select_node_contents(&label)?;
    let glyphs = range.get_bounding_client_rect();
    close(text_rect.width(), glyphs.width());
    close(glyphs.top(), reference.top());
    close(glyphs.width(), reference.width());

    let other = element(&surface, "other-pills");
    let label_only = other.query_selector("[data-octara-inline-source=a]")?.expect("label-only pill");
    let spaces = label_only.query_selector("span")?.expect("whitespace label");
    assert_eq!(spaces.text_content().as_deref(), Some("   "));
    let width = spaces.get_bounding_client_rect().width();
    assert!(width > 0.0);
    close(label_only.get_bounding_client_rect().width(), width + 12.0);
    let icon_only = other.query_selector("[data-octara-inline-source=b]")?.expect("icon-only pill");
    assert_eq!(icon_only.child_nodes().length(), 1);
    close(icon_only.get_bounding_client_rect().width(), 32.0);
    close(icon_only.get_bounding_client_rect().height(), 26.0);

    let selection = document.get_selection()?.unwrap();
    let glyphs = label.first_child().expect("selectable glyphs");
    selection.set_base_and_extent(&glyphs, LABEL.encode_utf16().count() as u32, &glyphs, 0)?;
    document.dispatch_event(&Event::new("selectionchange")?)?;
    app.with_app(|inner| {
        let tree = inner.runtime().window(app.window_id()).unwrap().tree();
        let region = tree.test_ids("pill-region")[0];
        assert_eq!(tree.selected_text(region).as_deref(), Some(SOURCE));
    })
    .unwrap();
    let copy = Function::new_no_args("return new ClipboardEvent('copy', {clipboardData:new DataTransfer(),bubbles:true,cancelable:true});");
    let check_copy = |expected: &str| -> Result<(), JsValue> {
        let event = copy.call0(&JsValue::UNDEFINED)?.dyn_into::<ClipboardEvent>()?;
        assert!(!body.dispatch_event(&event)?);
        assert_eq!(event.clipboard_data().unwrap().get_data("text/plain")?, expected);
        Ok(())
    };
    check_copy(SOURCE)?;
    for (anchor, focus) in [(1, 4), (4, 1)] {
        selection.set_base_and_extent(&glyphs, anchor, &glyphs, focus)?;
        document.dispatch_event(&Event::new("selectionchange")?)?;
        app.with_app(|inner| {
            let tree = inner.runtime().window(app.window_id()).unwrap().tree();
            let region = tree.test_ids("pill-region")[0];
            let [start, end] = tree.doc_selection(region).unwrap();
            assert_eq!(start.1 > end.1, anchor > focus);
            assert_eq!(tree.selected_text(region).as_deref(), Some(SOURCE));
        })
        .unwrap();
        check_copy(SOURCE)?;
    }
    selection.set_base_and_extent(&glyphs, 0, &spaces.first_child().expect("spaces"), 3)?;
    check_copy(&format!("{SOURCE} tail\na"))?;
    selection.set_base_and_extent(&reference_text, 0, &reference_text, 3)?;
    let ordinary = copy.call0(&JsValue::UNDEFINED)?.dyn_into::<ClipboardEvent>()?;
    assert!(body.dispatch_event(&ordinary)?);
    selection.remove_all_ranges()?;
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_text_selection() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use web_sys::{ClipboardEvent, Event};

    let document = web_sys::window().unwrap().document().unwrap();
    let body = document.body().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    body.append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| {
        vstack().child(text("Outside")).child(
            vstack()
                .selectable(true)
                .test_id("selection-region")
                .copy_selection_with(|_, ranges| {
                    (ranges.len() == 2 && ranges.iter().all(|text| text.whole)).then(|| "# First café\n\nSecond **日本**".into())
                })
                .child(text("First café").test_id("selection-start"))
                .child(
                    text(rich().text("Second ").link("日本", "#japan").attachment(InlineAttachment {
                        range: 7..13,
                        size: Size::default(),
                        align: InlineAlign::Baseline,
                        baseline: None,
                        content: InlineContent::Spacer { width: 16.0 },
                    }))
                    .test_id("selection-end"),
                ),
        )
    })?;
    let last = element(&surface, "selection-end");
    let selection = document.get_selection()?.unwrap();
    selection.set_base_and_extent(&last, 0, &last, 0)?;

    let pointer = Function::new_with_args(
        "name,target",
        "const r = target.getBoundingClientRect(); return new PointerEvent(name,
            {bubbles:true,cancelable:true,clientX:r.x+4,clientY:r.y+4,pointerId:1,pointerType:'mouse',isPrimary:true});",
    );
    for name in ["pointerdown", "pointerup"] {
        let event = pointer.call2(&JsValue::UNDEFINED, &name.into(), last.as_ref())?.dyn_into::<Event>()?;
        assert!(last.dispatch_event(&event)?);
    }
    assert!(selection.is_collapsed());
    let key = Function::new_no_args("return new KeyboardEvent('keydown', {key:'a',ctrlKey:true,bubbles:true,cancelable:true});");
    let event = key.call0(&JsValue::UNDEFINED)?.dyn_into::<Event>()?;
    assert!(!body.dispatch_event(&event)?);
    let contents = selection.get_range_at(0)?.clone_contents()?;
    assert_eq!(contents.text_content().as_deref(), Some("First caféSecond "));
    let object = last.query_selector("a > [data-octara-inline-source]")?.expect("inline object inside link");
    assert_eq!(object.get_attribute("aria-label").as_deref(), Some("日本"));
    document.dispatch_event(&Event::new("selectionchange")?)?;

    let copy = Function::new_no_args("return new ClipboardEvent('copy', {clipboardData:new DataTransfer(),bubbles:true,cancelable:true});");
    let event = copy.call0(&JsValue::UNDEFINED)?.dyn_into::<ClipboardEvent>()?;
    assert!(!body.dispatch_event(&event)?);
    assert_eq!(event.clipboard_data().unwrap().get_data("text/plain")?, "# First café\n\nSecond **日本**");
    app.with_app(|inner| {
        let tree = inner.runtime().window(app.window_id()).unwrap().tree();
        let region = tree.test_ids("selection-region")[0];
        assert_eq!(tree.selected_text(region).as_deref(), Some("First café\nSecond 日本"));
    })
    .unwrap();
    selection.remove_all_ranges()?;
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_inline_editor() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use web_sys::Event;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |build| {
        let value = build.signal("A @β Z".to_owned());
        input()
            .bind_value(value)
            .test_id("inline-editor")
            .keyboard_type(KeyboardType::Email)
            .return_key(ReturnKeyType::Send)
            .content_type(TextContentType::Email)
            .autocapitalize(AutoCapitalize::Sentences)
            .autocorrect(false)
            .rich_text(EditorRichText {
                attachments: Arc::from([InlineAttachment {
                    range: 2..5,
                    size: Size::new(24.0, 14.0),
                    align: InlineAlign::CapHeightCenter,
                    baseline: None,
                    content: InlineContent::Vector { ops: drawing(0x397bd6) },
                }]),
                atoms: Arc::from([AtomicRange { range: 2..5, kind: "mention".into() }]),
                ..Default::default()
            })
    })?;
    let assert_input_traits = |editor: &HtmlElement| {
        for (name, value) in [
            ("inputmode", "email"),
            ("enterkeyhint", "send"),
            ("autocapitalize", "sentences"),
            ("autocorrect", "off"),
            ("autocomplete", "email"),
        ] {
            assert_eq!(editor.get_attribute(name).as_deref(), Some(value));
        }
    };
    let editor = element(&surface, "inline-editor");
    assert_input_traits(&editor);
    assert_eq!(editor.get_attribute("contenteditable").as_deref(), Some("true"));
    let object = editor.query_selector("[data-octara-inline-source]")?.expect("inline object");
    assert_eq!(object.get_attribute("aria-label").as_deref(), Some("@β"));
    editor.focus()?;
    let selection = document.get_selection()?.unwrap();
    let end = editor.child_nodes().length();
    selection.set_base_and_extent(&editor, end, &editor, end)?;
    let paste =
        Function::new_no_args("return new InputEvent('beforeinput', {inputType:'insertFromPaste',data:'!',bubbles:true,cancelable:true});");
    let event = paste.call0(&JsValue::UNDEFINED)?.dyn_into::<Event>()?;
    assert!(!editor.dispatch_event(&event)?);

    selection.set_base_and_extent(&editor, 2, &editor, 2)?;
    let delete =
        Function::new_no_args("return new InputEvent('beforeinput', {inputType:'deleteContentBackward',bubbles:true,cancelable:true});");
    let event = delete.call0(&JsValue::UNDEFINED)?.dyn_into::<Event>()?;
    assert!(!editor.dispatch_event(&event)?);
    let plain = element(&surface, "inline-editor").dyn_into::<HtmlInputElement>()?;
    assert_input_traits(&plain);
    assert_eq!(plain.value(), "A  Z!");
    assert_eq!(document.active_element().as_ref(), Some(plain.as_ref()));

    let undo = Function::new_no_args("return new KeyboardEvent('keydown',{key:'z',ctrlKey:true,bubbles:true,cancelable:true});");
    let event = undo.call0(&JsValue::UNDEFINED)?.dyn_into::<Event>()?;
    assert!(!plain.dispatch_event(&event)?);
    let restored = element(&surface, "inline-editor");
    assert_input_traits(&restored);
    assert_eq!(restored.get_attribute("contenteditable").as_deref(), Some("true"));
    assert!(restored.query_selector("[data-octara-inline-source]")?.is_some());
    assert_eq!(restored.text_content().as_deref(), Some("A  Z!"));
    assert_eq!(document.active_element().as_ref(), Some(restored.as_ref()));
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_text_anchors() -> Result<(), JsValue> {
    use octara::tree::editor::{EditorAction, EditorRichText, EditorSession};
    use octara_core::model::input::EditorEvent;
    use octara_core::model::overlay::AnchorTarget;
    use octara_core::model::text::{InlineAlign, InlineAttachment, InlineContent};

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 2], 1), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("a😀z")))));
    let label = tx.create(NodeSpec::new(NodeContent::Text("selected text".into())));
    tx.change(editor, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(editor, style([StyleProp::Width(180.into()), StyleProp::Height(32.into())]));
    tx.change(label, NodeChange::Flags(NodeFlags::SELECT_REGION));
    tx.change(label, NodeChange::TestId(Some("anchor-label".into())));
    tx.place(tree.node_ref(tree.root()), 0, editor);
    tx.place(tree.node_ref(tree.root()), 1, label);
    let overlays =
        [AnchorTarget::EditorCaret(editor.into()), AnchorTarget::TextSelection(editor.into()), AnchorTarget::TextSelection(label.into())]
            .map(|target| {
                let overlay = tx.create(NodeSpec::new(NodeContent::Box));
                tx.change(overlay, style([StyleProp::Width(20.into()), StyleProp::Height(12.into())]));
                tx.change(overlay, NodeChange::Overlay(OverlaySpec { target: Some((target, Placement::BELOW)), ..Default::default() }));
                tx.place(tree.node_ref(tree.overlay_root()), 0, overlay);
                overlay
            });
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let editor = receipt.node(editor).unwrap();
    let label = receipt.node(label).unwrap();
    let [caret, selected, document_selected] = overlays.map(|overlay| receipt.node(overlay).unwrap());
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(editor), visible: false }));

    let select = |tree: &mut Tree, selection| {
        let session = EditorSession::active(tree).unwrap();
        let event = EditorEvent::Select { session: session.id(), expected_rev: session.editor().document_rev(), selection };
        let EditorAction::Apply(update) = session.route(event).unwrap() else { panic!("editor selection update") };
        tree.apply_runtime(RuntimeOp::EditorApply { node: editor, update })
    };
    let placed = |tree: &Tree, node| tree.overlay(node).unwrap().placed;

    delta.merge(select(&mut tree, (0, 0)));
    settle(&mut engine, &mut tree, delta);
    let left = placed(&tree, caret).unwrap().x;
    assert!(placed(&tree, selected).is_none());
    let delta = select(&mut tree, (5, 5));
    settle(&mut engine, &mut tree, delta);
    assert!(placed(&tree, caret).unwrap().x > left + 8.0);

    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(editor),
        NodeChange::EditorRichText(Box::new(EditorRichText {
            attachments: Arc::from([InlineAttachment {
                range: 1..5,
                size: Size::default(),
                align: InlineAlign::Baseline,
                baseline: None,
                content: InlineContent::Spacer { width: 36.0 },
            }]),
            ..Default::default()
        })),
    );
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(select(&mut tree, (1, 5)));
    settle(&mut engine, &mut tree, delta);
    let caret_placement = placed(&tree, caret).unwrap();
    let selection_placement = placed(&tree, selected).unwrap();
    assert!(caret_placement.x > selection_placement.x + 30.0);

    let text = element(&surface, "anchor-label").first_child().unwrap();
    document.get_selection()?.unwrap().set_base_and_extent(&text, 0, &text, 8)?;
    let delta = tree.apply_runtime(RuntimeOp::SetDocSelection { region: label, selection: Some([(label, 0), (label, 8)]) });
    settle(&mut engine, &mut tree, delta);
    assert!(placed(&tree, document_selected).is_some());
    document.get_selection()?.unwrap().remove_all_ranges()?;
    let delta = tree.apply_runtime(RuntimeOp::SetDocSelection { region: label, selection: None });
    settle(&mut engine, &mut tree, delta);
    assert!(placed(&tree, document_selected).is_none());
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_text_reveal() -> Result<(), JsValue> {
    use octara::tree::transaction::RichText;
    use octara_core::model::motion::{TextReveal, TextRevealKind};
    use octara_core::model::text::{InlineAlign, InlineAttachment, InlineContent};

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([6, 2], 2), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
    tx.change(label, NodeChange::TestId(Some("reveal-label".into())));
    tx.change(
        label,
        NodeChange::RichText(Box::new(RichText {
            text: "A😀hidden".into(),
            attachments: vec![InlineAttachment {
                range: 1..5,
                size: Size::default(),
                align: InlineAlign::Baseline,
                baseline: None,
                content: InlineContent::Spacer { width: 12.0 },
            }],
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);
    let label = receipt.node(label).unwrap();
    let element = element(&surface, "reveal-label");
    let first = element.first_child().unwrap();
    let width = element.get_bounding_client_rect().width();
    let registry = Function::new_no_args(
        "return CSS.highlights ? Array.from(CSS.highlights).filter(([name]) => name.startsWith('octara-reveal-')).flatMap(([, value]) => Array.from(value, range => range.toString())).join('') : null;",
    );
    let highlighted = || registry.call0(&JsValue::UNDEFINED).unwrap().as_string();
    let Some(previous) = highlighted() else {
        surface.remove();
        return Ok(());
    };
    assert!(previous.is_empty());
    let reveal = TextReveal::new(TextRevealKind::Fade { duration_secs: 0.0 }, 6, false);
    let set = |tree: &mut Tree, reveal| {
        let mut tx = tree.transaction();
        tx.change(tree.node_ref(label), NodeChange::TextReveal(Some(reveal)));
        tree.apply(tx.finish()).unwrap().1
    };
    let delta = set(&mut tree, reveal);
    settle(&mut engine, &mut tree, delta);
    assert_eq!(highlighted().as_deref(), Some("idden"));
    assert_eq!(element.text_content().as_deref(), Some("Ahidden"));
    assert!(element.first_child().unwrap().is_same_node(Some(&first)));
    assert_eq!(element.get_bounding_client_rect().width(), width);
    engine.set_reduced_motion(true);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert_eq!(highlighted().as_deref(), Some(""));
    let delta = set(&mut tree, TextReveal { allow_reduced_motion: true, ..reveal });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(highlighted().as_deref(), Some("idden"));
    engine.set_reduced_motion(false);
    settle(&mut engine, &mut tree, TreeDelta::default());
    assert_eq!(highlighted().as_deref(), Some("idden"));
    let delta = set(&mut tree, TextReveal { finished: true, ..reveal });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(highlighted().as_deref(), Some(""));
    assert!(element.first_child().unwrap().is_same_node(Some(&first)));
    surface.remove();
    Ok(())
}
