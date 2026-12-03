use super::*;
use accesskit::{Node, TreeId, TreeInfo};
use octara_core::model::identity::TreeId as OctaraTreeId;

const ROOT: NodeId = NodeId(1);
const REGION: NodeId = NodeId(2);
const LABEL: NodeId = NodeId(3);
const CONTROL: NodeId = NodeId(4);

fn label(value: &str) -> Node {
    let mut label = Node::new(Role::Label);
    label.set_value(value);
    label.set_transform(Affine::translate((5.0, 9.0)));
    label.set_bounds(Rect::new(0.0, 0.0, 35.0, 16.0));
    label
}

fn fixture() -> CommittedTree {
    let mut root = Node::new(Role::Window);
    root.set_children(vec![REGION, CONTROL]);
    root.set_transform(Affine::scale(3.0));
    let mut region = Node::new(Role::GenericContainer);
    region.set_live(Live::Polite);
    region.set_children(vec![LABEL]);
    // A scroll offset is part of the committed ancestor transform.
    region.set_transform(Affine::translate((12.0, -4.0)));
    let mut control = Node::new(Role::Slider);
    control.set_label("Volume");
    control.set_numeric_value(20.0);
    control.set_toggled(Toggled::Mixed);
    control.set_expanded(false);
    control.add_action(Action::Focus);
    control.add_action(Action::Increment);
    control.add_action(Action::Decrement);
    let snapshot = TreeUpdate {
        nodes: vec![(CONTROL, control), (LABEL, label("Waiting")), (REGION, region), (ROOT, root)],
        tree: Some(TreeInfo::new(ROOT)),
        tree_id: TreeId::ROOT,
        focus: CONTROL,
    };
    CommittedTree::new(snapshot, AccessibilityContext { tree: OctaraTreeId::new([1, 2], 1), modal: None, scale: 3.0 })
}

#[test]
fn traversal_composes_ancestor_transforms_in_view_points() {
    let fixture = fixture();
    let mut order = Vec::new();
    walk(&fixture.tree, Affine::scale(1.0 / f64::from(fixture.context.scale)), |node, transform, clip| {
        let (id, _) = node.tree_state.locate_node(node.id()).unwrap();
        order.push(id);
        if id == LABEL {
            assert_eq!(
                transformed_bounds(node, transform, clip).and_then(native_bounds),
                Some(NSRect::new(NSPoint::new(17.0, 5.0), NSSize::new(35.0, 16.0)))
            );
        }
    });
    assert_eq!(order, [ROOT, REGION, LABEL, CONTROL]);
    assert_eq!(fixture.focus(), CONTROL);
}

#[test]
fn scrollport_clips_descendants_without_clipping_the_footer() {
    let mut fixture = fixture();
    let state = fixture.tree.state();
    let mut region = state.node_by_tree_local_id(REGION, TreeId::ROOT).unwrap().data().clone();
    region.set_scroll_y(4.0);
    region.set_bounds(Rect::new(0.0, 4.0, 25.0, 14.0));
    let mut footer = state.node_by_tree_local_id(CONTROL, TreeId::ROOT).unwrap().data().clone();
    footer.set_bounds(Rect::new(0.0, 14.0, 80.0, 34.0));
    let update = |nodes| TreeUpdate { nodes, tree: None, tree_id: TreeId::ROOT, focus: CONTROL };
    fixture.update(update(vec![(REGION, region), (CONTROL, footer)]), fixture.context, &mut Vec::new());
    let bounds_of = |tree: &Tree, id| {
        let mut bounds = None;
        walk(tree, Affine::scale(1.0 / 3.0), |node, transform, clip| {
            if node.tree_state.locate_node(node.id()).unwrap().0 == id {
                bounds = transformed_bounds(node, transform, clip).and_then(native_bounds);
            }
        });
        bounds
    };
    assert_eq!(bounds_of(&fixture.tree, LABEL), Some(NSRect::new(NSPoint::new(17.0, 5.0), NSSize::new(20.0, 5.0))));
    let mut offscreen = label("Waiting");
    offscreen.set_transform(Affine::translate((5.0, 40.0)));
    fixture.update(update(vec![(LABEL, offscreen)]), fixture.context, &mut Vec::new());
    assert_eq!(bounds_of(&fixture.tree, LABEL), None);
    assert_eq!(bounds_of(&fixture.tree, CONTROL), Some(NSRect::new(NSPoint::new(0.0, 14.0), NSSize::new(80.0, 20.0))));
}

#[test]
fn live_region_announces_each_text_commit_without_repeating_on_geometry_updates() {
    let mut fixture = fixture();
    let mut pending = Vec::new();
    let update = |node| TreeUpdate { nodes: vec![(LABEL, node)], tree: None, tree_id: TreeId::ROOT, focus: CONTROL };
    fixture.update(update(label("Loading")), fixture.context, &mut pending);
    fixture.update(update(label("Ready")), fixture.context, &mut pending);
    let mut moved = label("Ready");
    moved.set_transform(Affine::translate((0.0, 40.0)));
    fixture.update(update(moved), fixture.context, &mut pending);
    assert_eq!(pending.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["Loading", "Ready"]);
}

#[test]
fn adjustable_traits_and_callbacks_follow_committed_state() {
    let mut fixture = fixture();
    let bounds = NSRect::new(NSPoint::ZERO, NSSize::new(10.0, 10.0));
    let control = |tree: &Tree| ElementData::read(tree.state().node_by_tree_local_id(CONTROL, TreeId::ROOT).unwrap(), bounds).unwrap();
    let enabled = control(&fixture.tree);
    assert_eq!(enabled.label.as_deref(), Some("Volume"));
    assert_eq!(enabled.value.as_deref(), Some("20, Mixed, Collapsed"));
    assert!(enabled.actions.focus && enabled.actions.increment && enabled.actions.decrement);
    assert!(!enabled.actions.press);
    // SAFETY: UIKit exports these immutable trait constants.
    assert_ne!(enabled.traits & unsafe { UIAccessibilityTraitAdjustable }, 0);

    let mut disabled = fixture.tree.state().focus_in_tree().data().clone();
    disabled.set_disabled();
    let update = TreeUpdate { nodes: vec![(CONTROL, disabled)], tree: None, tree_id: TreeId::ROOT, focus: ROOT };
    fixture.update(update, fixture.context, &mut Vec::new());
    let disabled = control(&fixture.tree);
    assert!(disabled.actions == Actions::default());
    // SAFETY: UIKit exports these immutable trait constants.
    assert_ne!(disabled.traits & unsafe { UIAccessibilityTraitNotEnabled }, 0);
}
