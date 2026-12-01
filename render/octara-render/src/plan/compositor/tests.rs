use super::*;
use crate::plan::{ChunkPlanCache, GlyphCache, PlannerScratch, TargetInfo};
use octara_model::geometry::Rect;
use octara_model::paint::ScrollPlacement;

#[test]
fn retained_rows_keep_generations_and_earliest_placement_aliases() {
    let previous = NodeId::new(71, 2).unwrap();
    let current = previous.next_generation().unwrap();
    let stale = current.next_generation().unwrap();
    let old = SpatialId::Entity(previous, SpatialPart::Content);
    let live = SpatialId::Entity(current, SpatialPart::Content);
    let text = SpatialId::Entity(current, SpatialPart::Text);
    let run = SpatialId::Run(u32::MAX);
    let mut rows = SpatialRows::default();
    for id in [SpatialId::Inherited, old, live, old, old, text, run] {
        rows.insert(id);
    }
    let mut offsets = [CompositorSlot::IDENTITY; 7];
    offsets[4] = CompositorSlot::translated(5.0, 0.0);

    assert_eq!(rows.row(&offsets, old, Vec2::default()), Some(1));
    assert_eq!(rows.row(&offsets, live, Vec2::default()), Some(2));
    assert_eq!(rows.row(&offsets, old, Vec2::new(5.0, 0.0)), Some(4));
    assert_eq!(rows.row(&offsets, text, Vec2::default()), Some(5));
    assert_eq!(rows.row(&offsets, run, Vec2::default()), Some(6));
    assert_eq!(rows.row(&offsets, SpatialId::Entity(stale, SpatialPart::Content), Vec2::default()), None);
}

#[test]
fn scrolling_an_omitted_layer_into_view_invalidates_retained_placement() {
    let source = NodeId::new(2, 1).unwrap();
    let layer = ChunkRef::new(Arc::from([Part::item(Item::PushLayer { source, opacity: 0.5 }), Part::item(Item::PopLayer)]))
        .bounded(Rect::new(200.0, 8.0, 20.0, 20.0));
    let content = ChunkRef::new(Arc::from([Part::Chunk(layer)])).attached(ScrollPlacements::spatial_id(source), source);
    let chunks: Arc<[ChunkRef]> = Arc::from([content]);
    let scene = |x| {
        let mut scrolls = ScrollPlacements::default();
        scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(x, 0.0), scrollbars: [None, None] }));
        FrameScene::from_chunks(Size::new(80.0, 60.0), Color::WHITE, chunks.clone(), scrolls)
    };
    let before = scene(0.0);
    let after = scene(-180.0);
    let target = TargetInfo { extent: [80, 60], scale: 1.0, max_texture_dimension: 1024, copyable: true, encode_output: false };
    let mut planner = PlannerScratch::default();
    let mut glyphs = GlyphCache::default();
    let mut cache = ChunkPlanCache::default();
    let first = planner.plan(&before, target, None, &mut glyphs, &mut cache);
    assert!(first.spatial.retains_placement());
    assert_eq!(first.passes.len(), 1);
    assert!(first.spatial.update_into(&after, target.scale, &mut Vec::new()).is_none());
    let next = planner.plan(&after, target, None, &mut glyphs, &mut cache);
    assert!(!next.spatial.retains_placement());
    assert_eq!(next.passes.len(), 2);
}
