use super::AppRuntime;
use serde::{Deserialize, Serialize};
use std::{cell::Cell, sync::Arc};

/// The initial seed and current sequence position of a SplitMix64 generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RandomState {
    pub seed: u64,
    pub state: u64,
}

impl RandomState {
    pub const fn from_seed(seed: u64) -> Self {
        Self { seed, state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}

/// An app-owned reproducible random sequence available through `BuildCx::context`.
#[derive(Clone)]
pub struct DeterministicRandom(Arc<Cell<RandomState>>);

impl DeterministicRandom {
    pub fn state(&self) -> RandomState {
        self.0.get()
    }

    pub fn next_u64(&self) -> u64 {
        let mut state = self.state();
        let value = state.next_u64();
        self.0.set(state);
        value
    }
}

impl AppRuntime {
    /// Initialize this application's sequence once. An already-restored sequence keeps its state.
    pub fn init_deterministic_random(&mut self, seed: u64) -> DeterministicRandom {
        self.deterministic_random().unwrap_or_else(|| self.restore_deterministic_random(RandomState::from_seed(seed)))
    }

    pub fn deterministic_random(&self) -> Option<DeterministicRandom> {
        self.world.context(self.world.root_scope())
    }

    /// Set the sequence position before running a deterministic replay.
    pub fn restore_deterministic_random(&mut self, state: RandomState) -> DeterministicRandom {
        if let Some(random) = self.deterministic_random() {
            random.0.set(state);
            return random;
        }
        #[expect(clippy::arc_with_non_send_sync, reason = "the sequence is shared only on its owning application thread")]
        let random = DeterministicRandom(Arc::new(Cell::new(state)));
        self.world.provide(self.world.root_scope(), random.clone());
        random
    }
}
