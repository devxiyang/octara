//! Window-local admission against the actual GPU completion of accepted frames.

use octara_core::model::frame_pacing::{FrameBackpressure, FrameCadence, FrameObservation, FramePacer};
use octara_render::presentation::FrameProgress;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Pacing {
    pacer: FramePacer,
    submitted: Option<Submitted>,
}

struct Submitted {
    frame: FrameProgress,
    budget: Duration,
    deadline: Option<Instant>,
    notified_miss: bool,
}

impl Pacing {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn poll(&mut self, now: Instant) {
        let Some(submission) = &mut self.submitted else {
            self.pacer.quiesce();
            return;
        };
        if let Some(completed) = submission.frame.completion() {
            if !submission.notified_miss {
                self.pacer.observe(FrameObservation {
                    gpu: completed.gpu,
                    budget: submission.budget,
                    missed_deadline: submission.deadline.is_some_and(|deadline| completed.at > deadline),
                });
            }
            self.submitted = None;
            self.pacer.quiesce();
        } else if !submission.notified_miss && submission.deadline.is_some_and(|deadline| now > deadline) {
            submission.notified_miss = true;
            self.pacer.observe(FrameObservation { gpu: None, budget: submission.budget, missed_deadline: true });
        }
    }

    pub(super) fn can_submit(&self) -> bool {
        self.submitted.is_none()
    }

    #[cfg(target_os = "ios")]
    pub(super) fn retire_completed_resize_submission(&mut self) {
        self.submitted = None;
    }

    pub(super) fn submit(&mut self, frame: FrameProgress, budget: Duration, deadline: Option<Instant>) {
        debug_assert!(self.submitted.is_none());
        self.submitted = Some(Submitted { frame, budget, deadline, notified_miss: false });
    }

    pub(super) fn backpressure(&self) -> FrameBackpressure {
        self.pacer.backpressure()
    }

    pub(super) fn set_cadence(&mut self, cadence: FrameCadence) {
        self.pacer.set_cadence(cadence);
    }
}

impl super::HostWindow {
    pub(crate) fn settled_for_physical_event(&self) -> bool {
        self.file_drop.is_none()
            && !self.configure_needed()
            && !self.resize_pending()
            && self.resize_draw.is_none()
            && self.redraw_at.is_none()
    }
}
