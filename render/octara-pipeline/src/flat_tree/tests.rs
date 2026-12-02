use super::*;
use octara_model::geometry::{Size, Vec2, WindowViewport};
use octara_model::style::{Overflow, Position, Radius, StyleProp, Transform3D};
use octara_tree::tables::AuthoredStyle;
use octara_tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, TreeId};

struct Projection {
    flat: FlatTree,
    layout: LayoutKernel,
    text: TextEngine,
}

impl Projection {
    fn new() -> Self {
        Self { flat: FlatTree::default(), layout: LayoutKernel::default(), text: TextEngine::new(false) }
    }

    fn project(&mut self, tree: &Tree, delta: &TreeDelta) {
        let viewport = WindowViewport { size: Size::new(1024.0, 256.0), ..Default::default() };
        self.text.begin_stage();
        self.layout.project(tree, delta, viewport, &mut self.text);
        self.flat.project(tree, delta, &self.layout, None);
    }

    fn commit(&mut self) {
        self.layout.commit_stage();
        self.text.commit_stage();
        self.flat.commit();
    }

    fn rollback(&mut self) {
        self.layout.rollback_stage();
        self.text.rollback_stage();
        self.flat.rollback();
    }

    fn hit(&self, tree: &Tree, x: f32, y: f32) -> Option<NodeId> {
        self.flat.hit(tree, &self.layout, &self.text, Point::new(x, y))
    }
}

fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
}

fn bounds(x: i32, y: i32, size: i32) -> [StyleProp; 5] {
    [
        StyleProp::Position(Position::Absolute),
        StyleProp::Left(x.into()),
        StyleProp::Top(y.into()),
        StyleProp::Width(size.into()),
        StyleProp::Height(size.into()),
    ]
}

fn siblings() -> (Tree, TreeDelta, Vec<NodeId>) {
    let mut tree = Tree::new(TreeId::new([31, 71], 1), Default::default());
    let mut tx = tree.transaction();
    let nodes: Vec<_> = (0..30)
        .map(|index| {
            let node = tx.create(NodeSpec::new(NodeContent::Box));
            tx.change(node, style(bounds(index * 16, 0, 12)));
            tx.place(tree.node_ref(tree.root()), index as usize, node);
            node
        })
        .collect();
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let nodes = nodes.into_iter().map(|node| receipt.node(node).unwrap()).collect();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    (tree, initial, nodes)
}

fn move_nodes(tree: &mut Tree, nodes: &[NodeId], start: i32) -> TreeDelta {
    let mut tx = tree.transaction();
    for (index, &node) in nodes.iter().enumerate() {
        tx.change(tree.node_ref(node), style(bounds(start + index as i32 * 16, 0, 12)));
    }
    tree.apply(tx.finish()).unwrap().1
}

#[test]
fn rollback_after_a_staged_hit_restores_committed_geometry_with_a_patch() {
    let (mut tree, initial, nodes) = siblings();
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics::default());
    projection.commit();
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { lazy_skips: 1, ..Default::default() });
    assert_eq!(projection.hit(&tree, 2.0, 2.0), Some(nodes[0]));

    let delta = move_nodes(&mut tree, &nodes[..1], 640);
    projection.project(&tree, &delta);
    projection.commit();
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 1, nodes_patched: 0, lazy_skips: 2 });

    let delta = move_nodes(&mut tree, &nodes[1..2], 680);
    projection.project(&tree, &delta);
    let oracle = projection.flat.fork_for_layout_check();
    assert_eq!(oracle.hit(&tree, &projection.layout, &projection.text, Point::new(682.0, 2.0)), Some(nodes[1]));
    assert_eq!(oracle.metrics().nodes_patched, 2);
    assert_eq!(projection.flat.metrics().nodes_patched, 0);
    assert_eq!(projection.hit(&tree, 642.0, 2.0), Some(nodes[0]));
    assert_eq!(projection.hit(&tree, 682.0, 2.0), Some(nodes[1]));
    assert_eq!(projection.flat.metrics().nodes_patched, 2);

    let delta = move_nodes(&mut tree, &nodes[2..3], 720);
    projection.project(&tree, &delta);
    projection.rollback();
    assert_eq!(projection.hit(&tree, 642.0, 2.0), Some(nodes[0]));
    assert_eq!(projection.hit(&tree, 18.0, 2.0), Some(nodes[1]));
    assert_eq!(projection.hit(&tree, 34.0, 2.0), Some(nodes[2]));
    assert_eq!(projection.hit(&tree, 682.0, 2.0), Some(tree.root()));
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 1, nodes_patched: 3, lazy_skips: 2 });
}

