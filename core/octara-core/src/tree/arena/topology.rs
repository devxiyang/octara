//! Physical child rows and their layout and painter-order indexes.

use super::NodeArena;
use crate::tree::{DirtyBitmap, NodeId, NodeKind, Tree, TreeDelta};
use smallvec::SmallVec;

#[derive(Default)]
pub(super) struct Topology {
    rows: Vec<Option<Box<ChildRow>>>,
    ordinals: Vec<Ordinals>,
    paint_keys: Vec<i32>,
    transforms: DirtyBitmap,
    dirty: DirtyBitmap,
}

#[derive(Default)]
struct Ordinals {
    physical: usize,
    paint: usize,
}

#[derive(Default)]
struct ChildRow {
    physical: Vec<NodeId>,
    flow: Option<SmallVec<[NodeId; 4]>>,
    paint: SmallVec<[usize; 4]>,
    flow_revision: u64,
    edited: bool,
}

impl Topology {
    pub(super) fn push(&mut self) {
        self.rows.push(None);
        self.ordinals.push(Ordinals::default());
        self.paint_keys.push(0);
    }

    pub(super) fn clear(&mut self, node: NodeId) {
        let index = node.index() as usize;
        self.transforms.remove(node);
        self.rows[index] = None;
        self.ordinals[index] = Ordinals::default();
        self.paint_keys[index] = 0;
    }

    fn row(&self, index: usize) -> Option<&ChildRow> {
        self.rows[index].as_deref()
    }

    fn row_mut(&mut self, index: usize) -> &mut ChildRow {
        self.rows[index].get_or_insert_with(Box::default)
    }
}

impl NodeArena {
    pub(crate) fn children(&self, node: NodeId) -> &[NodeId] {
        self.live_index(node).and_then(|index| self.topology.row(index)).map_or(&[], |row| &row.physical)
    }

    pub(crate) fn flow_children(&self, node: NodeId) -> &[NodeId] {
        self.live_index(node).and_then(|index| self.topology.row(index)).map_or(&[], |row| row.flow.as_deref().unwrap_or(&row.physical))
    }

    pub(crate) fn flow_revision(&self, node: NodeId) -> u64 {
        self.live_index(node).and_then(|index| self.topology.row(index)).map_or(0, |row| row.flow_revision)
    }

    pub(crate) fn insert_child(&mut self, parent: NodeId, position: usize, child: NodeId) {
        let index = self.live_index(parent).expect("live parent");
        let row = self.topology.row_mut(index);
        row.physical.insert(position, child);
        row.edited = true;
        self.reindex_children(index, position);
    }

    pub(crate) fn remove_child(&mut self, parent: NodeId, child: NodeId) {
        let index = self.live_index(parent).expect("live parent");
        let position = self.topology.ordinals[child.index() as usize].physical;
        let row = self.topology.row_mut(index);
        assert_eq!(row.physical.get(position), Some(&child), "child belongs to its recorded parent");
        row.physical.remove(position);
        row.edited = true;
        self.reindex_children(index, position);
    }

    pub(crate) fn set_inline_ordinal(&mut self, node: NodeId, position: usize) {
        let index = self.live_index(node).expect("live inline link");
        self.topology.ordinals[index] = Ordinals { physical: position, paint: position };
    }

    fn reindex_children(&mut self, parent_index: usize, first: usize) {
        let row = self.topology.rows[parent_index].as_deref().expect("parent row");
        for (offset, child) in row.physical[first..].iter().enumerate() {
            self.topology.ordinals[child.index() as usize].physical = first + offset;
        }
    }
}

impl Tree {
    /// Direct indexed access to the children that participate in the parent's layout.
    pub fn layout_children(&self, parent: NodeId) -> &[NodeId] {
        self.nodes.flow_children(parent)
    }

    /// Changes when the parent's in-flow child sequence changes.
    pub fn layout_children_revision(&self, parent: NodeId) -> u64 {
        self.nodes.flow_revision(parent)
    }

    /// An overlay root child with a target gets its own layout pass.
    pub fn is_isolated_anchor(&self, node: NodeId) -> bool {
        self.physical_parent(node) == Some(self.overlay_root) && self.overlay(node).is_some_and(|slot| slot.target.is_some())
    }

