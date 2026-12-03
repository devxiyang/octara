use octara_core::model::geometry::{LayoutBox, Point, Rect, Size, SlotOrigin, VirtualExtent};
use octara_core::model::style::StyleProp;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeGeometry, NodeGeometryContext, NodeSpec, Retirement, Tree, TreeId};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|calls| {
        if let Some(count) = calls.get() {
            calls.set(Some(count + 1));
        }
    });
}

// SAFETY: Allocation arguments are forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: The caller provides the layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: The caller provides the layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: The pointer was allocated by System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: The original allocation belongs to System.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn child_orders_geometry_and_containment_share_dense_slots() {
    let mut tree = Tree::new(TreeId::new([5, 17], 1), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    let fixed = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(200.0, 800.0) })));
    tx.change(row, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(0.0, 40.0)))));
    tx.change(row, NodeChange::Style(Box::new(AuthoredStyle { base: [StyleProp::ZIndex(1)].into_iter().collect(), ..Default::default() })));
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, row);
    tx.place(port, 1, fixed);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [port, row, fixed] = [port, row, fixed].map(|node| receipt.node(node).unwrap());
    let geometry = NodeGeometry {
        layout: LayoutBox { rect: Rect::new(0.0, 0.0, 200.0, 100.0), ..Default::default() },
        bounds: Rect::new(10.0, 50.0, 200.0, 100.0),
    };
    let clip = Rect::new(10.0, 10.0, 200.0, 120.0);
    let viewport = Rect::new(0.0, 0.0, 320.0, 320.0);
    tree.publish_node_geometry(tree.root(), Some((NodeGeometry { bounds: viewport, ..Default::default() }, Default::default())));
    tree.publish_node_geometry(
        port,
        Some((
            NodeGeometry { bounds: clip, ..Default::default() },
            NodeGeometryContext {
                clip_axes: [true; 2],
                local_client: Rect::new(0.0, 0.0, clip.w, clip.h),
                scroll_offset: Some(Default::default()),
                ..Default::default()
            },
        )),
    );
    tree.publish_node_geometry(
        row,
        Some((geometry, NodeGeometryContext { clip_parent: Some(port), scroll_parent: Some(port), ..Default::default() })),
    );

    ALLOCATIONS.set(Some(0));
    assert_eq!(black_box(tree.children(port)), &[row, fixed]);
    assert_eq!(tree.first_child(port), Some(row));
    assert_eq!(tree.next_sibling(row), Some(fixed));
    assert_eq!(tree.node_spatial_id(row), Some(row.index()));
    assert_eq!(black_box(tree.layout_children(port)), &[fixed]);
    assert!(tree.paint_children(port).eq([fixed, row]));
    assert!(tree.paint_subtree_rev(port).eq([row, fixed, port]));
    assert!(tree.paint_walk(port).eq([(port, false), (fixed, false), (fixed, true), (row, false), (row, true), (port, true)]));
    assert!(tree.subtree(port).eq([port, row, fixed]));
    assert!(tree.is_within(row, port));
    assert_eq!(tree.node_geometry(row), Some(&geometry));
    assert_eq!(tree.node_clip(row), Some(clip));
    assert!(tree.node_clip(row).unwrap().contains(Point::new(30.0, 60.0)));
    let allocations = ALLOCATIONS.replace(None).unwrap();
    assert_eq!(allocations, 0);

    let layout_revision = tree.layout_children_revision(port);
    let mut tx = tree.transaction();
    tx.park(tree.node_ref(row));
    let (_, _) = tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.layout_children_revision(port), layout_revision);
    assert_eq!(tree.layout_children(port), &[fixed]);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(row), Retirement::Destroy);
    tree.apply(tx.finish()).unwrap();
    let mut tx = tree.transaction();
    let replacement = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(port), 0, replacement);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let replacement = receipt.node(replacement).unwrap();
    assert_eq!(replacement.index(), row.index());
    assert_ne!(replacement.generation(), row.generation());
    assert!(tree.node_geometry(row).is_none() && tree.node_geometry(replacement).is_none());
    assert!(tree.node_clip(replacement).is_none());
    assert_ne!(tree.layout_children_revision(port), layout_revision);
    assert_eq!(tree.layout_children(port), &[replacement, fixed]);
}
