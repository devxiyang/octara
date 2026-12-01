//! Damage bins that can be merged into one stable indirect draw.

use super::{CompositorSlot, DamageRect, Draw, PlannedBatch};
use bytemuck::{Pod, Zeroable};

/// A CPU visibility mask consumed by the native subgroup shaders.
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct CompactionMask {
    pub words: [u32; 8],
    pub first: u32,
    pub count: u32,
}

impl CompactionMask {
    pub const CAPACITY: usize = 256;
    const MIN_INSTANCES: usize = 32;
    const MIN_RANGES: u32 = 8;

    pub fn supports(batch: &PlannedBatch, core: bool) -> bool {
        Self::supports_count(batch) && !batch.mesh && (matches!(batch.draw, Draw::Image(_)) || core && batch.draw == Draw::Quad)
    }

    pub fn for_damage(batch: &PlannedBatch, damage: DamageRect, spatials: &[CompositorSlot]) -> Option<Self> {
        if !Self::supports_count(batch) {
            return None;
        }
        let mut mask = Self { words: [0; 8], first: batch.instances.start, count: batch.instances.len() as u32 };
        let runs = batch.visible_ranges(damage.rect(), spatials, |range| {
            for index in range {
                let i = (index - mask.first) as usize;
                mask.words[i / 32] |= 1 << (i % 32);
            }
        });
        (runs >= Self::MIN_RANGES).then_some(mask)
    }

    fn supports_count(batch: &PlannedBatch) -> bool {
        (Self::MIN_INSTANCES..=Self::CAPACITY).contains(&batch.instances.len())
    }
}

/// A small, frame-local directory keyed by the scheduled batch and damage strip.
/// Batch addresses serve as identities. The directory never dereferences them.
pub struct CompactionPlan<T> {
    entries: [Option<(usize, DamageRect, T)>; BATCH_LIMIT],
    len: usize,
}

const BATCH_LIMIT: usize = 16;

impl<T> Default for CompactionPlan<T> {
    fn default() -> Self {
        Self { entries: [const { None }; BATCH_LIMIT], len: 0 }
    }
}

impl<T> CompactionPlan<T> {
    pub const LIMIT: usize = BATCH_LIMIT;

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn insert(&mut self, batch: &PlannedBatch, damage: DamageRect, draw: T) {
        debug_assert!(self.len() < Self::LIMIT);
        self.entries[self.len] = Some((std::ptr::from_ref(batch).addr(), damage, draw));
        self.len += 1;
    }

    pub fn get(&self, batch: &PlannedBatch, damage: DamageRect) -> Option<&T> {
        let key = std::ptr::from_ref(batch).addr();
        self.entries[..self.len].iter().flatten().find_map(|(address, region, draw)| (*address == key && *region == damage).then_some(draw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::geometry::Rect;

    #[test]
    fn packs_non_power_of_two_bin_without_reordering_runs() {
        let mut batch = PlannedBatch::new(Draw::Quad, 5);
        for index in 0..95 {
            let y = if index % 3 == 0 { 0.0 } else { 10.0 };
            batch.extend(index + 5, Rect::new(0.0, y, 1.0, 1.0), 0);
        }
        let damage = DamageRect::from_scan_rect(octara_kernel::ScanRect::new(0, 0, 1, 1));
        let mask = CompactionMask::for_damage(&batch, damage, &[]).unwrap();
        assert_eq!([mask.first, mask.count], [5, 95]);
        let mut prefix = 0;
        for index in 0..CompactionMask::CAPACITY {
            let visible = (mask.words[index / 32] >> (index % 32)) & 1;
            assert_eq!(visible, u32::from(index < 95 && index % 3 == 0));
            if visible != 0 {
                assert_eq!(prefix, index / 3);
                prefix += 1;
            }
        }
        assert_eq!(prefix, 32);
    }
}