#[test]
fn rollback_of_an_indexed_topology_keeps_the_committed_pending_geometry() {
    let (mut tree, initial, nodes) = siblings();
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    projection.commit();
    assert_eq!(projection.hit(&tree, 2.0, 2.0), Some(nodes[0]));

    let delta = move_nodes(&mut tree, &nodes[..1], 640);
    projection.project(&tree, &delta);
    projection.commit();

    let mut tx = tree.transaction();
    let overlay = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(overlay, style(bounds(640, 0, 12)));
    tx.place(tree.node_ref(tree.overlay_root()), 0, overlay);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    projection.project(&tree, &delta);
    assert_eq!(projection.hit(&tree, 642.0, 2.0), receipt.node(overlay));

    projection.rollback();
    assert_eq!(projection.hit(&tree, 642.0, 2.0), Some(nodes[0]));
    assert_eq!(projection.hit(&tree, 2.0, 2.0), Some(tree.root()));
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 3, nodes_patched: 0, lazy_skips: 2 });
}

#[test]
fn a_quarter_of_the_topology_requires_a_lazy_rebuild() {
    let (mut tree, initial, nodes) = siblings();
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    projection.commit();
    projection.hit(&tree, 2.0, 2.0);
    let delta = move_nodes(&mut tree, &nodes[..8], 640);
    projection.project(&tree, &delta);
    projection.commit();
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 1, nodes_patched: 0, lazy_skips: 2 });
    assert_eq!(projection.hit(&tree, 642.0, 2.0), Some(nodes[0]));
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 2, nodes_patched: 0, lazy_skips: 2 });
}

#[test]
fn stacking_rebuild_keeps_a_clean_subtree_contiguous_across_blocks() {
    let mut tree = Tree::new(TreeId::new([31, 71], 4), Default::default());
    let mut tx = tree.transaction();
    let branch = tx.create(NodeSpec::new(NodeContent::Box));
    let sibling = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(tree.root()), 0, branch);
    tx.place(tree.node_ref(tree.root()), 1, sibling);
    let leaves: Vec<_> = (0..260)
        .map(|index| {
            let leaf = tx.create(NodeSpec::new(NodeContent::Box));
            tx.place(branch, index, leaf);
            leaf
        })
        .collect();
    let (receipt, initial) = tree.apply(tx.finish()).unwrap();
    let (branch, sibling) = (receipt.node(branch).unwrap(), receipt.node(sibling).unwrap());
    let previous = Topology::default().rebuild(&tree, &initial);
    assert!(previous.rank(branch).unwrap() < previous.rank(sibling).unwrap());

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(branch), style([StyleProp::ZIndex(1)]));
    let (_, changed) = tree.apply(tx.finish()).unwrap();
    assert!(previous.changed(&tree, &changed));
    let updated = previous.rebuild(&tree, &changed);
    let root = updated.rank(branch).unwrap();
    assert!(updated.rank(sibling).unwrap() < root);
    assert_eq!(updated.subtree_end(root), root + 261);
    for (offset, leaf) in leaves.into_iter().enumerate() {
        let rank = updated.rank(receipt.node(leaf).unwrap()).unwrap();
        assert_eq!(rank, root + 1 + offset as u32);
        assert!(updated.is_within(rank, root));
        assert_eq!(updated.node(rank).depth, 2);
    }
}

