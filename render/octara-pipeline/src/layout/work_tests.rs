use super::LayoutKernel;
use super::kernel::LayoutFlags;
use crate::text::TextEngine;
use octara_core::model::geometry::{Point, Rect, Size, SlotOrigin, Vec2, VirtualExtent, WindowViewport};
use octara_core::model::style::{FlexDirection, Length, Overflow, StyleProp};
use octara_core::model::text::Wrap;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeId, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta, TreeId};
use std::time::{Duration, Instant};

fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
}

struct Case {
    tree: Tree,
    delta: TreeDelta,
    port: NodeId,
    roots: Vec<NodeId>,
    labels: Vec<NodeId>,
}

#[derive(Clone, Copy)]
enum Roots {
    Slots,
    Strict,
    Content,
}

fn fixture(count: usize, children: usize, roots: Roots, words: usize) -> Case {
    use StyleProp::*;

    let mut tree = Tree::new(TreeId::new([4, 22], 1), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style([Width(Length::Pct(1.0)), Height(100.into()), Direction(FlexDirection::Column), OverflowY(Overflow::Scroll)]));
    if matches!(roots, Roots::Slots) {
        tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(500.0, count as f32 * 80.0) })));
    }
    tx.place(tree.node_ref(tree.root()), 0, port);
    let mut root_ids = Vec::new();
    let mut labels = Vec::new();
    for index in 0..count {
        let root = tx.create(NodeSpec::new(NodeContent::Box));
        root_ids.push(root);
        let props = [Width(Length::Pct(1.0)), Height(80.into()), Shrink(0.0), Direction(FlexDirection::Column)];
        if matches!(roots, Roots::Slots) {
            tx.change(root, style(props));
            tx.change(root, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(0.0, index as f32 * 80.0)))));
        } else {
            let contain = match roots {
                Roots::Strict => octara_core::model::style::Contain::STRICT,
                Roots::Content => octara_core::model::style::Contain::CONTENT,
                Roots::Slots => unreachable!(),
            };
            tx.change(root, style(props.into_iter().chain([Contain(contain)])));
        }
        tx.place(port, index, root);
        for row in 0..children {
            let text = format!("Row {index} paragraph {row} {}", "layout width and line breaking ".repeat(words));
            let label = tx.create(NodeSpec::new(NodeContent::Text(text.into())));
            tx.change(label, style([Width(Length::Pct(1.0)), TextWrap(Wrap::Words), Shrink(0.0)]));
            tx.place(root, row, label);
            labels.push(label);
        }
    }
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    Case {
        tree,
        delta,
        port: receipt.node(port).unwrap(),
        roots: root_ids.into_iter().map(|id| receipt.node(id).unwrap()).collect(),
        labels: labels.into_iter().map(|id| receipt.node(id).unwrap()).collect(),
    }
}

fn viewport(width: f32) -> WindowViewport {
    WindowViewport { size: Size::new(width, 100.0), ..Default::default() }
}

fn project(layout: &mut LayoutKernel, tree: &Tree, delta: &TreeDelta, text: &mut TextEngine, width: f32) {
    text.begin_stage();
    layout.project_with_shaping(tree, delta, viewport(width), text);
    layout.commit_stage();
    text.commit_stage();
}

fn settled_parity(case: &Case, left: (&LayoutKernel, &TextEngine), right: (&LayoutKernel, &TextEngine)) {
    let bits = |rect: Rect| [rect.x, rect.y, rect.w, rect.h].map(f32::to_bits);
    for (node, _) in case.tree.nodes() {
        assert_eq!(left.0.bounds(node).map(bits), right.0.bounds(node).map(bits), "bounds for {node:?}");
        assert_eq!(left.0.clip(node).map(bits), right.0.clip(node).map(bits), "clip for {node:?}");
        assert_eq!(left.0.scroll_range(node), right.0.scroll_range(node), "scroll range for {node:?}");
        let a = left.1.geometry(node, left.0);
        let b = right.1.geometry(node, right.0);
        assert_eq!(a, b, "text geometry for {node:?}");
        if let (Some(a), Some(b)) = (a, b) {
            assert_eq!([a.origin.x, a.origin.y].map(f32::to_bits), [b.origin.x, b.origin.y].map(f32::to_bits));
            for (a, b) in a.lines.iter().zip(b.lines.iter()) {
                assert_eq!(bits(a.rect), bits(b.rect));
                assert_eq!([a.glyph_top, a.glyph_height].map(f32::to_bits), [b.glyph_top, b.glyph_height].map(f32::to_bits));
                for (a, b) in a.fragments.iter().zip(b.fragments.iter()) {
                    assert_eq!(bits(a.rect), bits(b.rect));
                }
            }
        }
    }
}

