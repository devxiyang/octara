use super::*;
use crate::text::geometry;
use octara_core::model::{
    geometry::Point,
    text::{TextAlign, Wrap},
};

fn style() -> TextStyle {
    TextStyle { family: "ui-monospace", ..TextStyle::default() }
}

fn oracle(engine: &mut TextEngine, value: &str, style: TextStyle, width: f32) -> Presentation {
    let paragraphs = engine.paragraphs(value, style, &[], &[], true);
    engine.present(&Document::new(paragraphs, style, Vec::new(), false), Some(width))
}

fn check_presentation(candidate: &Presentation, expected: &Presentation, value: &str, width: f32) {
    assert_eq!(candidate.lines.len(), expected.lines.len(), "{value:?} at {width}");
    for (got, want) in candidate.lines.iter().zip(expected.lines.iter()) {
        assert_eq!(got.range, want.range, "{value:?} at {width}");
        assert_eq!(got.rect, want.rect, "{value:?} at {width}");
        assert_eq!(got.fragments, want.fragments, "{value:?} at {width}");
        assert!((got.glyph_top - want.glyph_top).abs() < 0.001);
        assert!((got.glyph_height - want.glyph_height).abs() < 0.001);
    }
    let positions = |presentation: &Presentation| {
        presentation
            .glyphs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| (glyph.id, glyph.source_end, glyph.x + run.offset.x, glyph.y + run.offset.y)))
            .collect::<Vec<_>>()
    };
    let (got, want) = (positions(candidate), positions(expected));
    assert_eq!(got.len(), want.len(), "{value:?} at {width}");
    for (got, want) in got.into_iter().zip(want) {
        assert_eq!((got.0, got.1, got.2), (want.0, want.1, want.2), "{value:?} at {width}");
        assert!((got.3 - want.3).abs() < 0.001, "{value:?} at {width}");
    }
}

#[test]
fn ascii_wrap_glyphs_and_hit_mapping_match_parley() {
    let mut engine = TextEngine::new(false);
    for style in [
        style(),
        TextStyle { font_size: 13.5, line_height: 19.25, align: TextAlign::Right, ..style() },
        TextStyle { align: TextAlign::Center, wrap: Wrap::None, ..style() },
    ] {
        let scanner = AsciiFastScanner::new(&mut engine, style).expect("bundled regular Plex Mono");
        let text = [
            "long_unbroken_ident",
            " a  b   c   ",
            "     ",
            "a   b   ",
            "fn main() { let x = (0.12, -3); }",
            r#"let q = "hello, [world]"; a/b - b/c;"#,
            "<= >= == != <=> -> === ffl ffi office",
            "a-b-c--d,,,++++?!!!! .: /= ///   //",
        ];
        for width in [0.0, 9.6, 12.0, 19.2, 38.4, 61.3, 96.0, 192.0, 640.0] {
            for value in text {
                let mut lines = Vec::new();
                let mut candidate = Presentation::default();
                scanner.push_lines(value, 0..value.len(), width, 0.0, &mut lines, &mut candidate);
                candidate.lines = lines.into();
                let expected = oracle(&mut engine, value, style, width);
                check_presentation(&candidate, &expected, value, width);
                let a = octara_core::model::text::TextGeometry { origin: Point::default(), lines: candidate.lines };
                let b = octara_core::model::text::TextGeometry { origin: Point::default(), lines: expected.lines };
                let point = Point::new(25.0, 26.0);
                assert_eq!(geometry::hit_text(&a, point), geometry::hit_text(&b, point));
                for byte in 0..=value.len() {
                    assert_eq!(geometry::caret(&a.lines, byte), geometry::caret(&b.lines, byte));
                }
            }
        }
    }
}

