#![cfg(feature = "paint")]

use octara_core::model::geometry::{Size, Vec2, WindowViewport};
use octara_core::model::identity::{NodeId, TreeId};
use octara_core::model::style::{FlexDirection, Length, Overflow, StyleProp};
use octara_core::model::text::Wrap;
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

struct CountingAllocator;

thread_local! {
    static ALLOCS: Cell<Option<usize>> = const { Cell::new(None) };
    static FREES: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record() {
    let _ = ALLOCS.try_with(|calls| {
        calls.update(|count| count.map(|count| count + 1));
    });
}

// SAFETY: All operations forward the original pointer and layout to System.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: The caller provides the allocation layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: The caller provides the allocation layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = FREES.try_with(|calls| calls.update(|count| count.map(|count| count + 1)));
        // SAFETY: The pointer and layout belong to System.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record();
        // SAFETY: The original allocation and layout belong to System.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn style(props: &[StyleProp]) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.iter().cloned().collect(), ..Default::default() }))
}

fn fixture(responsive: bool) -> (Tree, NativeEngine, WindowViewport, [NodeId; 3]) {
    use StyleProp::*;

    let width = if responsive { Length::Pct(1.0) } else { 320.into() };
    let mut tree = Tree::new(TreeId::new([41, 2], 1), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(&[Height(240.into()), Width(width), Direction(FlexDirection::Column), OverflowY(Overflow::Scroll)]));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let mut paragraphs = Vec::new();
    for i in 0..192 {
        let block = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(block, style(&[Height(36.into()), Width(width), Shrink(0.0), Contain(octara_core::model::style::Contain::STRICT)]));
        let paragraph = tx
            .create(NodeSpec::new(NodeContent::Text("A streaming document block with long words that wrap on a narrow viewport.".into())));
        tx.change(paragraph, style(&[TextWrap(Wrap::Words)]));
        tx.place(port, i, block);
        tx.place(block, 0, paragraph);
        paragraphs.push(paragraph);
    }
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    let active = receipt.node(paragraphs[1]).unwrap();
    let untouched = receipt.node(paragraphs[2]).unwrap();
    let viewport = WindowViewport { size: Size::new(360.0, 260.0), scale: 1.0, ..Default::default() };
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_parallel_layout();
    engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    engine.commit(&mut tree, viewport.clone(), Duration::ZERO);

    (tree, engine, viewport, [port, active, untouched])
}

#[test]
fn streamed_text_stays_within_the_active_block_and_warm_scroll_stays_allocation_free() {
    let (mut tree, mut engine, viewport, [port, active, untouched]) = fixture(false);
    let unchanged = tree.node_geometry(untouched).copied();
    let mut content = "A streaming document block".to_owned();
    for chunk in [" gains", " a new", " word", " one chunk", " at a time."] {
        content.push_str(chunk);
        let mut tx = tree.transaction();
        tx.change(tree.node_ref(active), NodeChange::Text(content.clone().into()));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        let before = engine.layout_work();
        engine.project(&tree, &delta, viewport.clone(), 0.01).unwrap();
        engine.commit(&mut tree, viewport.clone(), Duration::from_millis(10));
        let after = engine.layout_work();
        assert_eq!(after.computes - before.computes, 1);
        assert!(after.frames - before.frames <= 2);
        assert_eq!(tree.node_geometry(untouched).copied(), unchanged);
    }

    const WARM: usize = 64;
    const SAMPLES: usize = 256;
    let mut timings = [0; SAMPLES];
    let mut peak = 0;
    let mut peak_frees = 0;
    for frame in 0..WARM + SAMPLES {
        let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: port,
            update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, (frame % 128) as f32), clamped: false },
        });
        let now = Duration::from_millis(16 * frame as u64 + 20);
        let before = engine.layout_work();
        let start = Instant::now();
        if frame >= WARM {
            ALLOCS.set(Some(0));
            FREES.set(Some(0));
        }
        engine.project(&tree, &delta, viewport.clone(), now.as_secs_f64()).unwrap();
        engine.commit(&mut tree, viewport.clone(), now);
        if frame >= WARM {
            peak = peak.max(ALLOCS.replace(None).unwrap());
            peak_frees = peak_frees.max(FREES.replace(None).unwrap());
            timings[frame - WARM] = start.elapsed().as_nanos();
        }
        assert_eq!(engine.layout_work().computes, before.computes);
    }
    assert_eq!(peak, 0);
    assert_eq!(peak_frees, 0);
    timings.sort_unstable();
    let p99 = timings[(SAMPLES * 99).div_ceil(100) - 1];
    eprintln!("warm scroll projection and publication: P99 {p99} ns, peak {peak} allocations and {peak_frees} frees");
    if !cfg!(debug_assertions) {
        assert!(p99 < 1_000_000);
    }
}

