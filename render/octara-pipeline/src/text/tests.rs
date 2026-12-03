use super::*;
use octara_core::model::geometry::WindowViewport;
use octara_core::model::style::Direction;
use octara_core::model::text::InlineAttachment;
use octara_core::tree::{NodeContent, NodeSpec, TreeId, TxBuilder};
use parley::{FontWeight, LayoutContext, StyleProperty};

#[derive(Default)]
struct TextProbe {
    quads: Vec<Rect>,
    runs: Vec<GlyphRun>,
}

impl super::paint::TextSink for TextProbe {
    fn push_clip(&mut self, _: Rect, _: [bool; 2]) {}
    fn pop_clip(&mut self) {}
    fn box_fill(&mut self, rect: Rect, _: [f32; 4], _: Option<Color>, _: Option<Color>) {
        self.quads.push(rect);
    }
    fn path(
        &mut self,
        _: &octara_core::model::paint::Path,
        _: &octara_core::model::paint::PathStyle,
        _: octara_core::model::paint::Transform,
        _: Color,
    ) {
    }
    fn glyphs(&mut self, glyphs: GlyphRun) {
        self.runs.push(glyphs);
    }
    fn selection(&mut self, _: Option<Range<usize>>, _: Color, _: usize) {}
}

fn probe(text: &TextEngine, tree: &Tree, node: NodeId) -> TextProbe {
    let mut result = TextProbe::default();
    text.emit_text(tree, node, true, None, &mut result);
    result
}

#[cfg(all(feature = "paint", any(unix, windows)))]
#[test]
fn mapped_font_reaches_rasterization_without_copying() {
    use crate::{NativeEngine, NativeEngineConfig};

    let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Inter-Regular.ttf"));
    let mut engine = NativeEngine::new(NativeEngineConfig::default());
    engine.text = TextEngine::with_registry(Arc::new(FontRegistry::from_collection(parley::fontique::Collection::new(
        parley::fontique::CollectionOptions { shared: false, system_fonts: false },
    ))));
    // SAFETY: The repository font fixture is immutable during the test.
    unsafe { engine.register_font_file(path, &[*b"Latn"]) }.unwrap();
    let mut fonts = engine.text.shaper.registry().context();
    let inter = fonts.collection.family_by_name("Inter").unwrap();
    let address = inter.fonts()[0].load(None).unwrap().data().as_ptr();
    drop(inter);
    let style = TextStyle { family: "Inter", ..TextStyle::default() };
    let document = Document::new(engine.text.paragraphs("Hi", style, &[], &[], true), style, Vec::new(), false);
    let mut presentation = engine.text.present(&document, None);
    assert_eq!(presentation.glyphs.len(), 1);
    let run = presentation.glyphs.remove(0);
    assert!(run.glyphs.iter().all(|glyph| glyph.id != 0));
    drop(engine);
    drop(document);
    assert_eq!(run.font.data.as_ptr(), address);
    assert_eq!(run.font.data.as_ref(), std::fs::read(path).unwrap().as_slice());
}

#[test]
fn paragraph_direction_changes_alignment_and_invalidates_the_shape_cache() {
    let mut engine = TextEngine::new(false);
    let layout = |engine: &mut TextEngine, direction| {
        let style = TextStyle { direction, ..TextStyle::default() };
        let paragraphs = engine.paragraphs("ABC אבג", style, &[], &[], true);
        assert_eq!(paragraphs[0].shape.layout.is_rtl(), direction == Direction::Rtl);
        let document = Document::new(paragraphs, style, Vec::new(), false);
        engine.present(&document, Some(240.0))
    };
    let ltr = layout(&mut engine, Direction::Ltr);
    let rtl = layout(&mut engine, Direction::Rtl);
    assert!(ltr.lines[0].fragments.first().unwrap().range.start < 4);
    assert!(rtl.lines[0].fragments.first().unwrap().rtl);
    assert!(rtl.lines[0].rect.x > ltr.lines[0].rect.x);
    assert!((rtl.lines[0].rect.right() - 240.0).abs() < 0.1);
    let repeated = layout(&mut engine, Direction::Rtl);
    assert_eq!(rtl.lines, repeated.lines);
    assert_eq!(engine.work.shapes_built, 2);
}