#[test]
fn printable_ascii_punctuation_matches_at_repeated_advance_boundaries() {
    let mut engine = TextEngine::new(false);
    let style = style();
    let scanner = AsciiFastScanner::new(&mut engine, style).unwrap();
    let alphabet = b"abcXYZ0123456789  !?,-:.;/'\"[]{}()\\+#*@$%_=";
    let mut seed = 11_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for _ in 0..200 {
        let value: String = (0..1 + next() % 100).map(|_| char::from(alphabet[next() % alphabet.len()])).collect();
        let advance = 0.6 * style.font_size;
        let width = (next() % 20) as f32 * advance + (next() % 3) as f32 * 0.00001;
        let mut lines = Vec::new();
        let mut candidate = Presentation::default();
        scanner.push_lines(&value, 0..value.len(), width, 0.0, &mut lines, &mut candidate);
        candidate.lines = lines.into();
        let expected = oracle(&mut engine, &value, style, width);
        check_presentation(&candidate, &expected, &value, width);
    }
}

#[test]
fn blocks_match_parley_for_mixed_lines_and_compact_boundary_edits() {
    let mut original = String::new();
    for row in 0..195 {
        let value = match row % 5 {
            0 => " let count = x + 1;  \r\n",
            1 => "e\u{301} אבג 🏳️‍🌈\n",
            2 => " \twith a tab\n",
            3 => "\r\n",
            _ => "trail\n",
        };
        original.push_str(value);
    }
    let mut rope = EditorRope::new(original.clone());
    let mut engine = TextEngine::new(false);
    let expected = oracle(&mut engine, &original, style(), 81.0);
    let blocks = LineDocument::from_editor(&rope, None);
    let layout = blocks.layout(&mut engine, style(), Some(81.0));
    let actual = blocks.present(&mut engine, style(), 81.0, &layout, 0..blocks.count);
    assert_eq!(actual.size, expected.size);
    check_presentation(&actual, &expected, "mixed document", 81.0);
    let edit = rope.line_start(64).unwrap() - 1;
    assert!(rope.replace(edit..edit + 1, "é"));
    original.replace_range(edit..edit + 1, "é");
    let changed = LineDocument::from_editor(&rope, Some(&blocks));
    assert!(Arc::ptr_eq(&blocks.blocks.last().unwrap().data, &changed.blocks.last().unwrap().data));
    let expected = oracle(&mut engine, &original, style(), 81.0);
    let layout = changed.layout(&mut engine, style(), Some(81.0));
    let actual = changed.present(&mut engine, style(), 81.0, &layout, 0..changed.count);
    check_presentation(&actual, &expected, "edited mixed document", 81.0);

    let wide = format!("{}\nends\n", "a".repeat(70_000));
    let wide = LineDocument::from_text(&wide);
    assert!(matches!(wide.blocks[0].data.ends, LineEnds::Wide(_)));
    assert_eq!(wide.blocks[0].data.line(1), ("ends", 70_001..70_006));
    assert_eq!(wide.blocks[0].data.line(2), ("", 70_006..70_006));
}

#[test]
fn fractional_line_heights_match_at_block_boundaries() {
    let value = "row of text\n".repeat(200);
    let style = TextStyle { line_height: 19.3, ..style() };
    let mut engine = TextEngine::new(false);
    let blocks = LineDocument::from_text(&value);
    let layout = blocks.layout(&mut engine, style, Some(160.0));
    let actual = blocks.present(&mut engine, style, 160.0, &layout, 0..blocks.count);
    let expected = oracle(&mut engine, &value, style, 160.0);
    assert_eq!(actual.size, expected.size);
    check_presentation(&actual, &expected, "fractional-height document", 160.0);
}

#[test]
fn oversized_lines_keep_wide_source_offsets_in_fallback() {
    let wide: String = format!("{}\r\nends\n", "A".repeat(usize::from(u16::MAX) + 7));
    let style = TextStyle { wrap: Wrap::None, ..style() };
    let mut engine = TextEngine::new(false);
    let blocks = LineDocument::from_text(&wide);
    assert!(!blocks.blocks[0].data.is_ascii(0));
    let layout = blocks.layout(&mut engine, style, Some(160.0));
    let actual = blocks.present(&mut engine, style, 160.0, &layout, blocks.all_lines());
    let expected = oracle(&mut engine, &wide, style, 160.0);
    assert_eq!(actual.size, expected.size);
    check_presentation(&actual, &expected, "oversized document", 160.0);
}

