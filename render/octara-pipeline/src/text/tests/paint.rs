use super::*;

#[test]
fn centers_leaf_text_and_link_geometry_inside_the_content_box() {
    use octara_core::model::style::{AlignItems, FlexDirection, JustifyContent, StyleProp};
    use octara_core::tree::NodeChange;
    use octara_core::tree::tables::{AuthoredStyle, LinkSlot};
    use octara_core::tree::transaction::RichText;

    let mut tree = Tree::new(TreeId::new([3, 5], 4), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    let cases = [
        (FlexDirection::Row, AlignItems::Center, JustifyContent::End, 0.5),
        (FlexDirection::RowReverse, AlignItems::FlexEnd, JustifyContent::Center, 1.0),
        (FlexDirection::Column, AlignItems::Start, JustifyContent::Center, 0.5),
        (FlexDirection::ColumnReverse, AlignItems::Center, JustifyContent::FlexStart, 1.0),
        (FlexDirection::ColumnReverse, AlignItems::End, JustifyContent::FlexEnd, 0.0),
    ];
    let labels = cases.map(|(direction, align, justify, fraction)| {
        let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
        tx.change(
            label,
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [
                    StyleProp::MinHeight(64.0.into()),
                    StyleProp::PaddingTop(5.0.into()),
                    StyleProp::PaddingBottom(3.0.into()),
                    StyleProp::Direction(direction),
                    StyleProp::AlignItems(align),
                    StyleProp::Justify(justify),
                ]
                .into_iter()
                .collect(),
                ..Default::default()
            })),
        );
        tx.change(
            label,
            NodeChange::RichText(Box::new(RichText {
                text: "link".into(),
                links: vec![LinkSlot { range: 0..4, href: "#link".into() }],
                ..Default::default()
            })),
        );
        tx.place(tree.node_ref(tree.root()), 0, label);
        (label, fraction)
    });
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let viewport = WindowViewport { size: Size::new(600.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    for (label, fraction) in labels {
        let label = receipt.node(label).unwrap();
        let link = tree.children(label)[0];
        let content = layout.content_bounds(label).unwrap();
        let geometry = text.geometry(label, &layout).unwrap();
        let line_height = geometry.lines[0].rect.h;
        assert_eq!(geometry.origin.y, content.y + fraction * (content.h - line_height));
        assert_eq!(text.link_window_rects(link, &layout).collect::<Vec<_>>(), &[layout.bounds(link).unwrap()]);
        assert_eq!(text.link_window_rects(link, &layout).collect::<Vec<_>>()[0].y, geometry.origin.y);
    }
}

#[test]
fn paints_wrapped_pills_in_the_glyph_band_and_keeps_full_height_selection() {
    use octara_core::model::style::{LineHeight, StyleProp};
    use octara_core::tree::NodeChange;
    use octara_core::tree::tables::AuthoredStyle;
    use octara_core::tree::transaction::RichText;

    let mut tree = Tree::new(TreeId::new([3, 5], 5), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    let source = "abc def ghi jkl";
    let labels = [0.0, 2.0, 100.0].map(|padding| {
        let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
        tx.change(
            label,
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [StyleProp::Width(58.0.into()), StyleProp::LineHeight(LineHeight::Len(48.0.into()))].into_iter().collect(),
                ..Default::default()
            })),
        );
        tx.change(
            label,
            NodeChange::RichText(Box::new(RichText {
                text: source.into(),
                runs: vec![(
                    0..source.len(),
                    RichSpan { background: Some(ColorToken::Accent.into()), ..Default::default() }.padding_y(padding),
                )],
                ..Default::default()
            })),
        );
        tx.place(tree.node_ref(tree.root()), 0, label);
        (label, padding)
    });
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let viewport = WindowViewport { size: Size::new(350.0, 400.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    for (label, padding) in labels {
        let label = receipt.node(label).unwrap();
        let geometry = text.geometry(label, &layout).unwrap();
        assert!(geometry.lines.len() > 1);
        let local_y = geometry.origin.y - layout.bounds(label).unwrap().y;
        let items = probe(&text, &tree, label);
        let pills = items.quads.iter().copied();
        assert_eq!(pills.clone().count(), geometry.lines.len());
        for (pill, line) in pills.zip(&*geometry.lines) {
            assert_eq!(line.rect.h, 48.0);
            assert!(line.fragments.iter().all(|fragment| fragment.rect.h == line.rect.h));
            assert!(line.glyph_height < line.rect.h);
            let top = line.rect.y.max(line.glyph_top - padding);
            let bottom = line.rect.bottom().min(line.glyph_top + line.glyph_height + padding);
            assert_eq!((pill.y, pill.bottom()), (top + local_y, bottom + local_y));
        }
        let selected = geometry::range_rects(&geometry.lines, &(0..source.len()));
        assert!(selected.iter().all(|rect| rect.h == 48.0));
    }
}

#[test]
fn shapes_italic_tracking_and_tabular_digits_and_extracts_decorations() {
    let mut engine = TextEngine::new(false);
    let mut present = |value, style| {
        let paragraphs = engine.paragraphs(value, style, &[], &[], true);
        engine.present(&Document::new(paragraphs, style, Vec::new(), false), None)
    };
    let base = TextStyle::default();
    let normal = present("WWWW", base);
    let styled = present("WWWW", TextStyle { italic: true, underline: true, strike: true, letter_spacing: 2.0, ..base });
    assert!(styled.size.width > normal.size.width + 4.0);
    assert!(styled.glyphs.iter().any(|run| run.paint.skew != 0.0));
    assert_eq!(styled.decorations.len(), 2);
    assert!(styled.decorations[0].rect.y > styled.decorations[1].rect.y);
    assert!(normal.decorations.is_empty());
    assert!(normal.glyphs.iter().all(|run| run.paint.skew == 0.0));

    let plain = present("1010", base);
    let tabular = present("1010", TextStyle { tabular_nums: true, ..base });
    let widths = |text: &Presentation| text.lines[0].fragments.iter().map(|fragment| fragment.rect.w).collect::<Vec<_>>();
    assert_ne!(widths(&plain)[0], widths(&plain)[1]);
    assert_eq!(widths(&tabular), [widths(&tabular)[0]; 4]);
}

#[test]
fn projects_partially_visible_links_and_masks_editor_graphemes() {
    use octara_core::model::style::{Length, StyleProp};
    use octara_core::tree::NodeChange;
    use octara_core::tree::tables::{AuthoredStyle, EditorSlot, LinkSlot};
    use octara_core::tree::transaction::RichText;

    let mut tree = Tree::new(TreeId::new([3, 5], 3), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    let label = tx.create(NodeSpec::new(NodeContent::Text(Arc::from(""))));
    let content = "abcdef more text beyond the allocated width";
    tx.change(
        label,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(Length::Px(60.0)), StyleProp::TextWrap(Wrap::Truncate)].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.change(
        label,
        NodeChange::RichText(Box::new(RichText {
            text: content.into(),
            links: vec![LinkSlot { range: 0..6, href: "#label".into() }],
            ..Default::default()
        })),
    );
    let mut editor = EditorSlot::new("é界");
    editor.set_secure(true);
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(editor))));
    tx.place(tree.node_ref(tree.root()), 0, label);
    tx.place(tree.node_ref(tree.root()), 1, editor);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let label = receipt.node(label).unwrap();
    let editor = receipt.node(editor).unwrap();
    let link = tree.children(label)[0];
    let viewport = WindowViewport { size: Size::new(300.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(text.clipped(), vec![(label, TextClip::Ellipsis)]);
    let link_bounds = layout.bounds(link).expect("partially visible inline link geometry");
    assert_eq!(text.link_window_rects(link, &layout).collect::<Vec<_>>(), &[link_bounds]);
    assert!(link_bounds.w < 60.0);
    let geometry = text.geometry(editor, &layout).unwrap();
    let fragments = &geometry.lines[0].fragments;
    assert_eq!(fragments.iter().map(|fragment| fragment.range.clone()).collect::<Vec<_>>(), [0..2, 2..5]);
    let glyphs: Vec<_> = probe(&text, &tree, editor).runs.iter().flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id)).collect();
    assert_eq!(glyphs.len(), 2);
    assert_eq!(glyphs[0], glyphs[1]);
}