#[test]
fn arithmetic_measurements_survive_node_recycling_and_only_present_final_width() {
    use octara_core::model::style::StyleProp;
    use octara_core::tree::tables::AuthoredStyle;
    use octara_core::tree::{NodeChange, Retirement};

    let mut tree = Tree::new(TreeId::new([3, 5], 6), Default::default());
    let label = |tx: &mut TxBuilder| {
        let label = tx.create(NodeSpec::new(NodeContent::Text("Words that wrap across several lines".into())));
        tx.change(
            label,
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [StyleProp::TextAlign(TextAlign::Justify)].into_iter().collect(),
                ..Default::default()
            })),
        );
        label
    };
    let mut tx = tree.transaction();
    let (first, second) = (label(&mut tx), label(&mut tx));
    tx.place(tree.node_ref(tree.root()), 0, first);
    tx.place(tree.node_ref(tree.root()), 1, second);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let (first, second) = (receipt.node(first).unwrap(), receipt.node(second).unwrap());
    let mut text = TextEngine::new(false);
    let widths = [None, Some(0.0), Some(48.0), Some(92.0), Some(128.0)];
    let measured = widths.map(|width| text.measure(&tree, first, None, width).unwrap());
    let cold = text.work();
    assert_eq!(cold.line_breaks, 1);
    assert!(measured[0].width > measured[4].width);
    assert!(measured[0].height < measured[4].height);

    let warm = widths.map(|width| text.measure(&tree, second, None, width).unwrap());
    assert_eq!(warm, measured);
    assert_eq!(text.work().measure_probe_hits - cold.measure_probe_hits, 5);
    assert_eq!(text.work().line_breaks, cold.line_breaks);
    let final_lines = text.node_presentation(&tree, second, 128.0).unwrap();
    assert_eq!(final_lines.size.height.ceil(), measured[4].height);
    assert_eq!(text.work().line_breaks, cold.line_breaks + 1);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(first), Retirement::Destroy);
    tx.retire(tree.node_ref(second), Retirement::Destroy);
    let (_, retired) = tree.apply(tx.finish()).unwrap();
    text.retire(&retired);
    assert!(text.documents.is_empty());
    let mut tx = tree.transaction();
    let replacement = label(&mut tx);
    tx.place(tree.node_ref(tree.root()), 0, replacement);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let replacement = receipt.node(replacement).unwrap();
    assert_ne!(replacement, second);

    let recreated = widths.map(|width| text.measure(&tree, replacement, None, width).unwrap());
    assert_eq!(recreated, measured);
    assert_eq!(text.work().shapes_built, cold.shapes_built);
    assert_eq!(text.work().measure_probe_hits - cold.measure_probe_hits, 10);
    assert_eq!(text.work().line_breaks, cold.line_breaks + 1);

    let warm = text.work();
    let mut oracle = text.fork_for_layout_check();
    assert_eq!(oracle.measure(&tree, replacement, None, widths[4]), Some(measured[4]));
    assert_eq!(oracle.work().shapes_built, 1);
    assert_eq!(oracle.work().measure_probe_hits, 1);
    assert_eq!(oracle.work().line_breaks, 1);
    assert_eq!(text.work(), warm);
}

