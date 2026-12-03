//! Per-frame budgets for offscreen row mounting.

use std::time::Duration;

/// Work allowed for offscreen mounts during one frame. Visible rows have priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountBudget {
    /// Wall-clock time spent constructing offscreen rows on native hosts.
    Time(Duration),
    /// Number of offscreen rows. Use this for deterministic replay.
    Items(usize),
}

impl MountBudget {
    /// Allow up to one cooperative slice for prefetch. Before the host
    /// reports a frame interval, and on Web, allow one row per frame.
    pub fn for_frame(interval: Duration) -> Self {
        if cfg!(target_arch = "wasm32") || interval.is_zero() {
            Self::Items(1)
        } else {
            Self::Time(interval.mul_f64(0.4).min(octara_core::runtime::task::WORK_QUANTUM))
        }
    }

    pub fn allows_prefetch(self) -> bool {
        match self {
            Self::Time(time) => !time.is_zero(),
            Self::Items(items) => items > 0,
        }
    }
}

/// Mount visible rows first, then pass each missing offscreen row to `try_prefetch`.
#[derive(Default)]
pub(super) struct MountScheduler {
    frame: Option<(Duration, MountBudget)>,
}

impl MountScheduler {
    pub(super) fn begin_frame(&mut self, tick: Duration, budget: MountBudget) {
        if self.frame.is_some_and(|(frame, _)| frame == tick) {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        let budget = match budget {
            MountBudget::Time(time) => MountBudget::Items(usize::from(!time.is_zero())),
            budget => budget,
        };
        let budget = match budget {
            MountBudget::Time(time) => MountBudget::Time(time.min(octara_core::runtime::task::WORK_QUANTUM)),
            budget => budget,
        };
        self.frame = Some((tick, budget));
    }

    /// Returns false when this row must wait for the next frame. The cost of
    /// an admitted mount is charged before another offscreen mount can start.
    pub(super) fn try_prefetch(&mut self, mount: impl FnOnce()) -> bool {
        self.try_prefetch_measured(mount, |mount| {
            // Web uses item budgets, so it needs neither an Instant implementation
            // nor an extra dependency for reading a host wall clock.
            #[cfg(not(target_arch = "wasm32"))]
            let start = std::time::Instant::now();
            mount();
            #[cfg(not(target_arch = "wasm32"))]
            return start.elapsed();
            #[cfg(target_arch = "wasm32")]
            Duration::ZERO
        })
    }

    fn try_prefetch_measured<F: FnOnce()>(&mut self, mount: F, measure: impl FnOnce(F) -> Duration) -> bool {
        let Some((_, budget)) = &mut self.frame else { return false };
        if !budget.allows_prefetch() {
            return false;
        }
        match budget {
            MountBudget::Items(items) => {
                *items -= 1;
                mount();
            }
            MountBudget::Time(time) => {
                // Mounting is indivisible. A costly row can consume the remaining
                // budget in one call, and subsequent rows wait for the next frame.
                *time = time.saturating_sub(measure(mount));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_budget_is_shared_between_layout_passes_and_refills_on_next_tick() {
        let mut scheduler = MountScheduler::default();
        let mut mounted = Vec::new();
        let first_tick = Duration::from_millis(7);
        let second_tick = Duration::from_millis(14);
        scheduler.begin_frame(first_tick, MountBudget::Items(2));
        assert!(scheduler.try_prefetch(|| mounted.push(1)));
        scheduler.begin_frame(first_tick, MountBudget::Items(2));
        assert!(scheduler.try_prefetch(|| mounted.push(2)));
        assert!(!scheduler.try_prefetch(|| mounted.push(3)));
        scheduler.begin_frame(second_tick, MountBudget::Items(2));
        assert!(scheduler.try_prefetch(|| mounted.push(3)));
        assert!(scheduler.try_prefetch(|| mounted.push(4)));
        assert!(!scheduler.try_prefetch(|| mounted.push(5)));
        assert_eq!(mounted, [1, 2, 3, 4]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn time_budget_charges_elapsed_work_and_defers_after_an_overrun() {
        let mut scheduler = MountScheduler::default();
        let interval = Duration::from_millis(10);
        scheduler.begin_frame(Duration::ZERO, MountBudget::for_frame(interval));
        fn measured(mount: impl FnOnce()) -> Duration {
            mount();
            Duration::from_millis(3)
        }
        assert!(scheduler.try_prefetch_measured(|| {}, measured));
        assert!(!scheduler.try_prefetch_measured(|| panic!("budget exhausted"), measured));
        scheduler.begin_frame(interval, MountBudget::for_frame(interval));
        assert!(scheduler.try_prefetch_measured(|| {}, measured));
    }
}
