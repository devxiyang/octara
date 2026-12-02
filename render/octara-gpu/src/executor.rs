//! Backend-neutral GPU work, completion and error reporting.

use crate::generation::{DeviceGeneration, DeviceNotice};
use octara_model::capture::{FrameReceipt, PaintReceipt};
use octara_model::identity::{FencingClock, FrameStamp};
use octara_model::paint::FrameScene;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use octara_model::paint::SnapshotPool;
use octara_render::plan::{FrameProfile, GpuTimings};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

#[cfg(any(feature = "wgpu", not(any(target_os = "macos", target_os = "ios", target_os = "linux"))))]
use octara_render::gpu::{PendingPresentation as DefaultPresentation, RecordError};
#[cfg(all(not(feature = "wgpu"), any(target_os = "macos", target_os = "ios")))]
use octara_render_metal::MetalPresentation as DefaultPresentation;
#[cfg(all(not(feature = "wgpu"), target_os = "linux"))]
type DefaultPresentation = Option<octara_render_vulkan::Presentation>;

#[derive(Debug)]
pub enum GpuError {
    Busy,
    Expired,
    WrongGeneration {
        expected: u64,
        actual: u64,
    },
    Stopped {
        may_have_submitted: bool,
    },
    DeviceLost {
        generation: u64,
        may_have_submitted: bool,
    },
    Drawable(String),
    #[cfg(any(feature = "wgpu", not(any(target_os = "macos", target_os = "ios", target_os = "linux"))))]
    Frame(RecordError),
    Recording(String),
    Submission(String),
    Readback(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("the GPU job capacity is full"),
            Self::Expired => f.write_str("the frame's presentation opportunity expired"),
            Self::WrongGeneration { expected, actual } => write!(f, "GPU generation {expected} cannot draw a frame for {actual}"),
            Self::Stopped { may_have_submitted } => write!(f, "the GPU executor stopped{}", outcome(*may_have_submitted)),
            Self::DeviceLost { generation, may_have_submitted } => {
                write!(f, "GPU device generation {generation} was lost{}", outcome(*may_have_submitted))
            }
            Self::Drawable(error) => write!(f, "cannot acquire the draw texture: {error}"),
            #[cfg(any(feature = "wgpu", not(any(target_os = "macos", target_os = "ios", target_os = "linux"))))]
            Self::Frame(error) => error.fmt(f),
            Self::Recording(error) => write!(f, "GPU recording failed: {error}"),
            Self::Submission(error) => write!(f, "GPU submission failed: {error}"),
            Self::Readback(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for GpuError {}

fn outcome(may_have_submitted: bool) -> &'static str {
    if may_have_submitted { " with submission outcome unknown" } else { " before submission" }
}

pub struct DrawWork<T> {
    pub target: T,
    pub list: Arc<FrameScene>,
    pub scale: f32,
    pub stamp: FrameStamp,
    pub valid_until: Option<Instant>,
    pub fence: Option<FencingClock>,
    pub backpressure: octara_model::frame_pacing::FrameBackpressure,
    /// Request CPU-stage timings and renderer work counters even when no GPU report is supplied.
    pub measure_profile: bool,
    pub report: Option<Box<dyn FnOnce(GpuTimings) + Send>>,
}

pub(super) fn check_frame_fence(stamp: FrameStamp, fence: Option<&FencingClock>, valid_until: Option<Instant>) -> Result<(), GpuError> {
    if fence.is_some_and(|fence| fence.current() != stamp.epoch) || valid_until.is_some_and(|deadline| Instant::now() >= deadline) {
        Err(GpuError::Expired)
    } else {
        Ok(())
    }
}

pub struct DrawnFrame<T, P = DefaultPresentation> {
    pub target: T,
    pub stamp: FrameStamp,
    pub effects: Vec<PaintReceipt>,
    pub profile: Option<FrameProfile>,
    pub presentation: P,
    pub(super) progress: FrameProgress,
}

impl<T, P> DrawnFrame<T, P> {
    pub fn gpu_complete(&self) -> bool {
        self.progress.gpu_complete()
    }

    /// Keep GPU completion observable after passing the drawable to the host.
    pub fn progress(&self) -> FrameProgress {
        self.progress.clone()
    }

    /// Attach the presentation time observed by the host when it accepts this frame.
    pub fn receipt(&self, presented_at_ns: Option<u64>) -> FrameReceipt {
        self.progress.receipt(presented_at_ns)
    }
}

#[derive(Default)]
pub(super) struct ProgressState {
    completion: OnceLock<FrameCompletion>,
    presented_at_ns: AtomicU64,
}

#[derive(Clone)]
pub struct FrameProgress {
    stamp: FrameStamp,
    state: Arc<ProgressState>,
}

#[derive(Clone, Copy)]
pub struct FrameCompletion {
    pub at: Instant,
    pub gpu: Option<std::time::Duration>,
}

impl FrameProgress {
    #[cfg(any(feature = "wgpu", not(any(target_os = "macos", target_os = "ios"))))]
    pub(super) fn new(stamp: FrameStamp) -> Self {
        Self { stamp, state: Arc::new(ProgressState::default()) }
    }

    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    pub(super) fn recycled(stamp: FrameStamp, pool: &mut SnapshotPool<ProgressState>) -> Self {
        Self { stamp, state: pool.store(ProgressState::default()) }
    }

    pub(super) fn complete(&self, gpu: Option<std::time::Duration>) {
        let _ = self.state.completion.set(FrameCompletion { at: Instant::now(), gpu });
        let _ = self.state.presented_at_ns.compare_exchange(0, monotonic_now_ns(), Ordering::AcqRel, Ordering::Acquire);
    }

    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    pub(super) fn record_presented_at_ns(&self, presented_at_ns: u64) {
        if presented_at_ns > 0 {
            self.state.presented_at_ns.store(presented_at_ns, Ordering::Release);
        }
    }

    pub fn presented_at_ns(&self) -> Option<u64> {
        let value = self.state.presented_at_ns.load(Ordering::Acquire);
        (value > 0).then_some(value)
    }

    pub fn completion(&self) -> Option<FrameCompletion> {
        self.state.completion.get().copied()
    }

    pub fn gpu_complete(&self) -> bool {
        self.state.completion.get().is_some()
    }

    pub fn receipt(&self, presented_at_ns: Option<u64>) -> FrameReceipt {
        FrameReceipt {
            stamp: self.stamp,
            gpu_complete: self.gpu_complete(),
            presented_at_ns: presented_at_ns.or_else(|| self.presented_at_ns()),
        }
    }
}

fn monotonic_now_ns() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let seconds = objc2_quartz_core::CACurrentMediaTime();
        if seconds.is_finite() && seconds > 0.0 {
            return ((seconds * 1_000_000_000.0).round() as u64).max(1);
        }
    }
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let elapsed = ORIGIN.get_or_init(Instant::now).elapsed().as_nanos();
    u64::try_from(elapsed).unwrap_or(u64::MAX).max(1)
}

