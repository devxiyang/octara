//! GPU completion and scanout receipts, independent of drawable ownership.

use crate::abi::WorldSpatial;
use octara_model::capture::FrameReceipt;
use octara_model::identity::FrameStamp;
use std::fmt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

/// A scoped borrow of completed GPU geometry on the owning thread.
pub type SpatialReader = Box<dyn Fn(&mut dyn FnMut(u64, &[WorldSpatial]))>;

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
    pub scene_revision: u64,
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
    stamp: Option<FrameStamp>,
    completion: OnceLock<FrameCompletion>,
    presented_at_ns: AtomicU64,
}

#[derive(Clone)]
pub struct FrameProgress {
    state: Arc<Progress>,
}

#[derive(Clone, Copy)]
pub struct FrameCompletion {
    pub at: Instant,
    pub gpu: Option<Duration>,
}

pub struct ProgressPool(Vec<Arc<Progress>>);

impl Default for ProgressPool {
    fn default() -> Self {
        // A previous receipt can be observed while its successor is being encoded.
        Self((0..3).map(|_| Arc::default()).collect())
    }
}

impl ProgressPool {
    pub fn acquire(&mut self, stamp: FrameStamp) -> FrameProgress {
        let progress = Progress { stamp: Some(stamp), ..Progress::default() };
        for state in &mut self.0 {
            if let Some(previous) = Arc::get_mut(state) {
                *previous = progress;
                return FrameProgress { state: state.clone() };
            }
        }
        let state = Arc::new(progress);
        self.0.push(state.clone());
        FrameProgress { state }
    }
}

impl FrameProgress {
    pub fn complete(&self, gpu: Option<Duration>) {
        let _ = self.state.completion.set(FrameCompletion { at: Instant::now(), gpu });
    }

    /// Record the platform's observed scanout time in its monotonic clock.
    pub fn record_scanout(&self, timestamp_ns: Option<u64>) {
        let timestamp = timestamp_ns.map_or(CANCELLED_SCANOUT, |value| value.clamp(1, CANCELLED_SCANOUT - 1));
        self.state.presented_at_ns.store(timestamp, Ordering::Release);
    }

    pub fn stamp(&self) -> FrameStamp {
        self.state.stamp.expect("frame progress was acquired from its pool")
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
            stamp: self.stamp(),
            gpu_complete: self.gpu_complete(),
            presented_at_ns: presented_at_ns.or_else(|| self.presented_at_ns()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawablePresent {
    /// The native presenter accepted the drawable.
    Presented,
    /// The presenter rejected the drawable because the surface configuration expired.
    Reconfigure,
}

pub enum DrawableAcquisition<T> {
    Ready(T),
    WaitingForClock,
    Retry,
    RetryAfter(Duration),
    Reconfigure,
    Lost,
    Suspended,
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::{
        capture::PaintSample,
        identity::{FencingEpoch, TreeId},
    };

    #[test]
    fn warm_frame_progress_slots_recycle_without_overwriting_live_receipts() {
        let mut pool = ProgressPool::default();
        let mut previous: Option<FrameProgress> = None;
        for frame in 1..=100 {
            let stamp = FrameStamp {
                tree: TreeId::new([1, 2], 3),
                frame,
                surface_generation: 1,
                device_generation: 1,
                native_rev: frame,
                epoch: FencingEpoch(frame),
                sample: PaintSample { revision: frame, sampled_at: Duration::ZERO },
            };
            let progress = pool.acquire(stamp);
            assert!(progress.completion().is_none());
            assert!(progress.presented_at_ns().is_none());
            assert!(!progress.scanout_cancelled());
            if let Some(previous) = &previous {
                assert_eq!(previous.presented_at_ns(), Some(frame - 1));
                assert!(previous.gpu_complete());
            }
            progress.complete(None);
            progress.record_scanout(Some(frame));
            previous = Some(progress);
        }
        assert_eq!(pool.0.len(), 3);
    }
}