#[test]
fn measurement_matches_mixed_direction_rich_inline_lines() {
    use octara_core::model::text::InlineAlign;

    let value = "Latin אבג tail item after\nSecond paragraph with several words";
    let span = Span {
        range: 6..12,
        brush: 1,
        family: None,
        size: Some(22.3),
        weight: Some(600),
        italic: true,
        underline: false,
        strike: false,
        inset: 6.0,
    };
    let item = value.find("item").unwrap();
    let attachments = [InlineAttachment {
        range: item..item + "item".len(),
        size: Size::default(),
        align: InlineAlign::Baseline,
        baseline: None,
        content: InlineContent::Spacer { width: 32.0 },
    }];
    let mut text = TextEngine::new(false);
    let style = TextStyle { direction: Direction::Rtl, line_height: 24.1, ..TextStyle::default() };
    let paragraphs = text.paragraphs(value, style, &[span], &attachments, true);
    let mut document = Document::new(paragraphs, style, Vec::new(), false);
    for width in [None, Some(0.0), Some(80.0), Some(115.0)] {
        let shown = text.present(&document, width);
        assert!(shown.lines.iter().flat_map(|line| line.fragments.iter()).any(|fragment| fragment.rtl));
        assert_eq!(shown.attachments[0].1.w, 32.0);
        assert_eq!(document.measure(width, usize::MAX, &mut text.shaper.wrap_scratch, &mut text.work), (shown.size, shown.lines.len()));
        let first = shown.lines[0].rect;
        assert_eq!(document.measure(width, 1, &mut text.shaper.wrap_scratch, &mut text.work), (Size::new(first.w, first.h), 1));
    }

    document.style.wrap = Wrap::None;
    // Natural-width layouts remain warm after definite-width probes.
    let unwrapped = document.measure(None, usize::MAX, &mut text.shaper.wrap_scratch, &mut text.work);
    assert_eq!(unwrapped.1, 2);
    let breaks = text.work().line_breaks;
    assert_eq!(document.measure(Some(64.0), usize::MAX, &mut text.shaper.wrap_scratch, &mut text.work), unwrapped);
    document.style.wrap = Wrap::Truncate;
    let (first, count) = document.measure(None, usize::MAX, &mut text.shaper.wrap_scratch, &mut text.work);
    assert_eq!(count, 1);
    assert_eq!(document.measure(Some(12.0), usize::MAX, &mut text.shaper.wrap_scratch, &mut text.work), (Size::new(12.0, first.height), 1));
    assert_eq!(text.work().line_breaks, breaks);
}

