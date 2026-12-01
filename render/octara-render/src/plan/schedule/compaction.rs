//! Stable draw compaction over the dense domains assigned by the overlap planner.

use octara_kernel::{BumpVec, FrameBump};
use std::sync::Mutex;

/// The high half preserves the painter dependency rank. The low half groups
/// pipeline and fixed resource state within a rank. Indexed textures use the
/// pipeline state alone because the texture index travels with each instance.
#[derive(Clone, Copy, Debug, Default, PartialOrd, Ord, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct DrawKey(u64);

const _: () = assert!(size_of::<DrawKey>() == 8 && align_of::<DrawKey>() == align_of::<u64>());

impl DrawKey {
    pub(super) fn new(rank: u32, state: u32) -> Self {
        Self(u64::from(rank) << u32::BITS | u64::from(state))
    }

    fn rank(self) -> usize {
        (self.0 >> u32::BITS) as usize
    }

    fn state(self) -> usize {
        self.0 as u32 as usize
    }
}

#[derive(Default)]
pub(super) struct DrawCompactor {
    // Exclusive access uses get_mut. The mutex preserves the owning
    // renderer's Sync contract without acquiring a lock.
    arena: Mutex<Option<FrameBump>>,
}

impl DrawCompactor {
    pub(super) fn emit<T>(&mut self, draws: &[T], key: impl Fn(&T) -> DrawKey, mut emit: impl FnMut(&T)) {
        if draws.windows(2).all(|pair| key(&pair[0]) <= key(&pair[1])) {
            draws.iter().for_each(emit);
            return;
        }

        let mut ranks = 0;
        let mut states = 0;
        for draw in draws {
            let key = key(draw);
            ranks = ranks.max(key.rank() + 1);
            states = states.max(key.state() + 1);
        }
        // Draw states are interned densely. Each dependency rank can advance
        // by one past an earlier draw, so the maximum rank is also below N.
        debug_assert!(ranks <= draws.len() && states <= draws.len());
        let arena = self.arena.get_mut().expect("exclusive draw scratch").get_or_insert_with(FrameBump::new);
        arena.reserve_capacity((ranks + states + 2 * draws.len()) * size_of::<u32>());
        arena.reset();

        let mut counts = zeroes(arena, ranks + states);
        let (by_rank, by_state) = counts.split_at_mut(ranks);
        let mut temporary = zeroes(arena, draws.len());
        let mut ordered = zeroes(arena, draws.len());
        for draw in draws {
            let key = key(draw);
            by_rank[key.rank()] += 1;
            by_state[key.state()] += 1;
        }
        prefix_offsets(by_state);
        prefix_offsets(by_rank);

        for (i, draw) in draws.iter().enumerate() {
            place(&mut temporary, by_state, key(draw).state(), i as u32);
        }
        for &i in temporary.iter() {
            place(&mut ordered, by_rank, key(&draws[i as usize]).rank(), i);
        }
        for &i in ordered.iter() {
            emit(&draws[i as usize]);
        }
    }
}

fn zeroes(arena: &FrameBump, len: usize) -> BumpVec<'_, u32> {
    let mut result = arena.try_vec(len).expect("reserved draw scratch");
    for _ in 0..len {
        result.try_push(0).expect("draw scratch slot");
    }
    result
}

fn prefix_offsets(counts: &mut [u32]) {
    let mut offset = 0;
    for count in counts {
        let len = *count;
        *count = offset;
        offset += len;
    }
}

fn place(output: &mut [u32], offsets: &mut [u32], digit: usize, index: u32) {
    let offset = &mut offsets[digit];
    output[*offset as usize] = index;
    *offset += 1;
}

#[cfg(test)]
mod tests;
