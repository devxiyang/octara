//! Hot layout outputs addressed directly by their retained arena slot.

use octara_core::tree::NodeId;
use std::ops::{Index, IndexMut};

struct Slot<T> {
    node: NodeId,
    value: Option<T>,
}

pub(super) struct NodeColumn<T> {
    slots: Vec<Slot<T>>,
}

impl<T> Default for NodeColumn<T> {
    fn default() -> Self {
        Self { slots: Vec::new() }
    }
}

impl<T> NodeColumn<T> {
    pub(super) fn get(&self, node: NodeId) -> Option<&T> {
        let slot = self.slots.get(node.index() as usize).filter(|slot| slot.node == node)?;
        slot.value.as_ref()
    }

    pub(super) fn get_mut(&mut self, node: NodeId) -> Option<&mut T> {
        let slot = self.slots.get_mut(node.index() as usize).filter(|slot| slot.node == node)?;
        slot.value.as_mut()
    }

    pub(super) fn contains_key(&self, node: NodeId) -> bool {
        self.get(node).is_some()
    }

    pub(super) fn insert(&mut self, node: NodeId, value: T) -> Option<T> {
        self.slot_for_write(node)?.value.replace(value)
    }

    pub(super) fn get_or_default(&mut self, node: NodeId) -> Option<&mut T>
    where
        T: Default,
    {
        Some(self.slot_for_write(node)?.value.get_or_insert_with(T::default))
    }

    pub(super) fn remove(&mut self, node: NodeId) -> Option<T> {
        let slot = self.slots.get_mut(node.index() as usize).filter(|slot| slot.node == node)?;
        slot.value.take()
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|slot| slot.value.as_mut())
    }

    #[cfg(all(test, feature = "text"))]
    pub(super) fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.value.is_some()).count()
    }

    fn slot_for_write(&mut self, node: NodeId) -> Option<&mut Slot<T>> {
        if node.is_synthetic() {
            return None;
        }
        let index = node.index() as usize;
        if index >= self.slots.len() {
            self.slots.resize_with(index + 1, || Slot { node: NodeId::SYNTHETIC, value: None });
        }
        let slot = &mut self.slots[index];
        if slot.node != node {
            if !slot.node.is_synthetic() && slot.node.generation() > node.generation() {
                return None;
            }
            *slot = Slot { node, value: None };
        }
        Some(slot)
    }
}

impl<T> Index<NodeId> for NodeColumn<T> {
    type Output = T;

    fn index(&self, node: NodeId) -> &Self::Output {
        self.get(node).expect("node has layout metadata")
    }
}

impl<T> IndexMut<NodeId> for NodeColumn<T> {
    fn index_mut(&mut self, node: NodeId) -> &mut Self::Output {
        self.get_mut(node).expect("node has layout metadata")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recycled_slot_rejects_reads_writes_and_removals_from_the_old_generation() {
        let mut column = NodeColumn::default();
        let old = NodeId::new(12, 1).unwrap();
        let new = old.next_generation().unwrap();
        assert_eq!(column.insert(old, 23), None);
        assert_eq!(column.remove(old), Some(23));
        *column.get_or_default(new).unwrap() = 7;
        assert_eq!(column.get(old), None);
        assert_eq!(column.insert(old, 9), None);
        assert_eq!(column.remove(old), None);
        assert_eq!(column[new], 7);
        assert_eq!(column.remove(new), Some(7));
        assert!(column.get_or_default(old).is_none());
    }
}
