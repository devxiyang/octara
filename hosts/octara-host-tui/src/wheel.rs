use octara_core::model::input::Modifiers;
use octara_core::model::motion::Spring;
use octara_core::model::scroll::ScrollPolicy;
use octara_core::runtime::scroll::ScrollPhysics;
use std::time::{Duration, Instant};

pub(crate) struct TuiScrollPhysics;

impl ScrollPhysics for TuiScrollPhysics {
    fn wheel_spring(&self, _: ScrollPolicy) -> Option<Spring> {
        None
    }
}

const BURST_GAP: Duration = Duration::from_millis(30);
const QUICK_STEP: Duration = Duration::from_millis(12);

#[derive(Default)]
pub(crate) struct WheelBurst {
    last: Option<Duration>,
    direction: (i8, i8),
    multiplier: u8,
}

impl WheelBurst {
    pub(crate) fn sample(&mut self, now: Duration, x: i8, y: i8, speed: f32) -> (f32, f32) {
        let direction = (x.signum(), y.signum());
        if direction == (0, 0) {
            return (0.0, 0.0);
        }
        let elapsed = self.last.map_or(BURST_GAP, |last| now.saturating_sub(last));
        self.multiplier = if direction != self.direction || elapsed >= BURST_GAP {
            1
        } else if elapsed <= QUICK_STEP {
            (self.multiplier + 1).min(3)
        } else {
            self.multiplier.saturating_sub(1).max(1)
        };
        self.last = Some(now);
        self.direction = direction;
        let step = scroll_speed(speed) * f32::from(self.multiplier);
        (f32::from(x) * step, f32::from(y) * step)
    }
}

fn scroll_speed(speed: f32) -> f32 {
    if speed.is_finite() { speed.clamp(0.0, 12.0) } else { 1.0 }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct WheelRoute {
    pub col: usize,
    pub row: usize,
    pub modifiers: Modifiers,
    pub direction: (i8, i8),
}

#[derive(Clone, Copy)]
pub(crate) struct WheelReport {
    pub route: WheelRoute,
    pub delta: (f32, f32),
}

/// Deliver the first tick immediately and merge compatible follow-up ticks
/// across terminal reads until the next frame.
#[derive(Default)]
pub(crate) struct WheelFrames {
    frame: Option<(Instant, WheelRoute)>,
    pending: Option<WheelReport>,
}

impl WheelFrames {
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.and(self.frame.map(|(deadline, _)| deadline))
    }

    pub fn take(&mut self) -> Option<WheelReport> {
        self.frame = None;
        self.pending.take()
    }

    pub fn push(&mut self, now: Instant, interval: Duration, report: WheelReport, speed: f32) -> [Option<WheelReport>; 2] {
        if self.frame.is_some_and(|(deadline, route)| now < deadline && route == report.route) {
            let limit = scroll_speed(speed) * 6.0;
            let pending = self.pending.get_or_insert(WheelReport { delta: (0.0, 0.0), ..report });
            pending.delta.0 = (pending.delta.0 + report.delta.0).clamp(-limit, limit);
            pending.delta.1 = (pending.delta.1 + report.delta.1).clamp(-limit, limit);
            return [None, None];
        }
        let pending = self.take();
        self.frame = Some((now + interval, report.route));
        [pending, Some(report)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_accelerate_softly_and_idle_or_reversal_restores_a_single_line() {
        let mut burst = WheelBurst::default();
        let mut sample = |ms, y| burst.sample(Duration::from_millis(ms), 0, y, 1.0).1;
        assert_eq!(sample(0, 1), 1.0);
        assert_eq!(sample(4, 1), 2.0);
        assert_eq!(sample(8, 1), 3.0);
        assert_eq!(sample(9, 1), 3.0);
        assert_eq!(sample(24, 1), 2.0);
        assert_eq!(sample(25, -1), -1.0);
        assert_eq!(sample(60, -1), -1.0);
        assert_eq!(burst.sample(Duration::from_millis(61), 1, 0, 2.5), (2.5, 0.0));
    }

    #[test]
    fn wheel_reads_merge_until_the_frame_and_flush_before_a_new_route() {
        let start = Instant::now();
        let interval = Duration::from_millis(8);
        let mut frames = WheelFrames::default();
        let route = WheelRoute { col: 1, row: 2, modifiers: Modifiers::empty(), direction: (0, 1) };
        let report = WheelReport { route, delta: (0.0, 1.0) };
        assert_eq!(frames.push(start, interval, report, 1.0)[1].unwrap().delta, (0.0, 1.0));
        assert_eq!(frames.deadline(), None);
        for ms in 1..8 {
            assert!(frames.push(start + Duration::from_millis(ms), interval, report, 1.0).into_iter().all(|item| item.is_none()));
        }
        assert_eq!(frames.deadline(), Some(start + interval));

        let reverse = WheelReport { route: WheelRoute { direction: (0, -1), ..route }, delta: (0.0, -1.0) };
        let [pending, immediate] = frames.push(start + Duration::from_millis(7), interval, reverse, 1.0);
        assert_eq!(pending.unwrap().delta, (0.0, 6.0));
        assert_eq!(immediate.unwrap().delta, (0.0, -1.0));
        assert_eq!(frames.deadline(), None);
    }
}
