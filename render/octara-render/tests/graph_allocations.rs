//! Measure the warm graph compiler independently from GPU and scene allocations.

#![cfg(feature = "plan")]

use octara_render::graph::FilterGraph;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

#[path = "integration/fixtures.rs"]
mod fixtures;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn record() {
    let _ = COUNT.try_with(|count| count.set(count.get().map(|n| n + 1)));
}

// SAFETY: All operations forward the original request to System. The
// counter is allocation-free and applies only to this test's calling thread.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: Forward the caller's valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: Forward the caller's valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record();
        // SAFETY: System owns the allocation and receives its original layout.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: System owns the allocation and receives its original layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[test]
fn warmed_filter_graph_compilation_is_allocation_free() {
    let sizes = [[512, 128], [256, 64], [128, 32], [128, 32], [128, 32], [256, 64], [512, 128]];
    let mut graph = FilterGraph::default();
    let plan = graph.compile(sizes.into_iter(), 8);
    let unaliased = plan.graph.unaliased_bytes();
    let aliased = plan.graph.alias_bytes();
    drop(plan);
    assert_eq!((unaliased, aliased), (1_409_024, 720_896));
    let mut samples = [0_u128; 4000];
    COUNT.set(Some(0));
    for sample in &mut samples {
        let start = Instant::now();
        let plan = graph.compile(black_box(sizes).into_iter(), 8);
        black_box(plan.graph.alias_bytes());
        *sample = start.elapsed().as_nanos();
    }
    let allocations = COUNT.replace(None).expect("allocation count");
    assert_eq!(allocations, 0);
    samples.sort_unstable();
    eprintln!("filter scratch: {unaliased} to {aliased} bytes; {allocations} warm allocations; p99.9 {} ns", samples[3995]);
}

#[test]
fn warmed_transition_planner_reuses_all_storage() {
    use octara_model::{
        geometry::{Rect, Size},
        paint::{FrameScene, Item, PaintProgram, Part, TransitionPaint},
        theme::Color,
    };
    use octara_render::plan::{ChunkPlanCache, GlyphCache, PassBounds, PlannerScratch, TargetInfo, transition_composite_bounds};

    let source = Default::default();
    let rect = Rect::new(4.0, 6.0, 40.0, 26.0);
    let quad = fixtures::quad(rect, 3.0, Color::BLACK);
    let transition = TransitionPaint {
        source,
        mount: Default::default(),
        run: Default::default(),
        revision: 1,
        program: PaintProgram::new(()),
        opacity: 0.8,
        progress: 0.6,
    };
    let list = FrameScene::new(
        Size::new(80.0, 60.0),
        Color::WHITE,
        [
            Item::PushClip { source, rect, radius: [3.0; 4] },
            Item::PushTransition(transition),
            Item::Quad(quad),
            Item::PopLayer,
            Item::PopClip,
        ]
        .into_iter()
        .map(Part::item)
        .collect(),
    );
    let target = TargetInfo { extent: [160, 120], scale: 2.0, max_texture_dimension: 1024, copyable: true, encode_output: false };
    let mut scratch = PlannerScratch::default();
    let mut glyphs = GlyphCache::default();
    let mut chunks = ChunkPlanCache::default();
    let mut record = || {
        let plan = scratch.plan(black_box(&list), target, None, &mut glyphs, &mut chunks);
        assert!(!plan.spatial.retains_placement());
        plan.plan_transitions(target, |_, _, current, visible, _| {
            transition_composite_bounds(current, visible, PassBounds { origin: [6, 10], size: [70, 30] }, 2.0, target.scale)
        });
        assert_eq!(plan.passes.len(), 2);
        assert_eq!(plan.requests.receipts.len(), 1);
        assert_eq!(plan.bounds[0].size, [160, 120]);
        assert!(!plan.clips.nodes().is_empty());
        let plan = scratch.take_plan();
        scratch.recycle_plan(plan);
    };
    record();
    COUNT.set(Some(0));
    for _ in 0..1024 {
        record();
    }
    assert_eq!(COUNT.replace(None), Some(0));
}

