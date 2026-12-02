//! GPU completion and scanout receipts, independent of drawable ownership.

use octara_model::capture::FrameReceipt;
use octara_model::identity::FrameStamp;
use std::fmt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const CANCELLED_SCANOUT: u64 = u64::MAX;

#[derive(Debug)]
pub enum GpuError {
    Busy,
    Unavailable,
    Encode(String),
    Readback(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("the window already has a GPU frame pending"),
            Self::Unavailable => f.write_str("the rendering device is unavailable"),
            Self::Encode(error) => write!(f, "GPU encoding failed: {error}"),
            Self::Readback(error) => write!(f, "GPU readback failed: {error}"),
        }
    }
}

impl std::error::Error for GpuError {}

#[derive(Clone, Copy)]
pub struct FrameParameters {
    pub stamp: FrameStamp,
    pub scale: f32,
    pub pointer_px: [f32; 2],
}

#[derive(Clone, Copy)]
pub struct FrameProfile {
    pub frame_index: u64,
    pub encode: Duration,
    pub scene_updated: bool,
    pub draw_calls: u32,
}

pub struct DrawnFrame<T> {
    pub target: T,
    pub stamp: FrameStamp,
    pub profile: FrameProfile,
    pub progress: FrameProgress,
}

#[derive(Default)]
struct Progress {
    completion: OnceLock<FrameCompletion>,
    presented_at_ns: AtomicU64,
}

#[derive(Clone)]
pub struct FrameProgress {
    stamp: FrameStamp,
    state: Arc<Progress>,
}

#[derive(Clone, Copy)]
pub struct FrameCompletion {
    pub at: Instant,
    pub gpu: Option<Duration>,
}

impl FrameProgress {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn new(stamp: FrameStamp) -> Self {
        Self { stamp, state: Arc::default() }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn complete(&self, gpu: Option<Duration>) {
        let _ = self.state.completion.set(FrameCompletion { at: Instant::now(), gpu });
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn record_presented_time(&self, seconds: f64) {
        let timestamp = if seconds.is_finite() && seconds > 0.0 {
            ((seconds * 1_000_000_000.0).round() as u64).clamp(1, CANCELLED_SCANOUT - 1)
        } else {
            CANCELLED_SCANOUT
        };
        self.state.presented_at_ns.store(timestamp, Ordering::Release);
    }

    pub fn presented_at_ns(&self) -> Option<u64> {
        let value = self.state.presented_at_ns.load(Ordering::Acquire);
        (value != 0 && value != CANCELLED_SCANOUT).then_some(value)
    }

    pub fn scanout_cancelled(&self) -> bool {
        self.state.presented_at_ns.load(Ordering::Acquire) == CANCELLED_SCANOUT
    }

    pub fn completion(&self) -> Option<FrameCompletion> {
        self.state.completion.get().copied()
    }

    pub fn gpu_complete(&self) -> bool {
        self.completion().is_some()
    }

    pub fn receipt(&self, presented_at_ns: Option<u64>) -> FrameReceipt {
        FrameReceipt {
            stamp: self.stamp,
            gpu_complete: self.gpu_complete(),
            presented_at_ns: presented_at_ns.or_else(|| self.presented_at_ns()),
        }
    }
}