#[cfg(feature = "paint")]
#[test]
fn worker_pre_shape_reuses_exact_width_through_native_projection() {
    use crate::{NativeEngine, NativeEngineConfig};
    use octara_core::model::style::StyleProp;
    use octara_core::model::text::{InlinePill, TextShapeRequest};
    use octara_core::runtime::HostEngine;
    use octara_core::tree::NodeChange;
    use octara_core::tree::tables::AuthoredStyle;
    use octara_core::tree::transaction::RichText;

    let width = 112.0;
    let content: Arc<str> = "Alpha token beta\nGamma token delta epsilon zeta".into();
    let spans = vec![(0..5, RichSpan { mono: true, padding_x: Some(2.0), ..Default::default() })];
    let attachments: Vec<_> = content
        .match_indices("token")
        .map(|(start, token)| {
            InlinePill { icon: None, label: "badge".into(), style: Default::default() }.attachment(start..start + token.len())
        })
        .collect();
    let mut tree = Tree::new(TreeId::new([3, 5], 24), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
    tx.change(
        label,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(width.into()), StyleProp::Shrink(0.0), StyleProp::TextAlign(TextAlign::Justify)].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.change(
        label,
        NodeChange::RichText(Box::new(RichText {
            text: content.clone(),
            runs: spans.clone(),
            attachments: attachments.clone(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let label = receipt.node(label).unwrap();
    let viewport = WindowViewport { size: Size::new(300.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let request = TextShapeRequest {
        text: content,
        style: tree.text_style(label),
        spans: spans.into(),
        attachments: attachments.into(),
        mono: tree.theme_at(label).typography.mono,
        width: Some(width),
    };

    let mut cold = NativeEngine::new(NativeEngineConfig::default());
    cold.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    cold.commit(&mut tree, viewport.clone(), std::time::Duration::ZERO);
    assert!(cold.text_work().shapes_built > 0);
    assert!(cold.text_work().line_breaks > 0);

    let mut warm = NativeEngine::new(NativeEngineConfig::default());
    let worker = warm.text_pre_shaper().unwrap();
    std::thread::spawn(move || worker.pre_shape(&request)).join().unwrap();
    warm.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    warm.commit(&mut tree, viewport, std::time::Duration::ZERO);

    let work = warm.text_work();
    assert_eq!(work.shapes_built, 0);
    assert_eq!(work.line_breaks, 0);
    assert_eq!(work.shape_cache_hits, 2);
    assert_eq!(warm.layout.content_bounds(label).unwrap().w, width);
    assert_eq!(warm.text.geometry(label, &warm.layout), cold.text.geometry(label, &cold.layout));
    for index in 0..2 {
        let cached = warm.text.attachment_bounds(label, index, &warm.layout).unwrap();
        assert_eq!(Some(cached), cold.text.attachment_bounds(label, index, &cold.layout));
    }
}

#[test]
fn worker_handle_follows_font_registration_without_reusing_old_shapes() {
    use octara_core::model::text::TextShapeRequest;

    let mut engine = TextEngine::new(false);
    let worker = engine.pre_shaper();
    let mut old_job = engine.worker.shaper();
    let style = TextStyle::default();
    let data = Arc::<[u8]>::from(&include_bytes!("../../../assets/fonts/Inter-Regular.ttf")[..]);
    assert!(engine.register_font(data.into(), &[*b"Latn"]));
    assert_eq!(engine.font_generation(), 1);

    // Finish a job that acquired its font snapshot before registration.
    let mut old_work = TextWork::default();
    old_job.plain("late", style.into(), &mut old_work).at(Some(100.0), false, &mut old_work);
    assert_eq!(old_work.shapes_built, 1);
    let paragraphs = engine.paragraphs("late", style, &[], &[], true);
    assert_eq!(engine.work().shapes_built, 1);
    assert_eq!(engine.work().shape_cache_hits, 0);
    assert!(!paragraphs.is_empty());

    // The original worker handle takes a fresh snapshot for each new job.
    worker.pre_shape(&TextShapeRequest {
        text: "new generation".into(),
        style,
        spans: Arc::from([]),
        attachments: Arc::from([]),
        mono: "ui-monospace",
        width: Some(100.0),
    });
    let document = Document::new(engine.paragraphs("new generation", style, &[], &[], true), style, Vec::new(), false);
    let shown = engine.present(&document, Some(100.0));
    assert!(!shown.lines.is_empty());
    assert_eq!(engine.work().shapes_built, 1);
    assert_eq!(engine.work().shape_cache_hits, 1);
    assert_eq!(engine.work().line_breaks, 0);
}
