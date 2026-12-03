use rustix::time::{ClockId, clock_gettime};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct InputClock {
    last: Option<Sample>,
}

struct Sample {
    raw: u32,
    at: Instant,
    received: Instant,
}

impl InputClock {
    pub(super) fn event(&mut self, raw: u32) -> Instant {
        let received = Instant::now();
        let clock = clock_gettime(ClockId::Monotonic);
        let local = (clock.tv_sec as u32).wrapping_mul(1000).wrapping_add(clock.tv_nsec as u32 / 1_000_000);
        self.normalize(raw, local, received)
    }

    fn normalize(&mut self, raw: u32, local: u32, received: Instant) -> Instant {
        const MAX_CLOCK_GAP: Duration = Duration::from_secs(5);
        // Linux compositor clocks commonly share CLOCK_MONOTONIC. Subtract the
        // modulo age directly to preserve the timing of already queued events.
        let age = Duration::from_millis(u64::from(local.wrapping_sub(raw)));
        let direct = (age <= MAX_CLOCK_GAP).then(|| received.checked_sub(age)).flatten();
        let mut at = direct.unwrap_or(received);
        if let Some(previous) = &self.last {
            let received_gap = received.saturating_duration_since(previous.received);
            let delta = raw.wrapping_sub(previous.raw).cast_signed();
            let source_gap = Duration::from_millis(u64::from(delta.unsigned_abs()));
            if delta < 0 && source_gap <= MAX_CLOCK_GAP && received_gap <= MAX_CLOCK_GAP {
                return previous.at;
            }
            // A compositor may use a different origin. Follow its relative clock
            // until a discontinuity indicates that it restarted or was suspended.
            if direct.is_none() && delta >= 0 && source_gap.abs_diff(received_gap) <= MAX_CLOCK_GAP {
                at = previous.at.checked_add(source_gap).unwrap_or(received);
            }
            at = at.max(previous.at);
        }
        self.last = Some(Sample { raw, at, received });
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_delayed_events_across_the_server_clock_wrap() {
        let mut clock = InputClock::default();
        let arrival = Instant::now();
        assert_eq!(clock.normalize(u32::MAX - 4, 25, arrival), arrival - Duration::from_millis(30));
        assert_eq!(clock.normalize(5, 25, arrival), arrival - Duration::from_millis(20));
        assert_eq!(clock.normalize(3, 25, arrival), arrival - Duration::from_millis(20));
        assert_eq!(clock.normalize(15, 25, arrival), arrival - Duration::from_millis(10));
    }

    #[test]
    fn follows_a_different_origin_and_reanchors_after_suspend() {
        let mut clock = InputClock::default();
        let arrival = Instant::now();
        assert_eq!(clock.normalize(1_000_000, 10_000, arrival), arrival);
        assert_eq!(clock.normalize(1_000_010, 10_001, arrival + Duration::from_millis(1)), arrival + Duration::from_millis(10));
        let resumed = arrival + Duration::from_secs(100);
        assert_eq!(clock.normalize(8, 110_000, resumed), resumed);
        assert_eq!(clock.normalize(28, 110_025, resumed + Duration::from_millis(25)), resumed + Duration::from_millis(20));
    }
}
