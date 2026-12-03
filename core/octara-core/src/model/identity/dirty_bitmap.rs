//! Hierarchical dirty sets keyed by slot index.

use super::NodeId;
use crate::kernel::BitTree64;
use smallvec::SmallVec;

const FIRST_GENERATION: u16 = 1;
const WORD_BITS: usize = u64::BITS as usize;

/// A slot-indexed dirty set. Generations preserve identity across merged deltas
/// even when a transaction reuses a slot before the next projection.
#[derive(Clone, Debug, Default)]
pub struct DirtyBitmap {
    slots: BitTree64,
    // Untouched entries and indices beyond the column have the first generation.
    generations: SmallVec<[u16; 16]>,
    recycled: usize,
    reused: SmallVec<[NodeId; 2]>,
}

impl PartialEq for DirtyBitmap {
    fn eq(&self, other: &Self) -> bool {
        self.iter().all(|node| other.contains(&node)) && other.iter().all(|node| self.contains(&node))
    }
}

impl Eq for DirtyBitmap {}

impl DirtyBitmap {
    pub fn insert(&mut self, node: NodeId) -> bool {
        if node.is_synthetic() {
            return false;
        }
        let (slot, generation) = parts(node);
        if !self.slots.insert(slot) {
            return self.insert_reused(node, slot, generation);
        }
        self.set_generation(slot, generation);
        true
    }

    fn insert_reused(&mut self, node: NodeId, slot: usize, generation: u16) -> bool {
        if self.generation(slot) == generation || self.reused.contains(&node) {
            return false;
        }
        self.reused.push(node);
        true
    }

    fn generation(&self, slot: usize) -> u16 {
        self.generations.get(slot).copied().unwrap_or(FIRST_GENERATION)
    }

    fn set_generation(&mut self, slot: usize, generation: u16) {
        let previous = self.generation(slot);
        if previous == generation {
            return;
        }
        if previous == FIRST_GENERATION {
            self.recycled += 1;
        }
        if generation == FIRST_GENERATION {
            self.recycled -= 1;
            if self.recycled == 0 {
                self.generations.clear();
                return;
            }
        }
        if slot >= self.generations.len() {
            self.generations.resize(slot + 1, FIRST_GENERATION);
        }
        self.generations[slot] = generation;
    }

    pub fn contains(&self, node: &NodeId) -> bool {
        let (slot, generation) = parts(*node);
        self.slots.contains(slot) && (self.generation(slot) == generation || self.reused.contains(node))
    }

    pub fn remove(&mut self, node: NodeId) -> bool {
        let (slot, generation) = parts(node);
        if !self.slots.contains(slot) {
            return false;
        }
        if generation != self.generation(slot) {
            let Some(index) = self.reused.iter().position(|&key| key == node) else { return false };
            self.reused.remove(index);
            return true;
        }
        if let Some(index) = self.reused.iter().position(|&node| parts(node).0 == slot) {
            let (_, generation) = parts(self.reused.remove(index));
            self.set_generation(slot, generation);
        } else {
            self.set_generation(slot, FIRST_GENERATION);
            self.slots.remove(slot);
        }
        true
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.generations.clear();
        self.recycled = 0;
        self.reused.clear();
    }

    pub fn is_disjoint(&self, other: &Self) -> bool {
        self.slots.intersection_words(&other.slots).all(|(word, lanes)| {
            if self.recycled == 0 && other.recycled == 0 {
                return false;
            }
            bits(lanes).all(|bit| {
                let slot = word * WORD_BITS + bit;
                self.generation(slot) != other.generation(slot)
            })
        }) && !self.reused.iter().any(|node| other.contains(node))
            && !other.reused.iter().any(|node| self.contains(node))
    }

    pub fn union_with(&mut self, other: &Self) {
        if self.recycled != 0 || other.recycled != 0 {
            for slot in other.slots.iter() {
                let generation = other.generation(slot);
                if self.slots.contains(slot) {
                    if generation != self.generation(slot) {
                        self.insert_reused(key(slot, generation), slot, generation);
                    }
                } else {
                    self.set_generation(slot, generation);
                }
            }
        }
        self.slots.union_with(&other.slots);
        self.extend(other.reused.iter().copied());
    }

