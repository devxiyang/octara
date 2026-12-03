//! Entity-indexed columns with sparse pages and densely packed values.

use super::NodeId;
use std::ops::{Index, IndexMut};

const PAGE: usize = 256;
const EMPTY: u32 = u32::MAX;
type Positions = [u32; PAGE];

/// A sparse column indexed by entity slot. Only pages that have held an entry
/// consume position storage. Values are packed together for iteration and the
/// stored generation guards reads and writes after a slot is recycled.
#[derive(Clone, Debug)]
pub struct EntityMap<T> {
    pages: Vec<Option<Box<Positions>>>,
    entries: Vec<(NodeId, T)>,
}

impl<T> Default for EntityMap<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> EntityMap<T> {
    pub const fn new() -> Self {
        Self { pages: Vec::new(), entries: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    fn position(&self, index: u32) -> Option<usize> {
        let index = index as usize;
        let position = self.pages.get(index / PAGE)?.as_ref()?[index % PAGE];
        (position != EMPTY).then_some(position as usize)
    }

    #[inline]
    fn occupied(&self, node: NodeId) -> Option<usize> {
        let position = self.position(node.index())?;
        (self.entries[position].0 == node).then_some(position)
    }

    fn position_mut(&mut self, index: u32) -> &mut u32 {
        let index = index as usize;
        let page = index / PAGE;
        if page >= self.pages.len() {
            self.pages.resize_with(page + 1, || None);
        }
        &mut self.pages[page].get_or_insert_with(|| Box::new([EMPTY; PAGE]))[index % PAGE]
    }

    pub fn get(&self, node: NodeId) -> Option<&T> {
        Some(&self.entries[self.occupied(node)?].1)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut T> {
        let position = self.occupied(node)?;
        Some(&mut self.entries[position].1)
    }

    /// Returns the current key and value for a slot, independent of generation.
    pub fn get_at(&self, index: u32) -> Option<(NodeId, &T)> {
        let (node, value) = &self.entries[self.position(index)?];
        Some((*node, value))
    }

    pub fn contains_key(&self, node: NodeId) -> bool {
        self.occupied(node).is_some()
    }

    /// Inserts a live key, replacing an older generation if present. Writes
    /// from older generations are ignored while a newer entry occupies a slot.
    /// Only replacement of the same key returns its previous value.
    pub fn insert(&mut self, node: NodeId, value: T) -> Option<T> {
        self.entry(node)?.insert(value)
    }

    pub fn entry(&mut self, node: NodeId) -> Option<EntityEntry<'_, T>> {
        if node.is_synthetic() {
            return None;
        }
        let position = self.position(node.index());
        if position.is_some_and(|position| self.entries[position].0.generation() > node.generation()) {
            return None;
        }
        Some(EntityEntry { map: self, node, position })
    }

    pub fn remove(&mut self, node: NodeId) -> Option<T> {
        let position = self.occupied(node)?;
        Some(self.remove_position(position))
    }

    fn remove_position(&mut self, position: usize) -> T {
        let (node, value) = self.entries.swap_remove(position);
        *self.position_mut(node.index()) = EMPTY;
        if let Some((moved, _)) = self.entries.get(position) {
            *self.position_mut(moved.index()) = position as u32;
        }
        value
    }

    pub fn clear(&mut self) {
        for (node, _) in &self.entries {
            let index = node.index() as usize;
            self.pages[index / PAGE].as_mut().expect("populated entity page")[index % PAGE] = EMPTY;
        }
        self.entries.clear();
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (NodeId, &T)> + DoubleEndedIterator + Clone {
        self.entries.iter().map(|(node, value)| (*node, value))
    }

    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (NodeId, &mut T)> + DoubleEndedIterator {
        self.entries.iter_mut().map(|(node, value)| (*node, value))
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = NodeId> + DoubleEndedIterator + Clone + '_ {
        self.iter().map(|(node, _)| node)
    }

    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> + DoubleEndedIterator + Clone {
        self.iter().map(|(_, value)| value)
    }

    pub fn values_mut(&mut self) -> impl ExactSizeIterator<Item = &mut T> + DoubleEndedIterator {
        self.iter_mut().map(|(_, value)| value)
    }

    /// Entries removed during a traversal swap with the last packed entry.
    pub fn retain(&mut self, mut keep: impl FnMut(NodeId, &mut T) -> bool) {
        let mut position = 0;
        while let Some((node, value)) = self.entries.get_mut(position) {
            if keep(*node, value) {
                position += 1;
            } else {
                self.remove_position(position);
            }
        }
    }
}

impl<T> Index<NodeId> for EntityMap<T> {
    type Output = T;

    fn index(&self, node: NodeId) -> &T {
        self.get(node).expect("entity column entry is absent")
    }
}

impl<T> IndexMut<NodeId> for EntityMap<T> {
    fn index_mut(&mut self, node: NodeId) -> &mut T {
        self.get_mut(node).expect("entity column entry is absent")
    }
}

impl<T> FromIterator<(NodeId, T)> for EntityMap<T> {
    fn from_iter<I: IntoIterator<Item = (NodeId, T)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (node, value) in iter {
            map.insert(node, value);
        }
        map
    }
}

/// A validated slot in an entity column.
pub struct EntityEntry<'a, T> {
    map: &'a mut EntityMap<T>,
    node: NodeId,
    position: Option<usize>,
}

impl<'a, T> EntityEntry<'a, T> {
    fn write(self, value: T) -> (&'a mut T, Option<T>) {
        if let Some(position) = self.position {
            let (node, entry) = &mut self.map.entries[position];
            let new_key = *node != self.node;
            *node = self.node;
            let previous = std::mem::replace(entry, value);
            (entry, (!new_key).then_some(previous))
        } else {
            let position = self.map.entries.len();
            let slot = self.map.position_mut(self.node.index());
            *slot = position as u32;
            self.map.entries.push((self.node, value));
            (&mut self.map.entries[position].1, None)
        }
    }

    pub fn insert(self, value: T) -> Option<T> {
        self.write(value).1
    }

    pub fn or_insert(self, value: T) -> &'a mut T {
        self.or_insert_with(|| value)
    }

    pub fn or_insert_with(self, make: impl FnOnce() -> T) -> &'a mut T {
        if let Some(position) = self.position
            && self.map.entries[position].0 == self.node
        {
            return &mut self.map.entries[position].1;
        }
        self.write(make()).0
    }

    pub fn or_default(self) -> &'a mut T
    where
        T: Default,
    {
        self.or_insert_with(T::default)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycling_and_swapping_keep_each_page_indexed() {
        let older = NodeId::new(1, 1).unwrap();
        let current = older.next_generation().unwrap();
        let far = NodeId::new(NodeId::CAPACITY - 1, 1).unwrap();
        let mut map = EntityMap::new();
        *map.entry(older).unwrap().or_default() = 7;
        map.insert(far, 5);
        map.insert(current, 9);
        assert!(map.entry(older).is_none());
        assert_eq!(map.remove(older), None);
        assert_eq!(map.remove(current), Some(9));
        assert_eq!(map[far], 5);
        map.clear();
        assert_eq!(map.get(far), None);
        map.insert(current, 11);
        assert_eq!(map.keys().collect::<Vec<_>>(), [current]);
    }
}
