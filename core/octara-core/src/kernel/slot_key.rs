//! Compact generational keys for dense entity columns.

/// A dense 22-bit entity index paired with a 10-bit generation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct EntitySlot(u32);

const _: () = assert!(size_of::<EntitySlot>() == 4 && align_of::<EntitySlot>() == 4);

impl EntitySlot {
    const INDEX_BITS: u32 = 22;

    /// Number of distinct indices available at any one time.
    pub const CAPACITY: u32 = 1 << Self::INDEX_BITS;
    pub const MAX_GENERATION: u16 = (1 << (u32::BITS - Self::INDEX_BITS)) - 1;

    /// Packs an index and generation if both fit.
    pub const fn new(index: u32, generation: u16) -> Option<Self> {
        if index >= Self::CAPACITY || generation > Self::MAX_GENERATION {
            return None;
        }
        Some(Self((generation as u32) << Self::INDEX_BITS | index))
    }

    /// Reconstructs the key from its packed representation.
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn index(self) -> u32 {
        self.0 & (Self::CAPACITY - 1)
    }

    pub const fn generation(self) -> u16 {
        (self.0 >> Self::INDEX_BITS) as u16
    }

    /// Advances to the next generation. Retire the index on exhaustion.
    pub const fn next_generation(self) -> Option<Self> {
        Self::new(self.index(), self.generation() + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::EntitySlot;
    use crate::kernel::test_support::{OracleRng, STEPS};

    #[test]
    fn differential_oracle() {
        const INDICES: u32 = 4_194_304;
        const GENERATIONS: u16 = 1024;
        let mut rng = OracleRng::new(0x55fd_a8d4_12c4_bee1);

        for _ in 0..STEPS {
            let packed = rng.next() as u32;
            let index = packed % INDICES;
            let generation = (packed / INDICES) as u16;
            let slot = EntitySlot::from_bits(packed);
            assert_eq!((slot.index(), slot.generation()), (index, generation));
            assert_eq!(EntitySlot::new(index, generation), Some(slot));
            assert_eq!(slot.next_generation().map(EntitySlot::bits), packed.checked_add(INDICES));

            let invalid_index = rng.next() as u32 % (INDICES + 1024);
            let invalid_generation = rng.next() as u16 % (GENERATIONS + 16);
            let expected = (invalid_index < INDICES && invalid_generation < GENERATIONS)
                .then(|| u32::from(invalid_generation) * INDICES + invalid_index);
            assert_eq!(EntitySlot::new(invalid_index, invalid_generation).map(EntitySlot::bits), expected);
        }

        assert_eq!(EntitySlot::new(INDICES - 1, GENERATIONS - 1).unwrap().bits(), u32::MAX);
        assert_eq!(EntitySlot::new(INDICES, 0), None);
        assert_eq!(EntitySlot::new(0, GENERATIONS), None);
    }
}
