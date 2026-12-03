//! Word-parallel Unicode string matching for short search patterns.

use alloc::vec::Vec;
use core::ops::Range;

const WORD_BITS: usize = u64::BITS as usize;
const ROWS_PER_BLOCK: usize = 2 * WORD_BITS;
const PAIR_GROUPS: usize = u16::BITS as usize;
const SIGNATURE_COLUMNS: usize = WORD_BITS + PAIR_GROUPS * PAIR_GROUPS;

#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct BitmapBlock([u64; 2]);

const _: () = assert!(core::mem::size_of::<BitmapBlock>() == 16 && core::mem::align_of::<BitmapBlock>() == 16);

/// A case-sensitive search pattern of up to 64 Unicode scalar values.
///
/// Compile once and reuse it across candidates. Callers can normalize text
/// before building patterns and indexes to implement case-insensitive matching.
pub struct BitPattern {
    ascii: [u64; 128],
    unicode: [(char, u64); WORD_BITS],
    unicode_len: usize,
    len: usize,
    last_bit: u64,
    signature: Signature,
}

impl BitPattern {
    /// Returns `None` when the pattern exceeds 64 Unicode scalar values.
    pub fn new(pattern: &str) -> Option<Self> {
        let mut compiled =
            Self { ascii: [0; 128], unicode: [('\0', 0); WORD_BITS], unicode_len: 0, len: 0, last_bit: 0, signature: Signature::default() };
        for (index, character) in pattern.chars().enumerate() {
            if index == WORD_BITS {
                return None;
            }
            let bit = 1 << index;
            compiled.signature.record(character);
            if character.is_ascii() {
                compiled.ascii[character as usize] |= bit;
            } else {
                let entries = &mut compiled.unicode[..compiled.unicode_len];
                if let Some((_, mask)) = entries.iter_mut().find(|entry| entry.0 == character) {
                    *mask |= bit;
                } else {
                    compiled.unicode[compiled.unicode_len] = (character, bit);
                    compiled.unicode_len += 1;
                }
            }
            compiled.len += 1;
            compiled.last_bit = bit;
        }
        compiled.unicode[..compiled.unicode_len].sort_unstable_by_key(|entry| entry.0);
        Some(compiled)
    }

    /// Returns the unit-cost Levenshtein edit distance to the entire candidate.
    pub fn edit_distance(&self, candidate: &str) -> usize {
        self.myers::<false>(candidate)
    }

    /// Returns the minimum unit-cost Levenshtein edit distance across all
    /// substrings of the candidate, including the empty substring.
    pub fn substring_distance(&self, candidate: &str) -> usize {
        self.myers::<true>(candidate)
    }

    /// Tests whether the candidate starts with this exact pattern.
    pub fn matches_prefix(&self, candidate: &str) -> bool {
        candidate.chars().zip(0..self.len).take_while(|&(character, position)| self.positions(character) & (1 << position) != 0).count()
            == self.len
    }

    fn myers<const SUBSTRING: bool>(&self, candidate: &str) -> usize {
        if self.last_bit == 0 {
            return if SUBSTRING { 0 } else { candidate.chars().count() };
        }

        // Myers stores the signs of the vertical differences of one DP column
        // in two words. The addition propagates adjacent horizontal matches.
        // https://doi.org/10.1145/316542.316550
        let mut positive = u64::MAX;
        let mut negative = 0;
        let mut distance = self.len;
        let mut best = distance;
        for character in candidate.chars() {
            let equal = self.positions(character);
            let vertical = equal | negative;
            let horizontal = ((equal & positive).wrapping_add(positive) ^ positive) | equal;
            let horizontal_positive = negative | !(horizontal | positive);
            let horizontal_negative = positive & horizontal;
            distance += usize::from(horizontal_positive & self.last_bit != 0);
            distance -= usize::from(horizontal_negative & self.last_bit != 0);
            // A substring can start anywhere, so its top-row difference is zero.
            let shifted_positive = (horizontal_positive << 1) | u64::from(!SUBSTRING);
            let shifted_negative = horizontal_negative << 1;
            positive = shifted_negative | !(vertical | shifted_positive);
            negative = shifted_positive & vertical;
            if SUBSTRING {
                best = best.min(distance);
                if best == 0 {
                    return 0;
                }
            }
        }
        if SUBSTRING { best } else { distance }
    }

    /// Returns the scalar range from the first matching character to the end
    /// of the first complete subsequence. Subtract the pattern length from the
    /// span length to score the gaps in that match.
    pub fn subsequence_span(&self, candidate: &str) -> Option<Range<usize>> {
        if self.last_bit == 0 {
            return Some(0..0);
        }
        if candidate.is_ascii() {
            // The mask keeps the checked ASCII fast path within the table bounds.
            return self.subsequence_masks(candidate.bytes().map(|byte| self.ascii[usize::from(byte & 0x7f)]));
        }
        self.subsequence_masks(candidate.chars().map(|character| self.positions(character)))
    }

    #[inline]
    fn subsequence_masks(&self, mut masks: impl Iterator<Item = u64>) -> Option<Range<usize>> {
        let start = masks.position(|positions| positions & 1 != 0)?;
        if self.last_bit == 1 {
            return Some(start..start + 1);
        }
        // Shift the reached prefixes to consume a character and keep them
        // available when the current character is skipped.
        let mut reached = 1;
        for (offset, positions) in masks.enumerate() {
            reached |= (reached << 1) & positions;
            if reached & self.last_bit != 0 {
                return Some(start..start + offset + 2);
            }
        }
        None
    }

