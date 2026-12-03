use std::time::Duration;

/// First and last source samples in the application's monotonic clock domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputTimestamps {
    pub first: Duration,
    pub last: Duration,
}

impl InputTimestamps {
    pub fn new(first: Duration, last: Duration) -> Self {
        Self { first: first.min(last), last }
    }
}

/// An input and its source timing before display-paced delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedPacket<T> {
    pub event: T,
    pub timestamps: Option<InputTimestamps>,
}

impl<T> TimedPacket<T> {
    pub fn at(event: T, at: Option<Duration>) -> Self {
        Self { event, timestamps: at.map(|at| InputTimestamps::new(at, at)) }
    }

    pub fn map<U>(self, map: impl FnOnce(T) -> U) -> TimedPacket<U> {
        TimedPacket { event: map(self.event), timestamps: self.timestamps }
    }
}