#[test]
fn native_subtree_workers_match_deterministic_layout_after_mount_resize_and_edit() {
    const ROWS_PER_ROOT: usize = 20;
    for roots in [Roots::Strict, Roots::Content, Roots::Slots] {
        let mut case = fixture(8, ROWS_PER_ROOT, roots, 12);
        let mut inline = LayoutKernel::default();
        let mut native = LayoutKernel::default();
        native.parallel = true;
        let mut inline_text = TextEngine::new(false);
        let mut native_text = TextEngine::new(false);
        for (delta, width) in [(&case.delta, 200.0), (&TreeDelta::default(), 301.0)] {
            project(&mut inline, &case.tree, delta, &mut inline_text, width);
            project(&mut native, &case.tree, delta, &mut native_text, width);
            settled_parity(&case, (&inline, &inline_text), (&native, &native_text));
        }
        assert_eq!(inline.parallel_batches, 0);
        if cfg!(not(target_arch = "wasm32")) && std::thread::available_parallelism().is_ok_and(|cores| cores.get() >= 2) {
            assert_eq!(native.parallel_batches, 2);
        }
        let mut tx = case.tree.transaction();
        for &label in case.labels.iter().step_by(ROWS_PER_ROOT) {
            tx.change(case.tree.node_ref(label), NodeChange::Text("A shorter line".into()));
        }
        let (_, delta) = case.tree.apply(tx.finish()).unwrap();
        project(&mut inline, &case.tree, &delta, &mut inline_text, 301.0);
        project(&mut native, &case.tree, &delta, &mut native_text, 301.0);
        settled_parity(&case, (&inline, &inline_text), (&native, &native_text));
        if native.parallel_batches != 0 {
            assert_eq!(native.parallel_batches, 3);
        }
        let mut cold = LayoutKernel::default();
        native.copy_measure_inputs_to(&case.tree, &mut cold);
        let mut cold_text = TextEngine::new(false);
        project(&mut cold, &case.tree, &case.tree.initial_delta(), &mut cold_text, 301.0);
        settled_parity(&case, (&native, &native_text), (&cold, &cold_text));
    }
}

#[test]
fn resize_defers_offscreen_layout_and_catches_up_on_scroll_and_idle() {
    for roots in [Roots::Strict, Roots::Slots] {
        let mut case = fixture(14, 1, roots, 12);
        let mut layout = LayoutKernel::default();
        let mut text = TextEngine::new(false);
        project(&mut layout, &case.tree, &case.delta, &mut text, 200.0);
        let before = text.work().line_breaks;
        layout.set_live_resize(true);
        project(&mut layout, &case.tree, &TreeDelta::default(), &mut text, 300.0);
        assert_eq!(layout.deferred_resize.len(), 12);
        assert!(text.work().line_breaks - before < case.labels.len() as u64);
        assert_eq!(layout.local_content(case.labels[0]).unwrap().w, 300.0);
        assert_eq!(layout.local_content(case.labels[5]).unwrap().w, 200.0);
        assert!(layout.meta[case.roots[5]].flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY));

        let before = text.work().line_breaks;
        let mut tx = case.tree.transaction();
        tx.change(case.tree.node_ref(case.labels[13]), NodeChange::Text("A deferred text edit".into()));
        let (_, delta) = case.tree.apply(tx.finish()).unwrap();
        project(&mut layout, &case.tree, &delta, &mut text, 300.0);
        assert_eq!(text.work().line_breaks, before);

        let scroll = case.tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: case.port,
            update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 400.0), clamped: false },
        });
        project(&mut layout, &case.tree, &scroll, &mut text, 300.0);
        assert_eq!(layout.local_content(case.labels[5]).unwrap().w, 300.0);
        assert!(!layout.meta[case.roots[5]].flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY));
        assert_eq!(layout.local_content(case.labels[13]).unwrap().w, 200.0);

        layout.set_live_resize(false);
        let now = Duration::from_secs(1);
        let interval = Duration::from_millis(16);
        let deadline = layout.resize_reconciliation_deadline(now, interval).unwrap();
        layout.begin_resize_reconciliation(now);
        project(&mut layout, &case.tree, &TreeDelta::default(), &mut text, 300.0);
        let pending = layout.deferred_resize.len();
        assert!(pending > 8);
        layout.begin_resize_reconciliation(deadline);
        project(&mut layout, &case.tree, &TreeDelta::default(), &mut text, 300.0);
        assert_eq!(layout.deferred_resize.len(), pending - 8);
        let deadline = layout.resize_reconciliation_deadline(deadline, interval).unwrap();
        layout.begin_resize_reconciliation(deadline);
        project(&mut layout, &case.tree, &TreeDelta::default(), &mut text, 300.0);
        assert!(layout.resize_reconciliation_deadline(deadline, interval).is_none());

        let mut cold = LayoutKernel::default();
        layout.copy_measure_inputs_to(&case.tree, &mut cold);
        let mut cold_text = TextEngine::new(false);
        project(&mut cold, &case.tree, &case.tree.initial_delta(), &mut cold_text, 300.0);
        settled_parity(&case, (&layout, &text), (&cold, &cold_text));
    }
}

