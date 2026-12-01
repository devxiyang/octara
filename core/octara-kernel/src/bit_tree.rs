use alloc::vec;
use alloc::vec::Vec;

const FANOUT: usize = 64;
const LEAF_WORDS: usize = FANOUT * FANOUT;
const BLOCK_SLOTS: usize = FANOUT * LEAF_WORDS;
const INLINE_WORDS: usize = 4;
const _: () = assert!(size_of::<[u64; 1 + FANOUT + LEAF_WORDS]>() == 33_288 && align_of::<u64>() == 8);

#[derive(Clone, Debug)]
enum Words {
    Inline { summary: u64, leaves: [u64; INLINE_WORDS] },
    Heap(Vec<u64>),
}

#[derive(Clone, Debug)]
struct Block {
    root: u64,
    words: Words,
}

impl Default for Block {
    fn default() -> Self {
        Self { root: 0, words: Words::Inline { summary: 0, leaves: [0; INLINE_WORDS] } }
    }
}

impl Block {
    fn summary(&self, group: usize) -> u64 {
        match &self.words {
            Words::Inline { summary, .. } => {
                if group == 0 {
                    *summary
                } else {
                    0
                }
            }
            Words::Heap(words) => words[group],
        }
    }

    fn leaf(&self, word: usize) -> u64 {
        let (words, index) = match &self.words {
            Words::Inline { leaves, .. } => (&leaves[..], word),
            Words::Heap(words) => (&words[..], FANOUT + word),
        };
        words.get(index).copied().unwrap_or(0)
    }

    fn write(&mut self, word: usize, value: u64) {
        if let Words::Inline { summary, leaves } = self.words
            && word >= INLINE_WORDS
        {
            let mut words = vec![0; FANOUT + (word + 1).next_power_of_two()];
            words[0] = summary;
            words[FANOUT..FANOUT + INLINE_WORDS].copy_from_slice(&leaves);
            self.words = Words::Heap(words);
        }
        let group = word / FANOUT;
        let summary = match &mut self.words {
            Words::Inline { summary, leaves } => {
                leaves[word] = value;
                summary
            }
            Words::Heap(words) => {
                if FANOUT + word >= words.len() {
                    words.resize(FANOUT + (word + 1).next_power_of_two(), 0);
                }
                words[FANOUT + word] = value;
                &mut words[group]
            }
        };
        Self::assign_bit(summary, word, value != 0);
        Self::assign_bit(&mut self.root, group, *summary != 0);
    }

    fn assign_bit(word: &mut u64, index: usize, set: bool) {
        let mask = bit(index);
        *word = (*word & !mask) | ((set as u64).wrapping_neg() & mask);
    }

    fn clear(&mut self) {
        for group in bits(core::mem::take(&mut self.root)) {
            match &mut self.words {
                Words::Inline { summary, leaves } => {
                    *summary = 0;
                    *leaves = [0; INLINE_WORDS];
                }
                Words::Heap(words) => {
                    for leaf in bits(core::mem::take(&mut words[group])) {
                        words[FANOUT + group * FANOUT + leaf] = 0;
                    }
                }
            }
        }
    }

    fn next(&self, from: usize) -> Option<usize> {
        if self.root == 0 {
            return None;
        }
        let word = from / FANOUT;
        let group = word / FANOUT;
        let in_word = self.leaf(word) & (u64::MAX << (from % FANOUT));
        if in_word != 0 {
            return Some(word * FANOUT + in_word.trailing_zeros() as usize);
        }
        let later_words = self.summary(group) & !(bit(word) | (bit(word) - 1));
        let next_word = if later_words == 0 {
            let later_groups = self.root & !(bit(group) | (bit(group) - 1));
            if later_groups == 0 {
                return None;
            }
            let next_group = later_groups.trailing_zeros() as usize;
            next_group * FANOUT + self.summary(next_group).trailing_zeros() as usize
        } else {
            group * FANOUT + later_words.trailing_zeros() as usize
        };
        Some(next_word * FANOUT + self.leaf(next_word).trailing_zeros() as usize)
    }

    fn words<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = (usize, u64)> + Clone + 'a {
        let intersects = !core::ptr::eq(self, other);
        bits(self.root & other.root).flat_map(move |group| {
            let start = group * FANOUT;
            let lanes = self.summary(group) & other.summary(group);
            bits(lanes).filter_map(move |leaf| {
                let word = start + leaf;
                let lanes = self.leaf(word);
                let common = if intersects { lanes & other.leaf(word) } else { lanes };
                (common != 0).then_some((word, common))
            })
        })
    }
}

#[inline]
fn bit(index: usize) -> u64 {
    1 << (index % FANOUT)
}