#[must_use = "keep the task alive to receive the GPU result"]
pub struct GpuTask<T> {
    receiver: Option<TaskReceiver<T>>,
    pub(super) cancelled: Arc<AtomicBool>,
    generation: Arc<DeviceGeneration>,
}

enum TaskReceiver<T> {
    Channel(mpsc::Receiver<Result<T, GpuError>>),
    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    Slot(Arc<ReplySlot<T>>),
}

impl<T> GpuTask<T> {
    pub fn try_take(&mut self) -> Option<Result<T, GpuError>> {
        let result = match self.receiver.as_ref()? {
            TaskReceiver::Channel(receiver) => match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(self.generation.unavailable(false).unwrap_or(GpuError::Stopped { may_have_submitted: false }))
                }
            },
            #[cfg(any(target_os = "macos", target_os = "ios", test))]
            TaskReceiver::Slot(slot) => slot.take()?,
        };
        self.receiver = None;
        Some(result)
    }

    /// Waits up to `timeout` for a pooled reply slot to become ready without consuming it.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        match self.receiver.as_ref() {
            #[cfg(any(target_os = "macos", target_os = "ios", test))]
            Some(TaskReceiver::Slot(slot)) => slot.wait_ready(timeout),
            _ => {
                let _ = timeout;
                false
            }
        }
    }
}

impl<T> Drop for GpuTask<T> {
    fn drop(&mut self) {
        if self.receiver.is_some() {
            self.cancelled.store(true, Ordering::Release);
            #[cfg(any(target_os = "macos", target_os = "ios", test))]
            if let Some(TaskReceiver::Slot(slot)) = &self.receiver {
                drop(slot.take());
            }
            self.generation.cancel(&self.cancelled);
        }
    }
}

pub(super) struct Reply<T> {
    sender: Option<ReplySender<T>>,
    cancelled: Arc<AtomicBool>,
    generation: Arc<DeviceGeneration>,
    pub(super) may_have_submitted: bool,
}

enum ReplySender<T> {
    Channel(mpsc::Sender<Result<T, GpuError>>),
    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    Slot(Arc<ReplySlot<T>>),
}