#[test]
fn a_parked_slot_keeps_its_layout_until_reattach() {
    let mut case = fixture(4, 1, Roots::Slots, 12);
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    project(&mut layout, &case.tree, &case.delta, &mut text, 200.0);
    let slot = case.tree.node_ref(case.roots[1]);
    let mut tx = case.tree.transaction();
    tx.park(slot);
    let (_, delta) = case.tree.apply(tx.finish()).unwrap();
    project(&mut layout, &case.tree, &delta, &mut text, 200.0);
    assert!(layout.bounds(case.labels[1]).is_none());

    layout.set_live_resize(true);
    project(&mut layout, &case.tree, &TreeDelta::default(), &mut text, 300.0);
    assert!(layout.meta[case.roots[1]].flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY));
    assert_eq!(layout.layouts[case.labels[1]].size.width, 200.0);
    let mut tx = case.tree.transaction();
    tx.place(case.tree.node_ref(case.port), 1, slot);
    tx.change(slot, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(0.0, 80.0)))));
    let (_, delta) = case.tree.apply(tx.finish()).unwrap();
    project(&mut layout, &case.tree, &delta, &mut text, 300.0);
    assert!(!layout.meta[case.roots[1]].flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY));
    assert_eq!(layout.local_content(case.labels[1]).unwrap().w, 300.0);
}

#[test]
#[ignore = "manual release-mode M-series timing"]
fn measure_native_subtree_layout() {
    let case = fixture(8, 80, Roots::Slots, 50);
    let mut inline = LayoutKernel::default();
    let mut native = LayoutKernel::default();
    native.parallel = true;
    let mut inline_text = TextEngine::new(false);
    let mut native_text = TextEngine::new(false);
    project(&mut inline, &case.tree, &case.delta, &mut inline_text, 205.0);
    project(&mut native, &case.tree, &case.delta, &mut native_text, 205.0);
    let mut times = [Vec::new(), Vec::new()];
    let delta = TreeDelta::default();
    for index in 0..12 {
        let width = 215.0 + 5.0 * index as f32;
        let pairs = [(&mut inline, &mut inline_text), (&mut native, &mut native_text)];
        for (order, (layout, text)) in pairs.into_iter().enumerate() {
            let start = Instant::now();
            project(layout, &case.tree, &delta, text, width);
            times[order].push(start.elapsed());
        }
    }
    settled_parity(&case, (&inline, &inline_text), (&native, &native_text));
    for run in &mut times {
        run.sort_unstable();
    }
    let [inline_median, native_median] = times.map(|run| run[run.len() / 2]);
    eprintln!(
        "Subtree resize median, 8 slots × 80 paragraphs, 12 widths: inline {inline_median:?}, native {native_median:?}, {:.2}x, {} worker batches",
        inline_median.as_secs_f64() / native_median.as_secs_f64(),
        native.parallel_batches,
    );
}
