use std::time::Duration;

/// Local UI work admission order. FIFO within a lane is based on spawn order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum WorkPriority {
    /// Input, cancellation and compositor control.
    P0,
    /// Visible reactive work and layout.
    P1,
    /// Offscreen mounting and prefetch.
    P2,
    /// Cold assets and cache maintenance.
    P3,
}

pub(crate) const LANES: usize = 4;

/// Maximum cooperative work quantum before yielding to the next host cycle.
pub const WORK_QUANTUM: Duration = Duration::from_micros(500);

/// Measures one cooperative slice, with an explicit clock for simulation.
pub(super) struct Quantum {
    start: Duration,
    #[cfg(not(target_family = "wasm"))]
    wall: Option<std::time::Instant>,
}

impl Quantum {
    pub(super) fn new(now: Duration, realtime: bool) -> Self {
        #[cfg(target_family = "wasm")]
        let _ = realtime;
        Self {
            start: now,
            #[cfg(not(target_family = "wasm"))]
            wall: realtime.then(std::time::Instant::now),
        }
    }

    pub(super) fn expired(&self, now: Duration) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if self.wall.is_some_and(|start| start.elapsed() >= WORK_QUANTUM) {
            return true;
        }
        now.saturating_sub(self.start) >= WORK_QUANTUM
    }
}
