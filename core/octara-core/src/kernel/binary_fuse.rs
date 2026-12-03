use alloc::{boxed::Box, vec, vec::Vec};

/// Immutable three-probe approximate membership for prehashed 64-bit keys.
///
/// A negative result is definitive. A positive result needs an exact check.
pub struct BinaryFuse8 {
    fingerprints: Box<[u8]>,
    segment_len: u32,
    starts: u32,
    seed: u64,
}

impl BinaryFuse8 {
    /// Tries deterministic seeds to peel a three-wise binary fuse graph.
    /// Duplicate keys are accepted. If construction fails, use exact lookup.
    pub fn new(keys: impl IntoIterator<Item = u64>) -> Option<Self> {
        let mut keys: Vec<_> = keys.into_iter().collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            return Some(Self { fingerprints: Box::new([]), segment_len: 1, starts: 0, seed: 0 });
        }

        // Keep smaller graphs peelable while amortizing the two end segments
        // on large sets. Adjacent segments share each edge, as in Graf and
        // Lemire's three-wise construction (arXiv:2201.01174).
        let small = keys.len() < 8192;
        let segment_len = (keys.len() / if small { 16 } else { 64 }).max(1).next_power_of_two().min(2048);
        let overhead = if small { keys.len().checked_mul(3)?.div_ceil(8) } else { keys.len().checked_mul(33)?.div_ceil(200) };
        let capacity = keys.len().checked_add(overhead)?.div_ceil(segment_len).max(3).checked_mul(segment_len)?;
        let starts = u32::try_from(capacity / segment_len - 2).ok()?;
        let mut filter = Self { fingerprints: vec![0; capacity].into_boxed_slice(), segment_len: segment_len as u32, starts, seed: 0 };
        let mut degrees = vec![0u32; capacity];
        let mut edges = vec![0u64; capacity];
        let mut ready = Vec::with_capacity(capacity);
        let mut peeled = Vec::with_capacity(keys.len());

        for attempt in 1..=64 {
            filter.seed = mix(attempt);
            degrees.fill(0);
            edges.fill(0);
            ready.clear();
            peeled.clear();
            for &key in &keys {
                let hash = mix(key ^ filter.seed);
                for vertex in filter.vertices(hash) {
                    degrees[vertex] += 1;
                    edges[vertex] ^= hash;
                }
            }
            ready.extend(degrees.iter().enumerate().filter_map(|(index, &degree)| (degree == 1).then_some(index)));
            while let Some(vertex) = ready.pop() {
                if degrees[vertex] != 1 {
                    continue;
                }
                let hash = edges[vertex];
                peeled.push((vertex, hash));
                for neighbor in filter.vertices(hash) {
                    degrees[neighbor] -= 1;
                    edges[neighbor] ^= hash;
                    if degrees[neighbor] == 1 {
                        ready.push(neighbor);
                    }
                }
            }
            if peeled.len() == keys.len() {
                for (vertex, hash) in peeled.into_iter().rev() {
                    filter.fingerprints[vertex] = fingerprint(hash) ^ filter.probe(hash);
                }
                return Some(filter);
            }
        }
        None
    }

    #[inline]
    pub fn may_contain(&self, key: u64) -> bool {
        BinaryFuse8Ref { fingerprints: &self.fingerprints, segment_len: self.segment_len, starts: self.starts, seed: self.seed }
            .may_contain(key)
    }

    pub fn storage_bytes(&self) -> usize {
        core::mem::size_of_val(self) + self.fingerprints.len()
    }

    /// Returns the table, segment length, and seed for build-time generation.
    pub fn parts(&self) -> (&[u8], usize, u64) {
        (&self.fingerprints, self.segment_len as usize, self.seed)
    }

    #[inline]
    fn vertices(&self, hash: u64) -> [usize; 3] {
        vertices(hash, self.segment_len, self.starts)
    }

    #[inline]
    fn probe(&self, hash: u64) -> u8 {
        let [a, b, c] = self.vertices(hash);
        self.fingerprints[a] ^ self.fingerprints[b] ^ self.fingerprints[c]
    }
}

/// A binary fuse table borrowed from prebuilt, immutable storage.
#[derive(Clone, Copy)]
pub struct BinaryFuse8Ref<'a> {
    fingerprints: &'a [u8],
    segment_len: u32,
    starts: u32,
    seed: u64,
}

impl<'a> BinaryFuse8Ref<'a> {
    /// Checks the table's shape. Supply the unmodified parts of a built filter.
    pub const fn from_parts(fingerprints: &'a [u8], segment_len: usize, seed: u64) -> Option<Self> {
        if !segment_len.is_power_of_two()
            || segment_len > 2048
            || (!fingerprints.is_empty() && (fingerprints.len() < 3 * segment_len || !fingerprints.len().is_multiple_of(segment_len)))
        {
            return None;
        }
        let starts = (fingerprints.len() / segment_len).saturating_sub(2);
        if starts > u32::MAX as usize {
            return None;
        }
        Some(Self { fingerprints, segment_len: segment_len as u32, starts: starts as u32, seed })
    }

    #[inline]
    pub fn may_contain(self, key: u64) -> bool {
        if self.fingerprints.is_empty() {
            return false;
        }
        let hash = mix(key ^ self.seed);
        let [a, b, c] = vertices(hash, self.segment_len, self.starts);
        self.fingerprints[a] ^ self.fingerprints[b] ^ self.fingerprints[c] == fingerprint(hash)
    }
}

#[inline]
fn vertices(hash: u64, segment: u32, starts: u32) -> [usize; 3] {
    let segment = segment as usize;
    let mask = segment - 1;
    let start = (((hash >> 32) * u64::from(starts)) >> 32) as usize * segment;
    [start + (hash as usize & mask), start + segment + ((hash >> 11) as usize & mask), start + 2 * segment + ((hash >> 22) as usize & mask)]
}

#[inline]
fn fingerprint(hash: u64) -> u8 {
    (hash >> 40) as u8
}

#[inline]
fn mix(mut key: u64) -> u64 {
    key = (key ^ (key >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    key = (key ^ (key >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    key ^ (key >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::test_support::{OracleRng, STEPS};
    use std::collections::HashSet;

    #[test]
    fn membership_and_density_match_hash_set_oracle() {
        let oracle: HashSet<_> = (0..STEPS as u64).map(|key| 2 * key).collect();
        let filter = BinaryFuse8::new(oracle.iter().copied().chain([2, 2])).unwrap();
        assert!(oracle.iter().all(|&key| filter.may_contain(key)));
        let mut rng = OracleRng::new(181);
        let mut false_positives = 0;
        let mut misses = 0;
        for _ in 0..STEPS {
            let query = rng.next() % (4 * STEPS as u64);
            let found = filter.may_contain(query);
            let expected = oracle.contains(&query);
            assert!(!expected || found);
            misses += usize::from(!expected);
            false_positives += usize::from(found && !expected);
        }
        assert!((280..520).contains(&(false_positives * 100_000 / misses)), "{false_positives} false positives in {misses} misses");
        let bytes = filter.storage_bytes();
        let exact_payload = oracle.capacity() * core::mem::size_of::<u64>();
        assert!(bytes * 3 < exact_payload);
        assert!(bytes * 8 < 95 * STEPS / 10);
        assert!(!BinaryFuse8::new([]).unwrap().may_contain(0));
        std::eprintln!(
            "{false_positives} false positives in {misses} absent queries, {bytes} filter bytes vs {exact_payload} exact key bytes"
        );
    }
}
