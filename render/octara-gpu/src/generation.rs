//! Lifetime and completion of a native command queue.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Debug)]
pub enum DeviceNotice {
    FrameCompleted,
    Lost,
    Failed(String),
}

/// Wake the host for an event from the identified generation.
pub type DeviceNotifier = Arc<dyn Fn(u64, DeviceNotice) + Send + Sync>;

pub struct DeviceGeneration {
    number: u64,
    lost: AtomicBool,
    pending: AtomicUsize,
    notifier: Option<DeviceNotifier>,
}

impl DeviceGeneration {
    pub fn new(number: u64, notifier: Option<DeviceNotifier>) -> Self {
        Self { number, lost: AtomicBool::new(false), pending: AtomicUsize::new(0), notifier }
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub fn pending_submissions(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn begin_submission(self: &Arc<Self>) -> Submission {
        self.pending.fetch_add(1, Ordering::Relaxed);
        Submission(self.clone())
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn mark_lost(&self) {
        if !self.lost.swap(true, Ordering::AcqRel) {
            self.notify(DeviceNotice::Lost);
        }
    }

    pub fn notify(&self, notice: DeviceNotice) {
        if let Some(notify) = &self.notifier {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| notify(self.number, notice)));
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) struct Submission(Arc<DeviceGeneration>);

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl Drop for Submission {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::AcqRel);
        self.0.notify(DeviceNotice::FrameCompleted);
    }
}