    pub(crate) fn rebuild_child_orders(&mut self, delta: &mut TreeDelta) {
        let mut dirty = std::mem::take(&mut self.nodes.topology.dirty);
        dirty.union_with(&delta.topology_dirty);
        dirty.union_with(&delta.virtual_extents);
        for node in delta.virtual_origins.iter().chain(delta.overlay_dirty.iter()) {
            if let Some(parent) = self.physical_parent(node) {
                dirty.insert(parent);
            }
        }
        for node in delta.paint_dirty.iter() {
            if let Some(slot) = self.nodes.live_index(node) {
                let visual = self.visual(node);
                let key = visual.z_index;
                if visual.transform.is_some() || visual.translation.is_some() {
                    self.nodes.topology.transforms.insert(node);
                } else {
                    self.nodes.topology.transforms.remove(node);
                }
                if std::mem::replace(&mut self.nodes.topology.paint_keys[slot], key) != key
                    && let Some(parent) = self.physical_parent(node)
                {
                    dirty.insert(parent);
                }
            }
        }

        for parent in dirty.iter() {
            let Some(index) = self.nodes.live_index(parent) else { continue };
            if self.text(parent).is_some() {
                continue;
            }
            let virtual_port = self.virtual_extent(parent).is_some();
            let children = self.children(parent);
            let flow = children.iter().copied().filter(|&child| {
                self.node(child).is_some_and(|core| {
                    core.flags.intersects(crate::tree::NodeFlags::ATTACHED | crate::tree::NodeFlags::PARKED)
                        && !core.flags.contains(crate::tree::NodeFlags::EXITING)
                        && core.kind != NodeKind::Link
                }) && !self.is_isolated_anchor(child)
                    && (!virtual_port || self.slot_origin(child).is_none())
            });
            let flow_changed = self.nodes.topology.row(index).is_some_and(|row| {
                if let Some(previous) = &row.flow {
                    !flow.clone().eq(previous.iter().copied())
                } else {
                    row.edited || flow.clone().count() != children.len()
                }
            });
            let filtered = virtual_port || flow.clone().count() != children.len();
            let had_filter = self.nodes.topology.row(index).is_some_and(|row| row.flow.is_some());
            let flow_order = (flow_changed || filtered != had_filter).then(|| filtered.then(|| flow.collect()));

            if flow_changed {
                delta.topology_dirty.insert(parent);
            }
            let topology = &mut self.nodes.topology;
            if topology.rows[index].is_some() || virtual_port {
                let row = topology.rows[index].get_or_insert_with(Box::default);
                if let Some(flow) = flow_order {
                    row.flow = flow;
                }
                let key = |node: NodeId| (node == self.overlay_root, topology.paint_keys[node.index() as usize]);
                row.paint.clear();
                if !row.physical.is_sorted_by_key(|&node| key(node)) {
                    row.paint.extend(0..row.physical.len());
                    row.paint.sort_unstable_by_key(|&position| (key(row.physical[position]), position));
                }
                if flow_changed {
                    row.flow_revision = row.flow_revision.checked_add(1).expect("layout child revision exhausted");
                }
                row.edited = false;
                for (position, child) in row.physical.iter().enumerate() {
                    let authored = row.paint.get(position).copied().unwrap_or(position);
                    let ordered_child = row.physical[authored];
                    topology.ordinals[ordered_child.index() as usize].paint = position;
                    debug_assert_eq!(topology.ordinals[child.index() as usize].physical, position);
                }
            }
        }
        dirty.clear();
        self.nodes.topology.dirty = dirty;
    }

    /// Whether a retained node has a transform or translation track.
    pub fn has_plane_transforms(&self) -> bool {
        !self.nodes.topology.transforms.is_empty()
    }

    /// Whether this particular node authored a transform or translation track.
    pub fn has_plane_transform(&self, node: NodeId) -> bool {
        self.nodes.topology.transforms.contains(&node)
    }

    /// Immediate children from back to front in painter order.
    pub fn paint_children(&self, parent: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        (0..self.children(parent).len()).map(move |position| self.paint_child_at(parent, position).expect("paint-order child"))
    }

    fn paint_child_at(&self, parent: NodeId, position: usize) -> Option<NodeId> {
        let order = self.nodes.topology.row(self.nodes.live_index(parent)?).map(|row| &row.paint);
        let authored = order.and_then(|order| order.get(position).copied()).unwrap_or(position);
        self.children(parent).get(authored).copied()
    }

    fn sibling(&self, node: NodeId, reverse: bool, paint: bool) -> Option<NodeId> {
        let index = self.nodes.live_index(node)?;
        let parent = self.physical_parent(node)?;
        let ordinal = &self.nodes.topology.ordinals[index];
        let position = if paint { ordinal.paint } else { ordinal.physical };
        let position = if reverse { position.checked_sub(1)? } else { position + 1 };
        if paint { self.paint_child_at(parent, position) } else { self.children(parent).get(position).copied() }
    }

    /// The first immediate physical child.
    pub fn first_child(&self, node: NodeId) -> Option<NodeId> {
        self.children(node).first().copied()
    }

    /// The next physical sibling in authored order.
    pub fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        self.sibling(node, false, false)
    }

    /// Physical traversal in reverse painter order, deepest children first.
    pub fn paint_subtree_rev(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let deepest = move |mut node| {
            while let Some(child) = self.children(node).len().checked_sub(1).and_then(|last| self.paint_child_at(node, last)) {
                node = child;
            }
            node
        };
        let mut next = self.node(root).map(|_| deepest(root));
        std::iter::from_fn(move || {
            let node = next?;
            next = if node == root {
                None
            } else if let Some(previous) = self.sibling(node, true, true) {
                Some(deepest(previous))
            } else {
                self.physical_parent(node)
            };
            Some(node)
        })
    }

    /// Physical traversal in painter order with an entry and exit for each node.
    ///
    /// The second item is false on entry and true after all children are visited.
    pub fn paint_walk(&self, root: NodeId) -> impl Iterator<Item = (NodeId, bool)> + '_ {
        let mut next = self.node(root).map(|_| (root, false));
        std::iter::from_fn(move || {
            let (node, exiting) = next?;
            next = if !exiting {
                Some(self.paint_child_at(node, 0).map_or((node, true), |first| (first, false)))
            } else if node == root {
                None
            } else if let Some(sibling) = self.sibling(node, false, true) {
                Some((sibling, false))
            } else {
                self.physical_parent(node).map(|parent| (parent, true))
            };
            Some((node, exiting))
        })
    }

    pub(crate) fn physical_preorder(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut next = self.node(root).map(|_| root);
        std::iter::from_fn(move || {
            let node = next?;
            next = self.first_child(node).or_else(|| {
                let mut child = node;
                while child != root {
                    if let Some(sibling) = self.next_sibling(child) {
                        return Some(sibling);
                    }
                    child = self.physical_parent(child)?;
                }
                None
            });
            Some(node)
        })
    }
}