#[test]
fn a_scroll_bucket_can_hit_outside_the_scrollport_on_the_visible_axis() {
    let mut tree = Tree::new(TreeId::new([31, 71], 2), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(bounds(0, 0, 40).into_iter().chain([StyleProp::OverflowY(Overflow::Scroll)])));
    tx.change(child, style(bounds(130, 60, 20)));
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    let child = receipt.node(child).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    projection.commit();
    assert_eq!(projection.hit(&tree, 135.0, 35.0), Some(tree.root()));

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll { node: port, update: ScrollUpdate::Request { target: Vec2::new(0.0, 40.0) } });
    projection.project(&tree, &delta);
    projection.commit();
    assert_eq!(projection.hit(&tree, 135.0, 35.0), Some(child));
    assert_eq!(projection.hit(&tree, 135.0, 45.0), Some(tree.root()));
    assert_eq!(projection.flat.metrics(), FlatTreeMetrics { grid_rebuilds: 1, nodes_patched: 0, lazy_skips: 1 });
}

#[test]
fn overlay_hits_respect_the_root_rounded_clip() {
    let mut tree = Tree::new(TreeId::new([31, 71], 3), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        tree.node_ref(tree.root()),
        style([StyleProp::OverflowX(Overflow::Hidden), StyleProp::OverflowY(Overflow::Hidden), StyleProp::RadiusTopLeft(Radius::Px(50.0))]),
    );
    tx.change(child, style(bounds(0, 0, 80)));
    tx.place(tree.node_ref(tree.overlay_root()), 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    projection.commit();

    assert_eq!(projection.hit(&tree, 2.0, 2.0), None);
    assert_eq!(projection.hit(&tree, 35.0, 35.0), receipt.node(child));
}

#[test]
fn authored_transforms_keep_input_geometry_without_a_draw_stream() {
    let mut tree = Tree::new(TreeId::new([31, 71], 5), Default::default());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let translated = |x| StyleProp::transform_3d(Some(Transform3D::default().translate(x, 0.0, 0.0)));
    tx.change(parent, style(bounds(0, 0, 50).into_iter().chain([translated(100.0)])));
    tx.change(child, style(bounds(0, 0, 15).into_iter().chain([translated(10.0)])));
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let mut delta = tree.initial_delta();
    delta.merge(mounted);
    let mut projection = Projection::new();
    projection.project(&tree, &delta);
    projection.commit();
    assert_eq!(projection.hit(&tree, 2.0, 2.0), Some(tree.root()));
    assert_eq!(projection.hit(&tree, 103.0, 2.0), receipt.node(parent));
    assert_eq!(projection.hit(&tree, 112.0, 2.0), receipt.node(child));
}

#[test]
fn native_hits_follow_completed_world_motion_and_clip() {
    let (tree, initial, nodes) = siblings();
    let mut projection = Projection::new();
    projection.project(&tree, &initial);
    projection.commit();
    let child = nodes[0];
    let root = tree.root();
    let count = nodes.iter().copied().chain([root]).map(|node| node.index() as usize).max().unwrap() + 1;
    let mut world = vec![WorldSpatial::default(); count];
    world[root.index() as usize] =
        WorldSpatial { world_scale: [1.0; 2], world_clip: [0.0, 0.0, 1024.0, 256.0], flags: WORLD_VISIBLE, ..Default::default() };
    world[child.index() as usize] = WorldSpatial {
        world_origin: [100.0, 30.0],
        world_scale: [1.0; 2],
        world_clip: [103.0, 30.0, 110.0, 42.0],
        flags: WORLD_VISIBLE,
        ..Default::default()
    };
    let hit = |x, y| projection.flat.hit_in_world(&projection.layout, &tree, &projection.text, Point::new(x, y), &world);
    assert_eq!(hit(104.0, 32.0), Some(child));
    assert_eq!(hit(101.0, 32.0), Some(root));
    assert_eq!(hit(2.0, 2.0), Some(root));
}
