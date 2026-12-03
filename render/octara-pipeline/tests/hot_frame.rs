#![cfg(feature = "paint")]

use octara_core::model::geometry::{Point, Size, Vec2, WindowViewport};
use octara_core::model::identity::TreeId;
use octara_core::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
use octara_core::model::style::{FlexDirection, Overflow, Position, StyleProp};
use octara_core::model::theme::{Color, Fill, rgb};
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_render::abi::{MOTION_MOMENTUM, PrimKind, SolidPayload};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use std::time::Instant;

struct CountingAllocator;

// This integration-test process runs a single allocation measurement at a time.
const INACTIVE: usize = usize::MAX;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(INACTIVE);
static MEASUREMENT: Mutex<()> = Mutex::new(());

fn record() {
    let _ = ALLOCATIONS.try_update(Relaxed, Relaxed, |count| (count != INACTIVE).then(|| count + 1));
}

// SAFETY: The wrapper forwards each operation to the system allocator with its original layout.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: The caller supplies the layout required by GlobalAlloc.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: The caller supplies the layout required by GlobalAlloc.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Every allocation comes from System with the caller's layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record();
        // SAFETY: The original allocation and layout both belong to System.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn warm_frame_paint_and_hit_testing_do_not_allocate() {
    let _measurement = MEASUREMENT.lock().unwrap();
    let mut tree = Tree::new(TreeId::new([3, 5], 1), Default::default());
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    for index in 0..4096 {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        let props = [
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(((index % 64) * 24).into()),
            StyleProp::Top(((index / 64) * 24).into()),
            StyleProp::Width(20.into()),
            StyleProp::Height(20.into()),
            StyleProp::background(Some(Fill::Solid(Color::BLACK.into()))),
        ];
        tx.change(node, NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() })));
        tx.place(root, index as usize, node);
    }
    let (_, mounted) = tree.apply(tx.finish()).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = NativeEngine::new(NativeEngineConfig::default());
    let viewport = WindowViewport { size: Size::new(1536.0, 1536.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 };
    engine.project(&tree, &initial, viewport, 0.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.0));
    let delta = TreeDelta::default();
    for frame in 1..=4 {
        engine.project(&tree, &delta, viewport, frame as f64).unwrap();
        engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(frame as f64));
    }

    let point = Point::new(12.0, 12.0);
    assert!(engine.hit_test(&tree, point).and_then(|target| target.hit.node()).is_some_and(|node| node != tree.root()));
    let mut frame_allocations = 0;
    for frame in 5..=20 {
        ALLOCATIONS.store(0, Relaxed);
        engine.project(&tree, &delta, viewport, frame as f64).unwrap();
        engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(frame as f64));
        frame_allocations += ALLOCATIONS.swap(INACTIVE, Relaxed);
    }
    let iterations = 512;
    let start = Instant::now();
    ALLOCATIONS.store(0, Relaxed);
    for _ in 0..iterations {
        black_box(engine.hit_test(&tree, black_box(point)));
    }
    let hit_allocations = ALLOCATIONS.swap(INACTIVE, Relaxed);
    eprintln!(
        "4096 nodes, 16 warm projections: {frame_allocations} allocations; {iterations} hit tests: {hit_allocations} allocations, {:.0} ns/hit",
        start.elapsed().as_nanos() as f64 / f64::from(iterations)
    );
    assert_eq!(frame_allocations, 0);
    assert_eq!(hit_allocations, 0);
}

#[test]
fn warm_scroll_and_edit_allocations() {
    warm_scroll_and_edit(128, None);
}

#[test]
#[ignore = "run in release on the M4 benchmark host"]
fn warm_ten_thousand_row_scroll_and_edit() {
    warm_scroll_and_edit(10_000, Some(1_000_000));
}

