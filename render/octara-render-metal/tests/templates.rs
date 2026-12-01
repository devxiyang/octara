//! Differential template mount oracle and release-mode mount microbenchmark.

#![cfg(any(target_os = "macos", all(target_os = "ios", target_abi = "sim")))]

use octara::model::{
    geometry::{LayoutBox, Point, Size, WindowViewport},
    input::ContactTarget,
};
use octara::prelude::*;
use octara::tree::TreeDelta;
use octara::{CommitOutput, HostEngine, NodeId, ProjectError, ProjectFeedback, Tree};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

const OFF: usize = usize::MAX;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(OFF);

struct Count;
#[global_allocator]
static ALLOCATOR: Count = Count;

// SAFETY: Every allocation is forwarded with its original pointer and layout.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_update(Relaxed, Relaxed, |count| (count != OFF).then(|| count + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, address: *mut u8, layout: Layout) {
        unsafe { System.dealloc(address, layout) }
    }

    unsafe fn realloc(&self, address: *mut u8, layout: Layout, bytes: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_update(Relaxed, Relaxed, |count| (count != OFF).then(|| count + 1));
        unsafe { System.realloc(address, layout, bytes) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_update(Relaxed, Relaxed, |count| (count != OFF).then(|| count + 1));
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[ui]
fn compiled() -> View {
    ::octara::view::col()
        .p(4)
        .gap(3)
        .test_id("panel")
        .label("Information")
        .child((
            ::octara::view::row().gap(2).child((
                ::octara::view::text("First").w(40).italic(true),
                ::octara::view::text("Second").w(60).underline(true),
                ::octara::view::text("Third"),
            )),
            ::octara::view::col().gap(1).opacity(0.7).child((
                ::octara::view::text("Details"),
                ::octara::view::text("Metrics").test_id("metrics"),
                ::octara::view::row().gap(1).child((
                    ::octara::view::text("Min"),
                    ::octara::view::text("Max"),
                    ::octara::view::text("Average"),
                )),
            )),
        ))
        .into_view()
}

#[ui]
fn direct() -> View {
    col()
        .p(4)
        .gap(3)
        .test_id("panel")
        .label("Information")
        .child((
            row().gap(2).child((text("First").w(40).italic(true), text("Second").w(60).underline(true), text("Third"))),
            col().gap(1).opacity(0.7).child((
                text("Details"),
                text("Metrics").test_id("metrics"),
                row().gap(1).child((text("Min"), text("Max"), text("Average"))),
            )),
        ))
        .into_view()
}

fn app() -> App {
    App::with_namespace([3, 13], |_, _| Box::new(NativeEngine::new(NativeEngineConfig::default())))
}

fn options() -> WindowOptions {
    WindowOptions {
        viewport: WindowViewport { size: Size::new(640.0, 480.0), scale: 2.0, safe_area: None, keyboard_inset: 0.0 },
        ..Default::default()
    }
}

#[test]
fn compiled_view_matches_retained_tree_and_native_layout() {
    let mut reference = app();
    let mut optimized = app();
    let a = reference.open_window(options(), |_| direct()).unwrap();
    let b = optimized.open_window(options(), |_| compiled()).unwrap();
    let a = reference.window(a).unwrap().runtime();
    let b = optimized.window(b).unwrap().runtime();
    let (left, right) = (a.tree(), b.tree());
    let nodes: Vec<_> = left.subtree(left.root()).collect();
    assert_eq!(nodes, right.subtree(right.root()).collect::<Vec<_>>());
    for node in nodes {
        let x = left.node(node).unwrap();
        let y = right.node(node).unwrap();
        assert_eq!((x.kind, x.flags, x.parent, x.present), (y.kind, y.flags, y.parent, y.present));
        assert_eq!(left.children(node), right.children(node));
        assert_eq!(left.layout_style(node), right.layout_style(node));
        assert_eq!(left.visual(node), right.visual(node));
        assert_eq!(left.text_style(node), right.text_style(node));
        assert_eq!(left.text(node).map(|text| &text.text), right.text(node).map(|text| &text.text));
        assert_eq!(format!("{:?}", left.semantics(node)), format!("{:?}", right.semantics(node)));
        assert_eq!(a.geometry(node), b.geometry(node));
    }
    assert_eq!(left.test_ids("metrics"), right.test_ids("metrics"));
    assert_eq!(left.test_ids("panel"), right.test_ids("panel"));
}

struct MountOnly;

impl HostEngine for MountOnly {
    fn project(&mut self, _: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        Ok(ProjectFeedback::default())
    }

    fn commit(&mut self) -> CommitOutput {
        CommitOutput::default()
    }

    fn rollback(&mut self) {}

    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }

    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }
}

#[test]
#[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
fn template_mount_cost() {
    const SAMPLES: usize = 150;
    const SUBTREES: usize = 20;
    let mount =
        |app: &mut App, build: fn() -> View| app.open_window(options(), move |_| col().children((0..SUBTREES).map(|_| build()))).unwrap();
    let measure = |app: &mut App, build| {
        ALLOCATIONS.store(0, Relaxed);
        let start = Instant::now();
        let window = black_box(mount(app, build));
        let result = (start.elapsed(), ALLOCATIONS.swap(OFF, Relaxed));
        app.close_window(window).unwrap();
        result
    };
    let run = |name, a: &mut App, b: &mut App| {
        for (app, build) in [(&mut *a, direct as fn() -> View), (&mut *b, compiled as fn() -> View)] {
            let warm = mount(app, build);
            app.close_window(warm).unwrap();
        }
        let mut baseline = Vec::with_capacity(SAMPLES);
        let mut hoisted = Vec::with_capacity(SAMPLES);
        for index in 0..SAMPLES {
            if index % 2 == 0 {
                baseline.push(measure(a, direct));
                hoisted.push(measure(b, compiled));
            } else {
                hoisted.push(measure(b, compiled));
                baseline.push(measure(a, direct));
            }
        }
        baseline.sort_unstable();
        hoisted.sort_unstable();
        let (direct, direct_allocs) = baseline[SAMPLES / 2];
        let (compiled, compiled_allocs) = hoisted[SAMPLES / 2];
        eprintln!(
            "{SUBTREES} subtrees per {name} mount: builder {direct:?}, {direct_allocs} allocations; template {compiled:?}, {compiled_allocs} allocations; {:.2}x",
            direct.as_secs_f64() / compiled.as_secs_f64(),
        );
        assert!(compiled_allocs < direct_allocs);
    };
    run("retained-tree", &mut App::new(|_, _| Box::new(MountOnly)), &mut App::new(|_, _| Box::new(MountOnly)));
    run("native", &mut app(), &mut app());
}
