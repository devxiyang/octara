use super::*;
use crate::text::{balanced::tests::allocation_count, shape_cache::LineRequest};
use octara_core::model::style::StyleProp;
use octara_core::tree::NodeChange;
use octara_core::tree::tables::AuthoredStyle;
use std::hint::black_box;

fn cell_width(engine: &mut TextEngine, style: TextStyle) -> f32 {
    engine.shaper.plain("a", style.into(), &mut engine.work).at(None, false, &mut engine.work).layout.width()
}

#[test]
fn quality_wrap_modes_choose_distinct_legal_breaks_and_match_layout() {
    let mut engine = TextEngine::new(false);
    let style = TextStyle { family: "ui-monospace", ..TextStyle::default() };
    let width = 16.0 * cell_width(&mut engine, style);
    for align in [TextAlign::Start, TextAlign::Justify] {
        for (wrap, first_end) in [(Wrap::Words, 16), (Wrap::Balance, 8), (Wrap::Pretty, 12)] {
            let style = TextStyle { wrap, align, ..style };
            let paragraphs = engine.paragraphs("aaa bbb ccc ddd eee   ", style, &[], &[], true);
            let document = Document::new(paragraphs, style, Vec::new(), false);
            let measure = document.measure(Some(width), usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work);
            let shown = engine.present(&document, Some(width));
            assert_eq!(shown.lines.len(), 2, "{wrap:?} {align:?}");
            assert_eq!(shown.lines[0].range.end, first_end, "{wrap:?} {align:?}");
            assert_eq!(measure, (shown.size, shown.lines.len()), "{wrap:?} {align:?}");
            let first = shown.lines[0].rect;
            assert_eq!(
                document.measure(Some(width), 1, &mut engine.shaper.wrap_scratch, &mut engine.work),
                (Size::new(first.w, first.h), 1)
            );
        }
    }
}

#[test]
fn warm_balanced_text_engine_width_probes_use_zero_heap_allocations() {
    let mut tree = Tree::new(TreeId::new([433, 29], 1), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Text("Text wraps using the default font and line height.".into())));
    tx.change(
        node,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::TextWrap(Wrap::Balance)].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    let mut engine = TextEngine::new(false);
    let width = 115.0;
    let first = engine.measure(&tree, node, None, Some(width)).unwrap();
    let present = engine.node_presentation(&tree, node, width).unwrap();
    assert_eq!(first, Size::new(present.size.width.ceil(), present.size.height.ceil()));
    assert!(present.lines.len() > 1);
    let work = engine.work().line_breaks;
    let (_, allocations) = allocation_count(|| {
        for width in 92..192 {
            black_box(engine.measure(black_box(&tree), node, None, Some(black_box(width as f32))));
        }
    });
    assert_eq!(engine.work().line_breaks, work, "balanced arithmetic probes must avoid building a line layout");
    assert_eq!(allocations, 0);
}

#[test]
fn quality_wrap_keeps_greedy_breaks_for_ineligible_runs() {
    let mut engine = TextEngine::new(false);
    let style = TextStyle::default();
    let shape = engine.shaper.plain("Tab characters\tare measured by the full line breaker.", style.into(), &mut engine.work);
    let width = Some(75.0);
    let greedy = shape.at(width, false, &mut engine.work);
    for wrap in [Wrap::Balance, Wrap::Pretty] {
        let request = LineRequest::new(TextStyle { wrap, ..style }, width);
        let wrapped = shape.at_wrapped(request, &mut engine.shaper.wrap_scratch, &mut engine.work);
        assert!(wrapped.layout.lines().map(|line| line.text_range()).eq(greedy.layout.lines().map(|line| line.text_range())));
    }
}

#[test]
fn terminal_rounding_keeps_the_planned_breaks_and_alignment() {
    let mut engine = TextEngine::new(false);
    let width = 182.400_01;
    for wrap in [Wrap::Balance, Wrap::Pretty] {
        let style = TextStyle { family: "ui-monospace", wrap, ..TextStyle::default() };
        for (source, lines) in
            [("aaa aaa aaa aaa aaa", 1), ("aaa aaa aaa aaa aaa aaa aaa aaa aaa aaa", 2), ("aaa aaa aaa aaa aaa aaa aaa aaa aaa aaa   ", 2)]
        {
            let paragraphs = engine.paragraphs(source, style, &[], &[], true);
            let document = Document::new(paragraphs, style, Vec::new(), false);
            let measured = document.measure(Some(width), usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work);
            let shown = engine.present(&document, Some(width));
            assert_eq!(shown.lines.len(), lines, "{wrap:?} {source:?}");
            if lines == 2 {
                assert_eq!(shown.lines[0].range, 0..20);
            }
            assert_eq!(shown.lines[lines - 1].range.end, source.len());
            assert_eq!(measured, (shown.size, lines));
            let request = LineRequest::new(style, Some(width));
            let shape = document.paragraphs[0].shape.at_wrapped(request, &mut engine.shaper.wrap_scratch, &mut engine.work);
            let terminal = shape.layout.get(lines - 1).unwrap().metrics();
            assert_eq!(terminal.inline_max_coord - terminal.inline_min_coord, width);
            if source.ends_with(' ') {
                assert!(terminal.hanging_advance > 0.0);
            }
        }
    }
}