#[test]
fn scanner_falls_back_for_features_fonts_and_controls() {
    let mut engine = TextEngine::new(false);
    for style in [
        TextStyle::default(),
        TextStyle { tabular_nums: true, ..style() },
        TextStyle { letter_spacing: 0.5, ..style() },
        TextStyle { italic: true, ..style() },
        TextStyle { direction: octara_core::model::style::Direction::Rtl, ..style() },
        TextStyle { align: TextAlign::Justify, ..style() },
    ] {
        assert!(AsciiFastScanner::new(&mut engine, style).is_none());
    }
    for line in ["", "a\tb", "a\rb", "a\0b", "aé", "אבג", "😀", "\u{007f}"] {
        assert!(!AsciiFastScanner::accepts(line));
    }
}

#[test]
fn large_editor_projects_scrolled_lines_and_keeps_offscreen_navigation_exact() {
    use octara_core::model::{
        geometry::{Vec2, WindowViewport},
        input::EditorEvent,
        scroll::{ActiveScrollTrack, ScrollState, ScrollTrack},
        style::{Overflow, StyleProp},
        text::TextEdit,
    };
    use octara_core::runtime::layout::LayoutKernel;
    use octara_core::tree::{
        NodeChange, NodeContent, NodeFlags, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeId,
        editor::{EditorAction, EditorSession, EditorSlot},
        tables::AuthoredStyle,
    };

    let value: String = (0..300).map(|row| format!("line_{row:03}\n")).collect();
    let mut editor_slot = EditorSlot::new(value);
    editor_slot.multiline = true;
    let mut tree = Tree::new(TreeId::new([3, 5], 27), Default::default());
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(editor_slot))));
    tx.change(editor, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(
        editor,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(160.into()), StyleProp::Height(96.into()), StyleProp::OverflowY(Overflow::Scroll), StyleProp::FontMono]
                .into_iter()
                .collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, editor);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let editor = receipt.node(editor).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(editor), visible: false }));

    let mut text = TextEngine::new(false);
    let mut layout = LayoutKernel::default();
    let viewport = WindowViewport { size: Size::new(400.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    for update in layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text) {
        tree.apply_runtime(update);
    }
    let first = text.geometry(editor, &layout).unwrap();
    assert_eq!(first.lines[0].range, 0..9);
    assert!(first.lines.len() < 20);
    let source = tree.editor(editor).unwrap().rope();
    let row = 150;
    let at = source.line_start(row).unwrap();
    let next = source.line_start(row + 1).unwrap();
    assert_eq!(text.vertical_byte(editor, &layout, at + 2, 1, None).unwrap().0, next + 2);

    let content = layout.content_bounds(editor).unwrap();
    let line_height = first.lines[0].rect.h;
    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: editor,
        update: ScrollUpdate::Request { target: Vec2::new(0.0, row as f32 * line_height) },
    });
    for update in layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text) {
        tree.apply_runtime(update);
    }
    let visible = text.geometry(editor, &layout).unwrap();
    assert!(visible.lines[0].range.start < at && visible.lines.last().unwrap().range.end > next);
    assert!(visible.lines.len() < 20);
    let hit = text.hit_text(editor, &layout, Point::new(content.x, content.y + 0.5 * line_height)).unwrap();
    assert_eq!(hit, (at, at));

    let session = EditorSession::active(&tree).unwrap();
    let event = EditorEvent::Edit {
        session: session.id(),
        expected_rev: session.editor().document_rev(),
        edit: TextEdit::Insert { text: "é".into(), replacement: Some(at..at + 1) },
    };
    let EditorAction::Propose(proposal) = session.route(event).unwrap() else { panic!("expected editor splice") };
    let delta = tree.apply_runtime(RuntimeOp::EditorApply { node: editor, update: proposal.into_update(true) });
    for update in layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text) {
        tree.apply_runtime(update);
    }
    let geometry = text.geometry(editor, &layout).unwrap();
    assert!(geometry.lines.iter().any(|line| line.fragments.first().is_some_and(|fragment| fragment.range == (at..at + 2))));
    assert!(text.caret(editor, &layout).is_some());
    assert_eq!(tree.editor(editor).unwrap().selection(), (at + 2, at + 2));

    let origin = Vec2::new(0.0, row as f32 * line_height);
    let track = ScrollTrack::Decay { origin, velocity: Vec2::new(0.0, 6000.0), rate_per_ms: 1.0, start_s: 0.0 };
    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: editor,
        update: ScrollUpdate::Motion {
            state: ScrollState { offset: origin, ..ScrollState::default() },
            track: Some(ActiveScrollTrack { track, horizon_time: 0.3 }),
        },
    });
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    let geometry = text.geometry(editor, &layout).unwrap();
    let future = track.sample(0.3).0.y;
    assert!(geometry.lines.iter().any(|line| line.rect.y <= future && future < line.rect.bottom()));
}

