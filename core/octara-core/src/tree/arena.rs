//! Dense entity headers and their independent generation column.

mod geometry;
mod topology;

pub use geometry::{NodeGeometry, NodeGeometryContext};

use crate::tree::{NodeCore, NodeId};
use std::ops::{Index, IndexMut};

const LIVE: u16 = 1 << 15;

#[derive(Default)]
pub(super) struct NodeArena {
    nodes: Vec<NodeCore>,
    // A separate column keeps live headers at their exact cache stride.
    generations: Vec<u16>,
    topology: topology::Topology,
    geometry: geometry::GeometryColumns,
    free: Vec<u32>,
    live: usize,
}

impl NodeArena {
    pub(super) fn insert(&mut self, node: NodeCore) -> NodeId {
        let key = if let Some(index) = self.free.pop() {
            let offset = index as usize;
            let generation = self.generations[offset] + 1;
            let key = NodeId::new(index, generation).expect("reusable entity slot");
            self.nodes[offset] = node;
            self.generations[offset] = generation | LIVE;
            key
        } else {
            let index = self.nodes.len() as u32;
            let key = NodeId::new(index, 1).expect("entity slot capacity exhausted");
            self.nodes.push(node);
            self.generations.push(1 | LIVE);
            self.topology.push();
            self.geometry.push();
            key
        };
        self.live += 1;
        key
    }

    #[inline]
    fn live_index(&self, key: NodeId) -> Option<usize> {
        let index = key.index() as usize;
        (*self.generations.get(index)? == (key.generation() | LIVE)).then_some(index)
    }

    pub(super) fn get(&self, key: NodeId) -> Option<&NodeCore> {
        Some(&self.nodes[self.live_index(key)?])
    }

    pub(super) fn get_mut(&mut self, key: NodeId) -> Option<&mut NodeCore> {
        let index = self.live_index(key)?;
        Some(&mut self.nodes[index])
    }

    pub(super) fn contains_key(&self, key: NodeId) -> bool {
        self.live_index(key).is_some()
    }

    pub(super) fn key_at(&self, index: u32) -> Option<NodeId> {
        let generation = *self.generations.get(index as usize)?;
        if generation & LIVE == 0 {
            return None;
        }
        NodeId::new(index, generation & !LIVE)
    }

    pub(super) fn len(&self) -> usize {
        self.live
    }

    pub(super) fn available(&self) -> usize {
        NodeId::CAPACITY as usize - self.nodes.len() + self.free.len()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (NodeId, &NodeCore)> {
        self.nodes.iter().enumerate().filter_map(|(index, node)| Some((self.key_at(index as u32)?, node)))
    }

    pub(super) fn remove(&mut self, key: NodeId) {
        let Some(index) = self.live_index(key) else { return };
        self.topology.clear(key);
        self.geometry.clear(index);
        self.generations[index] = key.generation();
        self.live -= 1;
        if key.next_generation().is_some() {
            self.free.push(index as u32);
        }
    }
}

impl Index<NodeId> for NodeArena {
    type Output = NodeCore;

    fn index(&self, node: NodeId) -> &NodeCore {
        self.get(node).expect("node is absent from the tree")
    }
}

impl IndexMut<NodeId> for NodeArena {
    fn index_mut(&mut self, node: NodeId) -> &mut NodeCore {
        self.get_mut(node).expect("node is absent from the tree")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::NodeKind;

    #[test]
    fn reuses_dense_slots_then_retires_them_at_generation_exhaustion() {
        let mut arena = NodeArena::default();
        let node = NodeCore::new(NodeKind::Box);
        let first = arena.insert(node);
        let mut current = first;
        for _ in 1..NodeId::MAX_GENERATION {
            arena.remove(current);
            let next = arena.insert(node);
            assert_eq!(next, current.next_generation().unwrap());
            assert!(arena.get(current).is_none());
            current = next;
        }
        arena.remove(current);
        let replacement = arena.insert(node);
        assert_ne!(replacement.index(), first.index());
        assert_eq!(arena.key_at(first.index()), None);
        assert_eq!(arena.key_at(replacement.index()), Some(replacement));
        assert!(arena.get(first).is_none());
    }
}
