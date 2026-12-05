use super::visual::check_pixel;
use octara_core::{
    model::{
        geometry::{Point, Size, Vec2, VirtualExtent, WindowViewport},
        identity::TreeId,
        style::{Overflow, ScrollbarVisibility, StyleProp},
    },
    runtime::HostEngine,
    tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta, arbiter::ScrollbarAxis, tables::AuthoredStyle},
};
use octara_inspect::driver::PaintedCapture;
use octara_pipeline::{NativeEngine, NativeEngineConfig, SampledFrame};
use octara_render::frame::{RamFrameWriter, assets::CpuAssetResolver};
use std::time::Duration;

fn style(mode: ScrollbarVisibility) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle {
        base: [
            StyleProp::Width(36.into()),
            StyleProp::Height(28.into()),
            StyleProp::OverflowX(Overflow::Scroll),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::Scrollbar(mode),
        ]
        .into_iter()
        .collect(),
        ..Default::default()
    }))
}

fn settle(engine: &mut NativeEngine, tree: &mut Tree, delta: &TreeDelta, viewport: WindowViewport, second: u64) {
    let now = Duration::from_secs(second);
    engine.project(tree, delta, viewport.clone(), now.as_secs_f64()).unwrap();
    engine.commit(tree, viewport, now);
}

fn check_bars(provider: &mut PaintedCapture, sample: &SampledFrame<'_>, expected: &[[f32; 4]]) {
    let mut writer = RamFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
    let mut resolver = CpuAssetResolver::default();
    sample.emit(&mut writer, &mut resolver).unwrap();
    let frame = writer.finish().unwrap();
    let view = frame.view();
    assert_eq!(view.streams.draws.iter().map(|draw| draw.bounds).collect::<Vec<_>>(), expected);
    assert_eq!(sample.next_deadline(), None);
    let assets = resolver.finish();
    let picture = provider.render(view, &assets).unwrap();
    for [x0, y0, x1, y1] in expected.iter().copied() {
        let x = (x0 + x1) as u32;
        let y = (y0 + y1) as u32;
        assert!(picture.pixel(x, y).unwrap()[3] > 100);
        check_pixel(&picture, (x0 * 2.0 - 2.0).max(0.0) as u32, y, [0; 4], 0);
        check_pixel(&picture, x, (y0 * 2.0 - 2.0).max(0.0) as u32, [0; 4], 0);
    }
    if expected.is_empty() {
        assert!(picture.rgba().iter().all(|&channel| channel == 0));
    }
}

pub(super) fn sampled_two_axis_scrollbars(provider: &mut PaintedCapture) {
    let viewport = WindowViewport { size: Size::new(36.0, 28.0), scale: 2.0, ..Default::default() };
    let mut tree = Tree::new(TreeId::new([12, 21], 1), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(ScrollbarVisibility::Always));
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(72.0, 56.0) })));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    delta.merge(tree.initial_delta());
    let scroll = |offset| RuntimeOp::UpdateScroll { node: port, update: ScrollUpdate::Resolve { offset, clamped: false } };
    delta.merge(tree.apply_runtime(scroll(Vec2::new(9.0, 14.0))));
    let mut engine = NativeEngine::new(NativeEngineConfig { transparent_window: true, ..Default::default() });
    settle(&mut engine, &mut tree, &delta, viewport.clone(), 0);

    let initial = [[29.0, 5.0, 34.0, 11.0], [4.5, 21.0, 14.5, 26.0]];
    {
        let sample = engine.sample(&tree, viewport.clone(), Duration::ZERO).unwrap();
        check_bars(provider, &sample, &initial);
    }
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), style(ScrollbarVisibility::Auto));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, &delta, viewport.clone(), 2);
    {
        let sample = engine.sample(&tree, viewport.clone(), Duration::from_secs(2)).unwrap();
        check_bars(provider, &sample, &[]);
    }
    let vertical = octara_core::tree::arbiter::ScrollbarKey { node: port, axis: ScrollbarAxis::Vertical };
    let horizontal = octara_core::tree::arbiter::ScrollbarKey { node: port, axis: ScrollbarAxis::Horizontal };
    assert!(engine.update_scrollbars(Some(vertical), Some(horizontal)));
    {
        let sample = engine.sample(&tree, viewport.clone(), Duration::from_secs(3)).unwrap();
        check_bars(provider, &sample, &initial);
        assert_eq!(sample.scrollbar_hit(Point::new(31.0, 8.0)).unwrap().key, vertical);
        assert_eq!(sample.scrollbar_hit(Point::new(7.0, 24.0)).unwrap().key, horizontal);
    }
    assert!(engine.update_scrollbars(Some(horizontal), Some(vertical)));
    let delta = tree.apply_runtime(scroll(Vec2::new(27.0, 21.0)));
    settle(&mut engine, &mut tree, &delta, viewport.clone(), 4);
    let sample = engine.sample(&tree, viewport, Duration::from_secs(4)).unwrap();
    check_bars(provider, &sample, &[[29.0, 6.5, 34.0, 12.5], [9.5, 21.0, 19.5, 26.0]]);
}