#[test]
fn read_only_block_text_projects_on_ancestor_scroll() {
    use octara_core::model::{
        geometry::{Vec2, WindowViewport},
        style::{Overflow, StyleProp},
    };
    use octara_core::runtime::layout::LayoutKernel;
    use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeId, tables::AuthoredStyle};

    let mut tree = Tree::new(TreeId::new([3, 5], 28), Default::default());
    let mut tx = tree.transaction();
    let viewport = tx.create(NodeSpec::new(NodeContent::Box));
    let source = tx.create(NodeSpec::new(NodeContent::Text("line\n".repeat(300).into())));
    tx.change(
        viewport,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(160.into()), StyleProp::Height(96.into()), StyleProp::OverflowY(Overflow::Scroll)]
                .into_iter()
                .collect(),
            ..Default::default()
        })),
    );
    tx.change(
        source,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Shrink(0.0), StyleProp::FontMono].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, viewport);
    tx.place(viewport, 0, source);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let (viewport, source) = (receipt.node(viewport).unwrap(), receipt.node(source).unwrap());
    delta.merge(tree.initial_delta());

    let mut text = TextEngine::new(false);
    let mut layout = LayoutKernel::default();
    let window = WindowViewport { size: Size::new(400.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    for update in layout.project_with_shaping(&tree, &delta, window.clone(), &mut text) {
        tree.apply_runtime(update);
    }
    let before = text.geometry(source, &layout).unwrap();
    assert_eq!(before.lines[0].range, 0..5);
    assert!(before.lines.len() < 20);
    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: viewport,
        update: ScrollUpdate::Request { target: Vec2::new(0.0, 150.0 * before.lines[0].rect.h) },
    });
    for update in layout.project_with_shaping(&tree, &delta, window, &mut text) {
        tree.apply_runtime(update);
    }
    let visible = text.geometry(source, &layout).unwrap();
    assert!(visible.lines[0].range.start > 700 && visible.lines.last().unwrap().range.end > 750);
    assert!(visible.lines.len() < 20);
}

#[test]
#[ignore = "release-mode timing probe"]
fn localized_edit_10k_lines() {
    let mut rope =
        EditorRope::new((0..10_000).map(|row| format!("log_{row:05} = request.next(item); // drain and publish\n")).collect::<String>());
    let mut engine = TextEngine::new(false);
    let mut blocks = LineDocument::from_editor(&rope, None);
    let width = 600.0;
    let measured = blocks.layout(&mut engine, style(), Some(width));
    assert_eq!(measured.count, 10_001);
    let at = rope.line_start(5_010).unwrap();
    let mut duration = Vec::new();
    let work = engine.work();
    let offset = style().line_height * 5_000.0;
    for i in 0..100 {
        let start = std::time::Instant::now();
        assert!(rope.replace(at..at + 1, if i % 2 == 0 { "x" } else { "l" }));
        let changed = LineDocument::from_editor(&rope, Some(&blocks));
        let measured = changed.layout(&mut engine, style(), Some(width));
        let range = changed.visible(&measured, offset - 600.0, offset + 1_200.0);
        let presentation = changed.present(&mut engine, style(), width, &measured, range);
        std::hint::black_box(presentation);
        duration.push(start.elapsed());
        assert_eq!(blocks.blocks.iter().zip(&changed.blocks).filter(|(a, b)| !Arc::ptr_eq(&a.data, &b.data)).count(), 1);
        blocks = changed;
    }
    assert_eq!(engine.work().shapes_built, work.shapes_built);
    duration.sort_unstable();
    eprintln!("10k-line edit + measure + viewport p50={:?} p95={:?}", duration[50], duration[95]);
}