fn bits(mut word: u64) -> impl Iterator<Item = usize> + Clone {
    core::iter::from_fn(move || {
        if word == 0 {
            return None;
        }
        let lane = word.trailing_zeros() as usize;
        word &= word - 1;
        Some(lane)
    })
}

/// A three-level bit set with 64-way summaries and sparse overflow blocks.
///
/// The first 256 slots are stored inline. Larger blocks materialize their
/// 64 summary words and grow the leaf slab up to 4,096 words.
#[derive(Clone, Debug, Default)]
pub struct BitTree64 {
    head: Block,
    spill: Vec<(usize, Block)>,
}

impl BitTree64 {
    pub const INLINE_SLOTS: usize = INLINE_WORDS * FANOUT;
    pub const BLOCK_SLOTS: usize = BLOCK_SLOTS;

    fn block(&self, index: usize) -> Option<&Block> {
        if index == 0 {
            return Some(&self.head);
        }
        let position = self.spill.binary_search_by_key(&index, |entry| entry.0).ok()?;
        Some(&self.spill[position].1)
    }

    fn block_mut(&mut self, index: usize, grow: bool) -> Option<&mut Block> {
        if index == 0 {
            return Some(&mut self.head);
        }
        let position = match self.spill.binary_search_by_key(&index, |entry| entry.0) {
            Ok(position) => position,
            Err(position) if grow => {
                self.spill.insert(position, (index, Block::default()));
                position
            }
            Err(_) => return None,
        };
        Some(&mut self.spill[position].1)
    }

    pub fn contains(&self, slot: usize) -> bool {
        self.block(slot / BLOCK_SLOTS).is_some_and(|block| block.leaf(slot % BLOCK_SLOTS / FANOUT) & bit(slot) != 0)
    }

    pub fn insert(&mut self, slot: usize) -> bool {
        let block = self.block_mut(slot / BLOCK_SLOTS, true).expect("reserved bit block");
        let word = slot % BLOCK_SLOTS / FANOUT;
        let old = block.leaf(word);
        if old & bit(slot) != 0 {
            return false;
        }
        block.write(word, old | bit(slot));
        true
    }

    pub fn remove(&mut self, slot: usize) -> bool {
        let Some(block) = self.block_mut(slot / BLOCK_SLOTS, false) else { return false };
        let word = slot % BLOCK_SLOTS / FANOUT;
        let old = block.leaf(word);
        if old & bit(slot) == 0 {
            return false;
        }
        block.write(word, old & !bit(slot));
        true
    }

    pub fn is_empty(&self) -> bool {
        self.head.root == 0 && self.spill.iter().all(|(_, block)| block.root == 0)
    }

    pub fn clear(&mut self) {
        self.head.clear();
        for (_, block) in &mut self.spill {
            block.clear();
        }
    }

    /// Returns the first set slot at or after `from`.
    pub fn next_set(&self, from: usize) -> Option<usize> {
        if from < BLOCK_SLOTS
            && let Some(slot) = self.head.next(from)
        {
            return Some(slot);
        }
        let start = from / BLOCK_SLOTS;
        let spill = self.spill.partition_point(|(index, _)| *index < start);
        self.spill[spill..].iter().find_map(|(index, block)| {
            let base = index * BLOCK_SLOTS;
            block.next(from.saturating_sub(base)).map(|slot| base + slot)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + Clone + '_ {
        self.words().flat_map(|(word, lanes)| bits(lanes).map(move |lane| word * FANOUT + lane))
    }

    fn blocks(&self) -> impl Iterator<Item = (usize, &Block)> + Clone {
        core::iter::once((0, &self.head)).chain(self.spill.iter().map(|(index, block)| (*index, block)))
    }

    /// Walks nonempty leaf words as (word index, lanes).
    pub fn words(&self) -> impl Iterator<Item = (usize, u64)> + Clone + '_ {
        self.blocks().flat_map(|(index, block)| block.words(block).map(move |(word, lanes)| (index * LEAF_WORDS + word, lanes)))
    }

    /// Walks only the nonempty intersections of leaf words.
    pub fn intersection_words<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = (usize, u64)> + Clone + 'a {
        self.blocks().flat_map(move |(index, block)| {
            other
                .block(index)
                .into_iter()
                .flat_map(move |other| block.words(other).map(move |(word, lanes)| (index * LEAF_WORDS + word, lanes)))
        })
    }

    pub fn union_with(&mut self, other: &Self) {
        for (index, source) in other.blocks().filter(|(_, block)| block.root != 0) {
            let block = self.block_mut(index, true).expect("reserved bit block");
            for (word, lanes) in source.words(source) {
                let previous = block.leaf(word);
                let combined = previous | lanes;
                if combined != previous {
                    block.write(word, combined);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "bit_tree_tests.rs"]
mod tests;