    #[inline]
    fn positions(&self, character: char) -> u64 {
        if character.is_ascii() {
            return self.ascii[character as usize];
        }
        let unicode = &self.unicode[..self.unicode_len];
        unicode.binary_search_by_key(&character, |entry| entry.0).map_or(0, |index| unicode[index].1)
    }
}

/// A reusable subsequence index over candidates in insertion order.
///
/// The index intersects character and ordered character-pair presence bitmaps,
/// then calculates exact spans for the remaining candidates. Collisions can add
/// verification work but preserve every match.
pub struct BitSearchIndex<T> {
    candidates: Vec<T>,
    presence: Vec<BitmapBlock>,
}

impl<T: AsRef<str>> BitSearchIndex<T> {
    /// Builds a reusable index with 320 bitmap bits per candidate.
    pub fn new(candidates: impl IntoIterator<Item = T>) -> Self {
        let candidates: Vec<_> = candidates.into_iter().collect();
        let blocks = candidates.len().div_ceil(ROWS_PER_BLOCK);
        let mut presence = alloc::vec![BitmapBlock([0; 2]); SIGNATURE_COLUMNS * blocks];

        for (index, candidate) in candidates.iter().enumerate() {
            let block = index / ROWS_PER_BLOCK;
            let lane = (index % ROWS_PER_BLOCK) / WORD_BITS;
            let bit = 1 << (index % WORD_BITS);
            let mut signature = Signature::default();
            for character in candidate.as_ref().chars() {
                signature.record(character);
            }
            for column in signature.columns() {
                presence[column * blocks + block].0[lane] |= bit;
            }
        }
        Self { candidates, presence }
    }

    /// Returns the candidates in index order.
    pub fn candidates(&self) -> &[T] {
        &self.candidates
    }

    /// Visits exact subsequence matches in candidate order with no allocations.
    pub fn filter_subsequences(&self, pattern: &BitPattern, mut matched: impl FnMut(usize, Range<usize>)) {
        self.filter_candidates(pattern, |index| {
            if let Some(span) = pattern.subsequence_span(self.candidates[index].as_ref()) {
                matched(index, span);
            }
        });
    }

    /// Visits exact substring matches in candidate order with no allocations.
    pub fn filter_substrings(&self, pattern: &BitPattern, mut matched: impl FnMut(usize)) {
        self.filter_candidates(pattern, |index| {
            if pattern.substring_distance(self.candidates[index].as_ref()) == 0 {
                matched(index);
            }
        });
    }

    fn filter_candidates(&self, pattern: &BitPattern, mut visit: impl FnMut(usize)) {
        if pattern.last_bit == 0 {
            for index in 0..self.candidates.len() {
                visit(index);
            }
            return;
        }

        let mut columns: [&[BitmapBlock]; SIGNATURE_COLUMNS] = [&[]; SIGNATURE_COLUMNS];
        let mut column_count = 0;
        let blocks = self.candidates.len().div_ceil(ROWS_PER_BLOCK);
        for column in pattern.signature.columns() {
            let start = column * blocks;
            columns[column_count] = &self.presence[start..start + blocks];
            column_count += 1;
        }
        let columns = &columns[..column_count];
        for block in 0..blocks {
            for (lane, bits) in intersect(columns, block).into_iter().enumerate() {
                let base = block * ROWS_PER_BLOCK + lane * WORD_BITS;
                for bit in set_bits(bits) {
                    visit(base + bit);
                }
            }
        }
    }
}

#[derive(Default)]
struct Signature {
    characters: u64,
    previous_groups: u16,
    predecessors: [u16; PAIR_GROUPS],
}

impl Signature {
    fn record(&mut self, character: char) {
        let code = character as usize;
        self.characters |= 1 << (code % WORD_BITS);
        // Fold the upper bits so ASCII characters that share a low nibble
        // have a better chance of landing in different pair groups.
        let group = (code ^ (code >> 4)) % PAIR_GROUPS;
        self.predecessors[group] |= self.previous_groups;
        self.previous_groups |= 1 << group;
    }

    fn columns(&self) -> impl Iterator<Item = usize> + '_ {
        // A match requires every character and every ordered pair from
        // the pattern to occur in the candidate.
        set_bits(self.characters).chain(
            self.predecessors
                .iter()
                .enumerate()
                .flat_map(|(right, &left)| set_bits(u64::from(left)).map(move |left| WORD_BITS + right * PAIR_GROUPS + left)),
        )
    }
}

fn set_bits(mut bits: u64) -> impl Iterator<Item = usize> {
    core::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let position = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(position)
    })
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline]
fn intersect(columns: &[&[BitmapBlock]], block: usize) -> [u64; 2] {
    use core::arch::aarch64::*;

    // SAFETY: Each checked array reference covers both lanes and NEON is enabled.
    unsafe {
        let mut overlap = vdupq_n_u64(u64::MAX);
        for column in columns {
            overlap = vandq_u64(overlap, vld1q_u64(column[block].0.as_ptr()));
        }
        [vgetq_lane_u64::<0>(overlap), vgetq_lane_u64::<1>(overlap)]
    }
}

#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
#[inline]
fn intersect(columns: &[&[BitmapBlock]], block: usize) -> [u64; 2] {
    columns.iter().fold([u64::MAX; 2], |[a, b], column| {
        let [x, y] = column[block].0;
        [a & x, b & y]
    })
}

#[cfg(test)]
mod tests;
