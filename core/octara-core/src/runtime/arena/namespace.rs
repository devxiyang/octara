use std::sync::atomic::{AtomicU32, Ordering};

pub(super) const GENERATION_BITS: u32 = 24;
pub(super) const MAX_GENERATION: u32 = (1 << GENERATION_BITS) - 1;

const SLOTS: usize = u8::MAX as usize + 1;
const LEASED: u32 = 1 << 31;

pub(super) static NAMESPACES: NamespacePool = NamespacePool::new();

pub(super) struct NamespacePool {
    cursor: AtomicU32,
    slots: [AtomicU32; SLOTS],
}

impl NamespacePool {
    pub(super) const fn new() -> Self {
        Self { cursor: AtomicU32::new(0), slots: [const { AtomicU32::new(0) }; SLOTS] }
    }

    pub(super) fn acquire(&self) -> Option<Namespace<'_>> {
        let start = self.cursor.fetch_add(1, Ordering::Relaxed) as u8;
        for offset in 0..=u8::MAX {
            let slot = start.wrapping_add(offset);
            let state = &self.slots[usize::from(slot)];
            let first_generation = state.load(Ordering::Relaxed);
            if first_generation <= MAX_GENERATION
                && state.compare_exchange(first_generation, LEASED, Ordering::Acquire, Ordering::Relaxed).is_ok()
            {
                return Some(Namespace { state, slot, first_generation, latest_generation: first_generation });
            }
        }
        None
    }
}

/// One live world owns each namespace. A later world starts above every
/// generation issued by the previous owner, so copied handles cannot alias.
pub(super) struct Namespace<'a> {
    state: &'a AtomicU32,
    slot: u8,
    first_generation: u32,
    latest_generation: u32,
}

impl Namespace<'_> {
    pub(super) fn slot(&self) -> u8 {
        self.slot
    }

    pub(super) fn identity(&self) -> u32 {
        (u32::from(self.slot) << GENERATION_BITS) | self.first_generation
    }

    pub(super) fn first_generation(&self) -> u32 {
        self.first_generation
    }

    pub(super) fn issued(&mut self, generation: u32) {
        self.latest_generation = self.latest_generation.max(generation);
    }
}

impl Drop for Namespace<'_> {
    fn drop(&mut self) {
        self.state.store(self.latest_generation + 1, Ordering::Release);
    }
}