impl<T> Reply<T> {
    pub(super) fn new(generation: Arc<DeviceGeneration>) -> (Self, GpuTask<T>) {
        let (sender, receiver) = mpsc::channel();
        Self::pair(generation, ReplySender::Channel(sender), TaskReceiver::Channel(receiver), Arc::default())
    }

    fn pair(
        generation: Arc<DeviceGeneration>,
        sender: ReplySender<T>,
        receiver: TaskReceiver<T>,
        cancelled: Arc<AtomicBool>,
    ) -> (Self, GpuTask<T>) {
        let reply = Self { sender: Some(sender), cancelled: cancelled.clone(), generation: generation.clone(), may_have_submitted: false };
        (reply, GpuTask { receiver: Some(receiver), cancelled, generation })
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn check_live(&self) -> Result<(), GpuError> {
        match self.generation.unavailable(self.may_have_submitted) {
            Some(error) => Err(error),
            None if self.cancelled() => Err(self.stopped()),
            None => Ok(()),
        }
    }

    pub(super) fn stopped(&self) -> GpuError {
        self.generation.unavailable(self.may_have_submitted).unwrap_or(GpuError::Stopped { may_have_submitted: self.may_have_submitted })
    }

    pub(super) fn finish(mut self, result: Result<T, GpuError>) {
        self.send(result);
    }

    fn send(&mut self, result: Result<T, GpuError>) {
        let sender = self.sender.take().expect("every GPU job has one reply");
        if self.cancelled() {
            return;
        }
        let sent = match sender {
            ReplySender::Channel(sender) => sender.send(result).is_ok(),
            #[cfg(any(target_os = "macos", target_os = "ios", test))]
            ReplySender::Slot(slot) => slot.send(result),
        };
        if sent {
            self.generation.notify(DeviceNotice::WorkReady);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
struct ReplySlot<T> {
    result: Mutex<Option<Result<T, GpuError>>>,
    ready: Condvar,
    cancelled: Arc<AtomicBool>,
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
impl<T> ReplySlot<T> {
    fn send(&self, result: Result<T, GpuError>) -> bool {
        let mut pending = self.result.lock().expect("GPU draw reply slot");
        // Drop may start after Reply checked its token but before this lock.
        if self.cancelled.load(Ordering::Acquire) {
            return false;
        }
        debug_assert!(pending.is_none());
        *pending = Some(result);
        self.ready.notify_all();
        true
    }

    fn take(&self) -> Option<Result<T, GpuError>> {
        self.result.lock().expect("GPU draw reply slot").take()
    }

    fn wait_ready(&self, timeout: Duration) -> bool {
        let pending = self.result.lock().expect("GPU draw reply slot");
        let (pending, _) = self
            .ready
            .wait_timeout_while(pending, timeout, |slot| slot.is_none() && !self.cancelled.load(Ordering::Acquire))
            .expect("GPU draw reply slot");
        pending.is_some()
    }
}

/// Storage retained by a device for the common case of a few outstanding draws.
#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(super) struct ReplyPool<T>(Mutex<Vec<Arc<ReplySlot<T>>>>);

#[cfg(any(target_os = "macos", target_os = "ios", test))]
impl<T> Default for ReplyPool<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
impl<T> ReplyPool<T> {
    pub(super) fn start(&self, generation: Arc<DeviceGeneration>) -> (Reply<T>, GpuTask<T>) {
        let slot = {
            let mut slots = self.0.lock().expect("GPU draw replies");
            let available = slots.iter_mut().rev().find_map(|slot| {
                let unique = Arc::get_mut(slot)?;
                // The queue can keep the cancellation token after releasing the
                // reply. Rearm it only after the queue releases its token.
                let cancelled = Arc::get_mut(&mut unique.cancelled)?;
                *cancelled.get_mut() = false;
                debug_assert!(unique.result.get_mut().expect("GPU draw reply slot").is_none());
                Some(slot.clone())
            });
            available.or_else(|| {
                // Use the standard reply channel when the cached slots are full.
                const MAX_CACHED: usize = 128;
                (slots.len() < MAX_CACHED).then(|| {
                    let slot = Arc::new(ReplySlot { result: Mutex::default(), ready: Condvar::new(), cancelled: Arc::default() });
                    slots.push(slot.clone());
                    slot
                })
            })
        };
        match slot {
            Some(slot) => {
                let cancelled = slot.cancelled.clone();
                Reply::pair(generation, ReplySender::Slot(slot.clone()), TaskReceiver::Slot(slot), cancelled)
            }
            None => Reply::new(generation),
        }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        if self.sender.is_some() {
            self.send(Err(self.stopped()));
        }
    }
}