fn warm_scroll_and_edit(row_count: usize, p99_ceiling: Option<u64>) {
    // The scroll lane leaves an auto scrollbar active. Warm the edit lane
    // through its fade before sampling isolated style changes.
    const WARMUP: u32 = 128;
    const SAMPLES: usize = 1024;
    const FRAME_BUDGET_NS: u64 = 8_333_333;

    let _measurement = MEASUREMENT.lock().unwrap();
    let mut tree = Tree::new(TreeId::new([3, 5], 1), Default::default());
    let style =
        |props: &[StyleProp]| NodeChange::Style(Box::new(AuthoredStyle { base: props.iter().cloned().collect(), ..Default::default() }));
    let color_at = |frame: u32| rgb(frame.wrapping_mul(0x0a32_5f19) & 0xffffff);
    let target_style = |color: Color| {
        style(&[
            StyleProp::Width(28.into()),
            StyleProp::Height(28.into()),
            StyleProp::Shrink(0.0),
            StyleProp::background(Some(Fill::Solid(color.into()))),
        ])
    };
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let scroll = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        scroll,
        style(&[
            StyleProp::Height(320.into()),
            StyleProp::Shrink(0.0),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowY(Overflow::Scroll),
        ]),
    );
    tx.place(root, 0, scroll);
    for index in 0..row_count {
        let row = tx.create(NodeSpec::new(NodeContent::Text(format!("Row {index}").into())));
        tx.change(row, style(&[StyleProp::Height(20.into()), StyleProp::Shrink(0.0)]));
        tx.place(scroll, index, row);
    }
    let target = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(target, target_style(color_at(u32::MAX)));
    tx.place(root, 1, target);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let (scroll, target) = (receipt.node(scroll).unwrap(), receipt.node(target).unwrap());
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let viewport = WindowViewport { size: Size::new(480.0, 480.0), scale: 2.0, safe_area: None, keyboard_inset: 0.0 };
    let mut engine = NativeEngine::new(NativeEngineConfig::default());
    engine.project(&tree, &initial, viewport, 0.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.0));
    assert!(engine.scroll_range(scroll).unwrap().max.y > 400.0);
    let target_page = engine
        .with_gpu_scene(|projection, _| {
            projection.scene.page_order().iter().copied().find(|&page| projection.page_source(page, 0) == Some(target))
        })
        .flatten()
        .unwrap();
    let initial_revision = engine.with_gpu_scene(|projection, _| projection.scene.page_revision(target_page)).unwrap();

    for (phase, name) in ["scroll", "style edit"].into_iter().enumerate() {
        let mut timings = [0u64; SAMPLES];
        let mut max_allocations = 0;
        for frame in 0..WARMUP + SAMPLES as u32 {
            let offset = 1.0 + (frame.wrapping_mul(13) % 400) as f32;
            let color = color_at(frame);
            let delta = if phase == 0 {
                tree.apply_runtime(RuntimeOp::UpdateScroll {
                    node: scroll,
                    update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, offset), clamped: false },
                })
            } else {
                let mut tx = tree.transaction();
                tx.change(tree.node_ref(target), target_style(color));
                tree.apply(tx.finish()).unwrap().1
            };
            let measured = frame >= WARMUP;
            if measured {
                ALLOCATIONS.store(0, Relaxed);
            }
            let now = 0.01 + (phase * (WARMUP as usize + SAMPLES) + frame as usize) as f64 / 120.0;
            let start = Instant::now();
            let projected = engine.project(&tree, &delta, viewport, now);
            engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.0));
            let observed = engine.with_gpu_scene(|projection, _| projection.scene.scene_revision()).unwrap();
            black_box(observed);
            let elapsed = start.elapsed();
            if measured {
                max_allocations = max_allocations.max(ALLOCATIONS.swap(INACTIVE, Relaxed));
                timings[(frame - WARMUP) as usize] = elapsed.as_nanos() as u64;
            }
            let feedback = projected.unwrap();
            assert!(feedback.updates.is_empty());
            assert!(feedback.replies.is_empty());
            engine
                .with_gpu_scene(|projection, _| {
                    if phase == 0 {
                        assert_eq!(projection.scene.spatial_nodes[scroll.index() as usize].local_scroll[1], offset);
                        assert_eq!(projection.scene.page_revision(target_page), initial_revision);
                    } else {
                        let expected = u32::from_le_bytes(color.to_rgba8().to_u8_array());
                        assert!(projection.primitives().any(|(source, header, payload)| {
                            source == Some(target)
                                && header.kind() == Some(PrimKind::SolidOpaque)
                                && SolidPayload::from(*payload).color == expected
                        }));
                    }
                })
                .unwrap();
        }
        timings.sort_unstable();
        let p99 = timings[(SAMPLES * 99).div_ceil(100) - 1];
        let p999 = timings[(SAMPLES * 999).div_ceil(1000) - 1];
        eprintln!("{row_count} rows, warm {name}: {max_allocations} allocations/frame max, p99 {p99} ns, p99.9 {p999} ns");
        assert_eq!(max_allocations, 0, "{name} allocated during projection, publication, or host sampling");
        if !cfg!(debug_assertions) {
            if let Some(ceiling) = p99_ceiling {
                assert!(p99 < ceiling, "{name} exceeded the P99 CPU budget: {p99} ns");
            }
            assert!(p999 <= FRAME_BUDGET_NS, "{name} exceeds 120 Hz frame budget: {p999} ns");
        }
    }
    let track = ScrollTrack::Decay { origin: Vec2::new(0.0, 200.0), velocity: Vec2::new(0.0, 100.0), rate_per_ms: 0.998, start_s: 20.0 };
    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: scroll,
        update: ScrollUpdate::Motion {
            state: ScrollState { offset: track.sample(20.0).0, activity: ScrollActivity::Momentum, ..ScrollState::default() },
            track: Some(ActiveScrollTrack { track, horizon_time: 22.0 }),
        },
    });
    engine.project(&tree, &delta, viewport, 20.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(20.0));
    let motion = engine
        .with_gpu_scene(|projection, _| {
            let port = projection.scene.spatial_nodes[scroll.index() as usize];
            projection.scene.tracks[port.track_offset_id as usize]
        })
        .unwrap();
    assert_eq!(motion.kind, MOTION_MOMENTUM);
    assert_eq!(motion.start_time_s, 20.0);
    assert_eq!(motion.duration_s, 2.0);
    let revision = engine.with_gpu_scene(|projection, _| projection.scene.page_revision(target_page)).unwrap();
    let mut max_allocations = 0;
    for index in 0..WARMUP as usize + SAMPLES {
        let measured = index >= WARMUP as usize;
        if measured {
            ALLOCATIONS.store(0, Relaxed);
        }
        engine
            .with_gpu_scene(|projection, _| {
                assert_eq!(projection.scene.page_revision(target_page), revision);
                black_box(&projection.scene.tracks);
            })
            .unwrap();
        if measured {
            max_allocations = max_allocations.max(ALLOCATIONS.swap(INACTIVE, Relaxed));
        }
    }
    assert_eq!(max_allocations, 0);
}
