//! Deterministic frame admission and feedback policy for native presentation.

use std::time::Duration;

const LIGHT: Duration = Duration::from_millis(3);
const HEAVY: Duration = Duration::from_millis(6);
const LIGHT_SAMPLES: u8 = 8;
const OVERRUN_SAMPLES: u8 = 3;
const RECOVERY_SAMPLES: u8 = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameBackpressure {
    #[default]
    Normal,
    Congested,
}

impl FrameBackpressure {
    pub const fn defer_background(self) -> bool {
        matches!(self, Self::Congested)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameCadence {
    #[default]
    Idle,
    Low,
    Standard,
    Interactive,
}

impl FrameCadence {
    pub const fn hz(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Low => 24,
            Self::Standard => 60,
            Self::Interactive => 120,
        }
    }

    pub fn interval(self) -> Option<Duration> {
        let hz = self.hz();
        (hz != 0).then(|| Duration::from_nanos(1_000_000_000 / u64::from(hz)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FrameObservation {
    pub gpu: Option<Duration>,
    pub budget: Duration,
    pub missed_deadline: bool,
}

#[derive(Default)]
pub struct FramePacer {
    wide: bool,
    light: u8,
    overruns: u8,
    recovery: u8,
    backpressure: FrameBackpressure,
    cadence: FrameCadence,
}

impl FramePacer {
    pub const fn in_flight_limit(&self) -> usize {
        if self.wide { 2 } else { 1 }
    }

    pub const fn backpressure(&self) -> FrameBackpressure {
        self.backpressure
    }

    pub const fn cadence(&self) -> FrameCadence {
        self.cadence
    }

    pub fn set_cadence(&mut self, cadence: FrameCadence) {
        self.cadence = cadence;
    }

    /// Recover a window's idle budget after its final submission completes.
    pub fn quiesce(&mut self) {
        if self.cadence == FrameCadence::Idle {
            *self = Self::default();
        }
    }

    pub fn observe(&mut self, sample: FrameObservation) {
        if sample.missed_deadline || sample.gpu.is_some_and(|gpu| gpu > HEAVY) {
            self.wide = true;
            self.light = 0;
        } else if sample.gpu.is_none_or(|gpu| gpu < LIGHT) {
            self.light = self.light.saturating_add(1);
            if self.light >= LIGHT_SAMPLES {
                self.wide = false;
            }
        } else {
            self.light = 0;
        }

        let overrun = sample.missed_deadline || sample.gpu.is_some_and(|gpu| gpu > sample.budget);
        if overrun {
            self.recovery = 0;
            self.overruns = self.overruns.saturating_add(1);
            if self.overruns >= OVERRUN_SAMPLES {
                self.backpressure = FrameBackpressure::Congested;
            }
        } else {
            self.overruns = 0;
            self.recovery = self.recovery.saturating_add(1);
            if self.recovery >= RECOVERY_SAMPLES {
                self.backpressure = FrameBackpressure::Normal;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_depth_and_ecn_recover_on_independent_windows() {
        let mut pacer = FramePacer::default();
        let mut other = FramePacer::default();
        let sample = |ms, missed_deadline| FrameObservation {
            gpu: Some(Duration::from_millis(ms)),
            budget: Duration::from_nanos(8_333_333),
            missed_deadline,
        };
        for _ in 0..20 {
            pacer.observe(sample(2, false));
        }
        assert_eq!(pacer.in_flight_limit(), 1);
        pacer.observe(sample(7, false));
        assert_eq!(pacer.in_flight_limit(), 2);
        assert_eq!(pacer.backpressure(), FrameBackpressure::Normal);
        for _ in 0..3 {
            pacer.observe(sample(2, true));
            other.observe(sample(2, false));
        }
        assert_eq!(pacer.backpressure(), FrameBackpressure::Congested);
        assert_eq!(other.in_flight_limit(), 1);
        assert_eq!(other.backpressure(), FrameBackpressure::Normal);
        for _ in 0..6 {
            pacer.observe(sample(2, false));
        }
        assert_eq!(pacer.backpressure(), FrameBackpressure::Normal);
        assert_eq!(pacer.in_flight_limit(), 2);
        pacer.observe(sample(2, false));
        pacer.observe(sample(2, false));
        assert_eq!(pacer.in_flight_limit(), 1);
    }

    #[test]
    fn virtual_clock_replays_cadence_step_down_and_immediate_wake() {
        use FrameCadence::*;
        let trace = [Interactive, Standard, Low, Idle, Interactive];
        let simulate = || {
            let mut pacer = FramePacer::default();
            let mut now = Duration::ZERO;
            trace.map(|cadence| {
                pacer.set_cadence(cadence);
                now += cadence.interval().unwrap_or_default();
                (now, pacer.cadence().hz())
            })
        };
        let result = simulate();
        assert_eq!(result, simulate());
        assert_eq!(result.map(|(_, hz)| hz), [120, 60, 24, 0, 120]);
        assert_eq!(result[2].0, result[3].0);
        assert_eq!(result[4].0 - result[3].0, Duration::from_nanos(8_333_333));
    }
}