#[test]
#[ignore = "M-series release-mode performance gate"]
fn measure_streaming_live_resize_and_warm_scroll() {
    const WARM: usize = 48;
    const SAMPLES: usize = 256;
    let (mut tree, mut engine, viewport, [port, active, _]) = fixture(true);
    let mut content = "The active block".to_owned();
    for (lane, mode) in ["streaming", "live resize", "warm scroll"].into_iter().enumerate() {
        engine.set_live_resize(mode == "live resize");
        let mut timings = [0; SAMPLES];
        let mut allocs = [0; SAMPLES];
        let mut updates_allocated = [0; SAMPLES];
        let before = engine.layout_work();
        let before_text = engine.text_work();
        for i in 0..WARM + SAMPLES {
            let measured = i >= WARM;
            let now = Duration::from_millis(((lane * (WARM + SAMPLES) + i) as u64 + 1) * 16);
            let start = Instant::now();
            ALLOCS.set(Some(0));
            let viewport = if mode == "live resize" {
                WindowViewport { size: Size::new(300.0 + (i % 32) as f32 * 3.0, 260.0), ..viewport.clone() }
            } else {
                viewport.clone()
            };
            let delta = match mode {
                "streaming" => {
                    content.push_str(" more");
                    let mut tx = tree.transaction();
                    tx.change(tree.node_ref(active), NodeChange::Text(content.clone().into()));
                    tree.apply(tx.finish()).unwrap().1
                }
                "warm scroll" => tree.apply_runtime(RuntimeOp::UpdateScroll {
                    node: port,
                    update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, (i % 128) as f32), clamped: false },
                }),
                _ => Default::default(),
            };
            let update_count = ALLOCS.replace(Some(0)).unwrap();
            engine.project(&tree, &delta, viewport.clone(), now.as_secs_f64()).unwrap();
            engine.commit(&mut tree, viewport, now);
            let projection_count = ALLOCS.replace(None).unwrap();
            let elapsed = start.elapsed().as_nanos();
            if measured {
                timings[i - WARM] = elapsed;
                updates_allocated[i - WARM] = update_count;
                allocs[i - WARM] = projection_count;
            }
        }
        timings.sort_unstable();
        allocs.sort_unstable();
        updates_allocated.sort_unstable();
        let after = engine.layout_work();
        let after_text = engine.text_work();
        let p99 = (SAMPLES * 99).div_ceil(100) - 1;
        eprintln!(
            "{mode}: P99 {} ns, projection heap calls median/P99/max {}/{}/{}, input update heap calls P99 {}, {} computes and {} line breaks in {} frames",
            timings[p99],
            allocs[SAMPLES / 2],
            allocs[p99],
            allocs[SAMPLES - 1],
            updates_allocated[p99],
            after.computes - before.computes,
            after_text.line_breaks - before_text.line_breaks,
            WARM + SAMPLES,
        );
        if !cfg!(debug_assertions) {
            assert!(timings[p99] < 1_000_000, "{mode} exceeded the P99 CPU budget");
        }
        if mode == "warm scroll" {
            assert_eq!(allocs[SAMPLES - 1], 0, "warm scroll projection allocated");
            assert_eq!(updates_allocated[SAMPLES - 1], 0, "warm scroll tree updates allocated");
        }
    }
}