#[test]
fn warmed_spatial_updates_reuse_offsets_and_writes() {
    use octara_model::{
        geometry::{Rect, Size, Vec2},
        identity::NodeId,
        paint::{ChunkRef, FrameScene, Item, Part, Quad, ScrollPlacement, ScrollPlacements},
        theme::Color,
    };
    use octara_render::plan::{ChunkPlanCache, GlyphCache, PlannerScratch, TargetInfo};
    use std::sync::Arc;

    let source = NodeId::new(1, 1).unwrap();
    let quad = Quad {
        source,
        rect: Rect::new(10.0, 20.0, 30.0, 15.0),
        radius: [0.0; 4],
        fill: Some(Color::BLACK),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    };
    let scroll = ChunkRef::new(Arc::from([Part::item(Item::Quad(quad))])).attached(ScrollPlacements::spatial_id(source), source);
    let offscreen = ChunkRef::new(Arc::from([
        Part::item(Item::PushLayer { source, opacity: 0.5 }),
        Part::item(Item::Quad(quad)),
        Part::item(Item::PopLayer),
    ]))
    .bounded(Rect::new(4000.0, 4000.0, 20.0, 20.0));
    let chunks: Arc<[ChunkRef]> = Arc::from([scroll, offscreen]);
    let frame = |y| {
        let mut scrolls = ScrollPlacements::default();
        scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(0.0, y), scrollbars: [None, None] }));
        FrameScene::from_chunks(Size::new(80.0, 60.0), Color::WHITE, chunks.clone(), scrolls)
    };
    let (before, after) = (frame(0.0), frame(-4.0));
    let target = TargetInfo { extent: [160, 120], scale: 2.0, max_texture_dimension: 1024, copyable: true, encode_output: false };
    let mut planner = PlannerScratch::default();
    planner.plan(&before, target, None, &mut GlyphCache::default(), &mut ChunkPlanCache::default());
    let mut table = planner.take_plan().spatial;
    assert!(table.retains_placement(), "the culled layer permits retained translation");
    let mut writes = Vec::new();
    let mut update = || {
        for (list, y) in [(&after, -8.0), (&before, 0.0)] {
            table.update_into(black_box(list), target.scale, &mut writes).expect("the geometry is still current");
            let [write] = writes.as_slice() else { panic!("exactly one translated slot") };
            assert_eq!(write.slot.translation(), Vec2::new(0.0, y));
        }
    };
    update();
    COUNT.set(Some(0));
    for _ in 0..512 {
        update();
    }
    assert_eq!(COUNT.replace(None), Some(0));
}

#[test]
fn warmed_atlas_sample_bindings_reuse_all_storage() {
    use octara_model::{
        geometry::{Point, Rect},
        paint::{Image, ImagePaint, Item},
        theme::Color,
    };
    use octara_render::plan::{
        TargetInfo,
        atlas::{AtlasAllocator, AtlasLimits, AtlasSampleScratch, SampleBinding},
        plan_frame,
    };

    let rect = Rect::new(0.0, 0.0, 2.0, 2.0);
    let image = ImagePaint {
        source: Default::default(),
        image: Image::rgba(2, 2, [0xff; 16]).sample(),
        rect,
        bounds: rect,
        radius: [0.0; 4],
        opacity: 1.0,
    };
    let target = TargetInfo { extent: [80, 60], scale: 1.0, max_texture_dimension: 4096, copyable: true, encode_output: false };
    let display = fixtures::list(
        (80.0, 60.0),
        Color::WHITE,
        [fixtures::glyphs("你", Point::new(8.0, 20.0), 18.0, Color::BLACK), Item::Image(image.clone()), Item::Image(image)],
    );
    let plan = plan_frame(&display, target);
    let requests = &plan.resources.samples;
    let limits = AtlasLimits { max_dimension: 4096, max_layers: 2 };
    let mut atlas = AtlasAllocator::default();
    let mut scratch = AtlasSampleScratch::default();
    atlas.begin_frame();
    atlas.prepare_samples_into(limits, requests, &[], &mut scratch).unwrap();
    let hints: [_; 3] = scratch.handles().try_into().expect("one binding per request");
    let [SampleBinding::Glyph(glyph), SampleBinding::Image(first), SampleBinding::Image(last)] = scratch.bindings() else {
        panic!("expected one glyph and two image bindings");
    };
    assert!(*first == *last);
    let (glyph, first) = (*glyph, *first);
    assert_ne!(atlas.upload_bytes(), 0);
    atlas.commit_uploads();
    atlas.finish_frame();
    let mut record = |hints: &[_]| {
        atlas.begin_frame();
        atlas.prepare_samples_into(limits, black_box(requests), hints, &mut scratch).unwrap();
        let [SampleBinding::Glyph(reused), SampleBinding::Image(left), SampleBinding::Image(right)] = scratch.bindings() else {
            panic!("expected one glyph and two image bindings");
        };
        assert!(*left == first && *right == first && *reused == glyph);
        assert_eq!(atlas.upload_bytes(), 0);
        atlas.finish_frame_realtime();
    };
    record(&hints);
    COUNT.set(Some(0));
    for _ in 0..512 {
        record(&[]);
        record(&hints);
    }
    assert_eq!(COUNT.replace(None), Some(0));
}
