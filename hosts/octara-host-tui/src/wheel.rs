use std::time::Duration;

const WINDOW: Duration = Duration::from_millis(16);

/// Terminal reports can arrive in bursts from a single trackpad gesture.
/// Refill a bounded budget as time passes while retaining ordinary wheel steps.
#[derive(Default)]
pub(crate) struct WheelBurst {
    last: Option<Duration>,
    budget: f32,
    direction: (i8, i8),
}

impl WheelBurst {
    pub(crate) fn sample(&mut self, now: Duration, x: i8, y: i8, speed: f32) -> (f32, f32) {
        let speed = if speed.is_finite() { speed.clamp(0.0, 12.0) } else { 3.0 };
        let direction = (x.signum(), y.signum());
        let elapsed = self.last.map_or(WINDOW, |last| now.saturating_sub(last));
        let capacity = speed * 2.0;
        if direction != self.direction || elapsed >= WINDOW {
            self.budget = capacity;
        } else {
            let fraction = elapsed.as_secs_f32() / WINDOW.as_secs_f32();
            self.budget = (self.budget + fraction * capacity).min(capacity);
        }
        self.last = Some(now);
        self.direction = direction;
        let magnitude = f32::from(x.unsigned_abs()) + f32::from(y.unsigned_abs());
        if magnitude == 0.0 {
            return (0.0, 0.0);
        }
        let step = speed.min(self.budget / magnitude);
        self.budget -= step * magnitude;
        (f32::from(x) * step, f32::from(y) * step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_frequency_burst_stays_bounded_and_direction_changes_are_responsive() {
        let mut burst = WheelBurst::default();
        let sampled = (0..30).map(|i| burst.sample(Duration::from_micros(i * 100), 0, 1, 3.0).1).sum::<f32>();
        assert!((6.0..8.0).contains(&sampled), "{sampled}");
        assert_eq!(burst.sample(Duration::from_millis(3), 0, -1, 3.0), (0.0, -3.0));
        assert_eq!(burst.sample(Duration::from_millis(40), 1, 0, 2.5), (2.5, 0.0));
    }
}