    pub fn iter(&self) -> impl Iterator<Item = NodeId> + Clone + '_ {
        self.slots.iter().map(|slot| key(slot, self.generation(slot))).chain(self.reused.iter().copied())
    }
}

impl Extend<NodeId> for DirtyBitmap {
    fn extend<T: IntoIterator<Item = NodeId>>(&mut self, nodes: T) {
        for node in nodes {
            self.insert(node);
        }
    }
}

impl FromIterator<NodeId> for DirtyBitmap {
    fn from_iter<T: IntoIterator<Item = NodeId>>(nodes: T) -> Self {
        let mut result = Self::default();
        result.extend(nodes);
        result
    }
}

fn bits(mut word: u64) -> impl Iterator<Item = usize> + Clone {
    std::iter::from_fn(move || {
        if word == 0 {
            return None;
        }
        let bit = word.trailing_zeros() as usize;
        word &= word - 1;
        Some(bit)
    })
}

fn parts(node: NodeId) -> (usize, u16) {
    (node.index() as usize, node.generation())
}

fn key(slot: usize, generation: u16) -> NodeId {
    NodeId::new(slot as u32, generation).expect("recorded entity slot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn recycled_slots_match_a_set_across_merged_deltas() {
        let mut seed = 0x67ce_1064_c844_ae35u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut dirty = DirtyBitmap::default();
        let mut other = DirtyBitmap::default();
        let mut expected = HashSet::new();
        for step in 0..100_000 {
            let random = next();
            let slot = ((random >> 5) as usize % 31) * 17;
            let node = key(slot, 1 + (random >> 37) as u16 % 15);
            match random & 7 {
                0..=2 => assert_eq!(dirty.insert(node), expected.insert(node)),
                3 => assert_eq!(dirty.remove(node), expected.remove(&node)),
                4 => {
                    let nodes = [node, key(slot, 1), key(262_144 + slot, 1)];
                    other.clear();
                    other.extend(nodes);
                    assert_eq!(dirty.is_disjoint(&other), nodes.iter().all(|node| !expected.contains(node)));
                    dirty.union_with(&other);
                    expected.extend(nodes);
                }
                5 if step % 257 == 0 => {
                    dirty.clear();
                    expected.clear();
                }
                _ => assert_eq!(dirty.contains(&node), expected.contains(&node)),
            }
            if step % 977 == 0 {
                assert_eq!(dirty.iter().collect::<HashSet<_>>(), expected);
                assert_eq!(dirty.iter().count(), expected.len());
            }
        }
    }

    #[test]
    fn removing_a_generation_promotes_the_remaining_key() {
        let first = key(4095, 1);
        let second = key(4095, 3);
        let mut dirty: DirtyBitmap = [first, second].into_iter().collect();
        assert!(dirty.remove(first));
        assert!(!dirty.contains(&first));
        assert_eq!(dirty.iter().collect::<Vec<_>>(), [second]);
        assert!(dirty.remove(second));
        assert!(dirty.is_empty());
    }

    #[test]
    fn union_spans_summary_words_and_preserves_reused_keys() {
        let old = key(6, 1);
        let new = key(6, 3);
        let distant = key(65 * 4096, 1);
        let mut left: DirtyBitmap = [old, key(4095, 1)].into_iter().collect();
        let right: DirtyBitmap = [new, distant].into_iter().collect();
        assert!(left.is_disjoint(&right));
        left.union_with(&right);
        left.union_with(&right);
        assert_eq!(left.iter().collect::<Vec<_>>(), [old, key(4095, 1), distant, new]);
        assert!(!left.is_disjoint(&right));
        left.clear();
        assert!(left.is_empty());
        assert!(left.iter().next().is_none());
        left.union_with(&right);
        assert_eq!(left.iter().collect::<Vec<_>>(), [new, distant]);
    }
}
