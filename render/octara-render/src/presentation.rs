//! GPU completion and scanout receipts, independent of drawable ownership.

use crate::abi::WorldSpatial;
use octara_core::model::capture::FrameReceipt;
use octara_core::model::identity::FrameStamp;
use std::fmt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU8, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

/// A scoped borrow of completed GPU geometry on the owning thread.
pub type SpatialReader = Box<dyn Fn(&mut dyn FnMut(u64, &[WorldSpatial]))>;

const SCANOUT_PRESENTED: u8 = 1;
const SCANOUT_CANCELLED: u8 = 2;

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn monotonic_now_ns() -> u64 {
    // Matches `CACurrentMediaTime()` / `MTLDrawable::presentedTime()` (`CLOCK_UPTIME_RAW`).
    const CLOCK_UPTIME_RAW: i32 = 8;
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock_id: i32) -> u64;
    }
    // SAFETY: `clock_gettime_nsec_np` is a thread-safe Darwin libc monotonic clock query.
    unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }.max(1)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn monotonic_now_ns() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    Instant::now().saturating_duration_since(origin).as_nanos().clamp(1, u64::MAX as u128) as u64
}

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
    /// Graphics passes actually recorded, including atlas and effect work.
    pub render_passes: u32,
    /// Frame stream bytes copied into submission storage.
    pub upload_bytes: u64,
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
    scanout_state: AtomicU8,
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
        // Keep room for the 4-frame presentation history ring plus in-flight pacing and encoding.
        Self((0..6).map(|_| Arc::default()).collect())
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
        self.complete_with_fallback(gpu, None);
    }

    /// Record GPU completion and populate a monotonic fallback presentation timestamp
    /// if hardware scanout has not already reported one.
    pub fn complete_with_fallback(&self, gpu: Option<Duration>, fallback_ns: Option<u64>) {
        let _ = self.state.completion.set(FrameCompletion { at: Instant::now(), gpu });
        let fallback = fallback_ns.filter(|&value| value > 0).unwrap_or_else(monotonic_now_ns).max(1);
        let _ = self.state.presented_at_ns.compare_exchange(0, fallback, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Record the platform's observed scanout time in its monotonic clock.
    pub fn record_scanout(&self, timestamp_ns: Option<u64>) {
        match timestamp_ns.filter(|&value| value > 0) {
            Some(timestamp) => {
                self.state.presented_at_ns.store(timestamp, Ordering::Release);
                self.state.scanout_state.store(SCANOUT_PRESENTED, Ordering::Release);
            }
            None => {
                self.state.scanout_state.store(SCANOUT_CANCELLED, Ordering::Release);
            }
        }
    }

    pub fn stamp(&self) -> FrameStamp {
        self.state.stamp.expect("frame progress was acquired from its pool")
    }

    pub fn presented_at_ns(&self) -> Option<u64> {
        let value = self.state.presented_at_ns.load(Ordering::Acquire);
        (value != 0).then_some(value)
    }

    pub fn scanout_settled(&self) -> bool {
        self.state.scanout_state.load(Ordering::Acquire) == SCANOUT_PRESENTED
    }

    pub fn scanout_cancelled(&self) -> bool {
        self.state.scanout_state.load(Ordering::Acquire) == SCANOUT_CANCELLED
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
    /// The presenter accepted the drawable and requested a swapchain refresh.
    PresentedSuboptimal,
    /// The presenter rejected the drawable because the surface configuration expired.
    Reconfigure,
}

impl DrawablePresent {
    pub const fn is_presented(self) -> bool {
        matches!(self, Self::Presented | Self::PresentedSuboptimal)
    }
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
    use octara_core::model::{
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
            assert!(progress.presented_at_ns().is_some());
            assert!(!progress.scanout_settled());
            progress.record_scanout(Some(frame));
            assert!(progress.scanout_settled());
            previous = Some(progress);
        }
        assert_eq!(pool.0.len(), 6);
    }

    #[test]
    fn completion_fallback_preserves_cancelled_scanout_and_yields_to_hardware_scanout() {
        let mut pool = ProgressPool::default();
        let stamp = FrameStamp {
            tree: TreeId::new([3, 4], 5),
            frame: 1,
            surface_generation: 1,
            device_generation: 1,
            native_rev: 1,
            epoch: FencingEpoch(1),
            sample: PaintSample { revision: 1, sampled_at: Duration::ZERO },
        };

        // 1. Hardware scanout arriving after completion upgrades the fallback timestamp.
        let p1 = pool.acquire(stamp);
        p1.complete_with_fallback(Some(Duration::from_millis(2)), Some(100));
        assert_eq!(p1.presented_at_ns(), Some(100));
        assert!(!p1.scanout_settled());
        assert!(!p1.scanout_cancelled());
        p1.record_scanout(Some(250));
        assert_eq!(p1.presented_at_ns(), Some(250));
        assert!(p1.scanout_settled());
        assert!(!p1.scanout_cancelled());

        // 2. Hardware scanout arriving before completion is never overwritten by fallback.
        let p2 = pool.acquire(stamp);
        p2.record_scanout(Some(500));
        p2.complete_with_fallback(Some(Duration::from_millis(1)), Some(400));
        assert_eq!(p2.presented_at_ns(), Some(500));
        assert!(p2.scanout_settled());

        // 3. Cancelled scanout retains completion fallback timestamp while flagging cancellation.
        let p3 = pool.acquire(stamp);
        p3.complete_with_fallback(Some(Duration::from_millis(1)), Some(700));
        p3.record_scanout(None);
        assert_eq!(p3.presented_at_ns(), Some(700));
        assert!(p3.scanout_cancelled());
        assert!(!p3.scanout_settled());
    }
}