#[test]
fn ancestor_translation_keeps_local_text_and_links_warm() {
    use octara_core::model::style::StyleProp;
    use octara_core::tree::NodeChange;
    use octara_core::tree::tables::{AuthoredStyle, LinkSlot};
    use octara_core::tree::transaction::RichText;

    let mut tree = Tree::new(TreeId::new([3, 5], 7), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let spacer = tx.create(NodeSpec::new(NodeContent::Box));
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
    let height = |value: f32| {
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Height(value.into()), StyleProp::Shrink(0.0)].into_iter().collect(),
            ..Default::default()
        }))
    };
    tx.change(spacer, height(20.0));
    tx.change(row, height(32.0));
    tx.change(
        label,
        NodeChange::RichText(Box::new(RichText {
            text: "link".into(),
            links: vec![LinkSlot { range: 0..4, href: "#link".into() }],
            ..Default::default()
        })),
    );
    tx.place(root, 0, spacer);
    tx.place(root, 1, row);
    tx.place(row, 0, label);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let (spacer, label) = (receipt.node(spacer).unwrap(), receipt.node(label).unwrap());
    let link = tree.children(label)[0];
    let viewport = WindowViewport { size: Size::new(300.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    let before = text.geometry(label, &layout).unwrap();
    let link_before = text.link_window_rects(link, &layout).next().unwrap();
    let work = text.work();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(spacer), height(36.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    let after = text.geometry(label, &layout).unwrap();
    let link_after = text.link_window_rects(link, &layout).next().unwrap();
    assert_eq!(after.origin.y - before.origin.y, 16.0);
    assert!(Arc::ptr_eq(&after.lines, &before.lines));
    assert_eq!(link_after, Rect { y: link_before.y + 16.0, ..link_before });
    assert_eq!(text.work().nodes_projected, work.nodes_projected);
}

#[test]
fn retains_shaping_and_projects_utf8_to_visual_lines() {
    let mut tree = Tree::new(TreeId::new([3, 5], 2), Default::default());
    let mut delta = tree.initial_delta();
    let content = "A e\u{301} b\r\nsecond line";
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    let label = tx.create(NodeSpec::new(NodeContent::Text(content.into())));
    tx.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let label = receipt.node(label).unwrap();
    let viewport = WindowViewport { size: Size::new(300.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    let geometry = text.geometry(label, &layout).unwrap();
    assert_eq!(geometry.lines.len(), 2);
    assert_eq!(geometry.lines[0].range.end, content.find('s').unwrap());
    assert!(geometry.lines[0].fragments.iter().any(|fragment| fragment.range == (2..5)));
    assert_eq!(geometry::hit_byte(&geometry, geometry.origin), Some(0));
    assert_eq!(geometry::vertical_byte(&geometry, 0, 1, None), Some((9, 0.0)));
    assert!(probe(&text, &tree, label).runs.iter().any(|run| !run.font.data.is_empty()));
    let work = text.work();
    let thinner = WindowViewport { size: Size::new(240.0, 160.0), ..viewport };
    layout.project_with_shaping(&tree, &TreeDelta::default(), thinner, &mut text);
    assert_eq!(text.work().shapes_built, work.shapes_built);
    assert_eq!(text.work().shape_cache_hits, work.shape_cache_hits);
}

#[test]
fn inline_replacement_keeps_multibyte_source_and_reserves_its_box() {
    use octara_core::model::paint::{Image, ObjectFit};
    use octara_core::model::text::{InlineAlign, InlineContent};

    let value = "A界\nβB";
    let range = 1..value.len() - 1;
    let attachments = [
        InlineAttachment {
            range: 0..0,
            size: Size::default(),
            align: InlineAlign::Baseline,
            baseline: None,
            content: InlineContent::Spacer { width: 7.0 },
        },
        InlineAttachment {
            range: range.clone(),
            size: Size::new(24.0, 30.0),
            align: InlineAlign::CapHeightCenter,
            baseline: None,
            content: InlineContent::Image { image: Image::rgba(1, 1, [0; 4]), fit: ObjectFit::Contain, radius: 0.0 },
        },
    ];
    let style = TextStyle::default();
    let mut engine = TextEngine::new(false);
    let document = Document::new(engine.paragraphs(value, style, &[], &attachments, true), style, Vec::new(), false);
    let presentation = engine.present(&document, None);
    assert_eq!(presentation.lines.len(), 1);
    assert_eq!(presentation.lines[0].range, 0..value.len());
    let fragment = presentation.lines[0].fragments.iter().find(|fragment| fragment.range == range).unwrap();
    assert_eq!(&value[fragment.range.clone()], "界\nβ");
    assert_eq!(fragment.rect.w, 24.0);
    let geometry = TextGeometry { origin: Point::default(), lines: presentation.lines.clone() };
    assert_eq!(geometry::hit_byte(&geometry, Point::new(fragment.rect.x + 4.0, 0.0)), Some(range.start));
    assert_eq!(geometry::hit_byte(&geometry, Point::new(fragment.rect.right() - 4.0, 0.0)), Some(range.end));
    assert_eq!(presentation.attachments.len(), 2);
    assert_eq!(presentation.attachments[0].1.w, 7.0);
    let image = presentation.attachments[1].1;
    assert_eq!((image.w, image.h), (24.0, 30.0));
    assert!((image.x - fragment.rect.x).abs() < 0.01);
    assert!(image.y >= 0.0 && image.bottom() <= presentation.size.height);
}

#[test]
fn inline_pills_use_natural_font_metrics_and_keep_logical_geometry() {
    use octara_core::model::paint::{Icon, NodeIcon, Path};
    use octara_core::model::text::{InlinePill, PillStyle};

    let value = "A aéb B";
    let source = 2..6;
    let style = TextStyle { family: "Inter", font_size: 12.0, line_height: 18.0, ..Default::default() };
    let spans = [Span {
        range: 3..5,
        brush: 1,
        family: None,
        size: None,
        weight: None,
        italic: false,
        underline: false,
        strike: false,
        inset: 4.0,
    }];
    let pill_style = PillStyle { size: 20.0, weight: 600, padding_x: 3.5, padding_y: 4.25, gap: 2.75, ..Default::default() };
    let icon = NodeIcon::new(&Icon::path(Path::rect(Rect::new(4.0, 4.0, 16.0, 16.0))), None);
    let mut engine = TextEngine::new(false);
    let mut widths = Vec::new();
    let mut fonts = engine.shaper.registry().context();
    let mut layouts = LayoutContext::<u16>::new();
    for label in ["iiii", "WWWW", "WWWW\r\n"] {
        let pill = InlinePill { icon: Some(icon.clone()), label: label.into(), style: pill_style };
        let visual_label = pill.layout_label();
        let mut builder = layouts.ranged_builder(&mut fonts, &visual_label, 1.0, false);
        builder.push_default(StyleProperty::FontFamily(style.family.into()));
        builder.push_default(StyleProperty::FontSize(pill_style.size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(pill_style.weight))));
        let mut reference = builder.build(&visual_label);
        reference.break_all_lines(None);
        let expected_width = 2.0 * pill_style.padding_x + pill_style.size + pill_style.gap + reference.full_width();
        let expected_height = 2.0 * pill_style.padding_y + pill_style.size.max(reference.height());

        let attachments = [pill.attachment(source.clone())];
        let document = Document::new(engine.paragraphs(value, style, &spans, &attachments, true), style, Vec::new(), false);
        let drawing = engine.present(&document, None);
        assert_eq!(drawing.lines.len(), 1);
        assert_eq!(drawing.pills.len(), 1);
        assert!(drawing.padding.is_empty());
        let paint = &drawing.pills[0];
        assert!(paint.glyphs.iter().flat_map(|run| run.glyphs.iter()).all(|glyph| glyph.source_end == 0));
        assert!((paint.rect.w - expected_width).abs() < 0.01);
        assert!((paint.rect.h - expected_height).abs() < 0.01);
        widths.push(paint.rect.w);
        let glyph_baseline = |run: &Run| run.offset.y + run.glyphs[0].y;
        assert!((glyph_baseline(&drawing.glyphs[0]) - glyph_baseline(&paint.glyphs[0])).abs() < 0.01);

        let selection = drawing.range_rects(&source, None);
        assert_eq!(selection.len(), 1);
        assert!((selection[0].w - paint.rect.w).abs() < 0.01);
        let geometry = TextGeometry { origin: Point::default(), lines: drawing.lines.clone() };
        assert_eq!(geometry::hit_byte(&geometry, Point::new(paint.rect.x + 1.0, paint.rect.y)), Some(source.start));
        assert_eq!(geometry::hit_byte(&geometry, Point::new(paint.rect.right() - 1.0, paint.rect.y)), Some(source.end));

        let wrapped = engine.present(&document, Some(paint.rect.w + 0.5));
        assert!(wrapped.lines.len() > 1);
        assert_eq!(wrapped.pills.len(), 1);
        assert_eq!(wrapped.pills[0].rect.w, paint.rect.w);
    }
    assert!(widths[0] < widths[1]);
    assert!(widths[1] < widths[2]);
}

#[cfg(feature = "a11y")]
#[test]
fn inline_image_drawings_refresh_the_sample_and_keep_logical_accessibility_text() {
    use crate::{NativeEngine, NativeEngineConfig};
    use octara_core::model::paint::{Image, ObjectFit};
    use octara_core::model::text::{InlineAlign, InlineContent};
    use octara_core::runtime::HostEngine;
    use octara_core::tree::transaction::RichText;
    use octara_core::tree::{NodeChange, NodeFlags};

    let image = Image::rgba(1, 1, [128, 0, 0, 255]);
    let source = "a formula b";
    let mut tree = Tree::new(TreeId::new([3, 5], 20), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let label = tx.create(NodeSpec::new(NodeContent::Text("".into())));
    tx.change(label, NodeChange::Flags(NodeFlags::SELECT_REGION));
    tx.change(
        label,
        NodeChange::RichText(Box::new(RichText {
            text: source.into(),
            attachments: vec![InlineAttachment {
                range: 2..9,
                size: Size::new(22.0, 26.0),
                align: InlineAlign::Baseline,
                baseline: None,
                content: InlineContent::Image { image: image.clone(), fit: ObjectFit::Fill, radius: 2.0 },
            }],
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let label = receipt.node(label).unwrap();
    let viewport = WindowViewport { size: Size::new(300.0, 160.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 };
    let mut engine = NativeEngine::new(NativeEngineConfig::default());
    engine.project(&tree, &delta, viewport, 0.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.0));
    let version = |projection: &crate::GpuProjection| {
        use octara_render::abi::{PrimKind, QuadPayload};
        use octara_render::pages::SceneTexture;
        projection.primitives().find_map(|(source, header, payload)| {
            (source == Some(label) && header.kind() == Some(PrimKind::RoundedQuad))
                .then(|| {
                    let texture = QuadPayload::from(*payload).texture;
                    match projection.scene.textures.get(texture as usize)? {
                        SceneTexture::Pixels(sample) => Some(sample.clone()),
                        SceneTexture::External(_) | SceneTexture::Stream(_) => None,
                    }
                })
                .flatten()
        })
    };
    let first = engine.with_gpu_scene(|scene, _| version(scene)).flatten().unwrap();
    assert_eq!(first.frame().version, 0);
    engine.set_accessibility_active(&tree, octara_core::runtime::engine::AccessibilityConsumer::Inspector, true);
    assert!(engine.snapshot_full().unwrap().nodes.iter().any(|(_, node)| node.value() == Some(source)));
    image.set(1, 1, [0, 180, 0, 255]);
    engine.project(&tree, &TreeDelta::default(), viewport, 1.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(1.0));
    let latest = engine.with_gpu_scene(|scene, _| version(scene)).flatten().unwrap();
    assert_eq!(latest.frame().version, 1);
    assert_eq!(first.frame().version, 0);
}

#[test]
fn pill_edges_take_part_in_wrapping_and_keep_source_offsets() {
    let style = TextStyle::default();
    let mut engine = TextEngine::new(false);
    let span = |range, inset| Span {
        range,
        brush: 1,
        family: None,
        size: None,
        weight: None,
        italic: false,
        underline: false,
        strike: false,
        inset,
    };
    let document = |engine: &mut TextEngine, text, span, style| {
        Document::new(engine.paragraphs(text, style, &[span], &[], true), style, Vec::new(), false)
    };
    let plain = document(&mut engine, "go café", span(3..8, 0.0), style);
    let padded = document(&mut engine, "go café", span(3..8, 8.0), style);
    let (plain_size, _) = plain.measure(None, usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work);
    let (padded_size, _) = padded.measure(None, usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work);
    assert!((padded_size.width - plain_size.width - 16.0).abs() < 0.01);
    assert_eq!(plain_size.height, padded_size.height);
    let width = plain_size.width + 1.0;
    let (_, line_count) = padded.measure(Some(width), usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work);
    assert_eq!(line_count, 2);
    let shown = engine.present(&padded, Some(width));
    assert_eq!(shown.lines[1].range, 3..8);
    assert_eq!(shown.lines[1].fragments.last().unwrap().range, 6..8);
    let pill = shown.range_rects(&(3..8), Some(1));
    assert_eq!(pill.len(), 1);
    assert_eq!(pill[0].y, shown.lines[1].rect.y);
    assert!((shown.lines[1].fragments[0].rect.x - pill[0].x - 8.0).abs() < 0.01);
    assert!((pill[0].right() - shown.lines[1].fragments.last().unwrap().rect.right() - 8.0).abs() < 0.01);

    let bidi = document(&mut engine, "left אבג right", span(5..11, 8.0), style);
    let shown = engine.present(&bidi, Some(200.0));
    let pill = shown.range_rects(&(5..11), Some(1));
    assert_eq!(pill.len(), 1);
    let ink = shown.lines[0].fragments.iter().filter(|fragment| fragment.rtl).collect::<Vec<_>>();
    assert!((ink[0].rect.x - pill[0].x - 8.0).abs() < 0.01);
    assert!((pill[0].right() - ink.last().unwrap().rect.right() - 8.0).abs() < 0.01);

    let truncate = TextStyle { wrap: Wrap::Truncate, ..style };
    let clipped = document(&mut engine, "go café later", span(3..8, 8.0), truncate);
    let shown = engine.present(&clipped, Some(44.0));
    assert_eq!(shown.clip, Some(TextClip::Ellipsis));
    assert!(shown.range_rects(&(3..8), Some(1)).is_empty(), "padding cannot be truncated away from its text");
}

mod paint;
mod wrapping;
