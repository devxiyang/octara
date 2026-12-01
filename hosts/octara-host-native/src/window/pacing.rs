//! Window-local admission against the actual GPU completion of accepted frames.

use octara_gpu::FrameProgress;
use octara_model::frame_pacing::{FrameBackpressure, FrameCadence, FrameObservation, FramePacer};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Pacing {
    pacer: FramePacer,
    submitted: [Option<Submitted>; 2],
    fixed_depth: bool,
}

struct Submitted {
    frame: FrameProgress,
    budget: Duration,
    deadline: Option<Instant>,
    notified_miss: bool,
}

impl Pacing {
    pub(super) fn set_adaptive(&mut self, adaptive: bool) {
        self.fixed_depth = !adaptive;
    }

    pub(super) fn reset(&mut self) {
        *self = Self { fixed_depth: self.fixed_depth, ..Self::default() };
    }

    pub(super) fn poll(&mut self, now: Instant) {
        for entry in &mut self.submitted {
            let Some(submission) = entry else { continue };
            if let Some(completed) = submission.frame.completion() {
                // A miss already reported at admission should count once.
                if !self.fixed_depth && !submission.notified_miss {
                    self.pacer.observe(FrameObservation {
                        gpu: completed.gpu,
                        budget: submission.budget,
                        missed_deadline: submission.deadline.is_some_and(|deadline| completed.at > deadline),
                    });
                }
                *entry = None;
            } else if !self.fixed_depth && !submission.notified_miss && submission.deadline.is_some_and(|deadline| now > deadline) {
                submission.notified_miss = true;
                self.pacer.observe(FrameObservation { gpu: None, budget: submission.budget, missed_deadline: true });
            }
        }
        self.submitted.sort_by_key(Option::is_none);
        if self.submitted[0].is_none() {
            self.pacer.quiesce();
        }
    }

    pub(super) fn limit(&self) -> usize {
        if self.fixed_depth { 1 } else { self.pacer.in_flight_limit() }
    }

    pub(super) fn can_submit(&self) -> bool {
        self.submitted.iter().flatten().count() < self.limit()
    }

    pub(super) fn is_idle(&self) -> bool {
        self.submitted.iter().all(Option::is_none)
    }

    pub(super) fn submit(&mut self, frame: FrameProgress, budget: Duration, deadline: Option<Instant>) {
        let entry = self.submitted.iter_mut().find(|entry| entry.is_none()).expect("admitted GPU submission slot");
        *entry = Some(Submitted { frame, budget, deadline, notified_miss: false });
    }

    pub(super) fn backpressure(&self) -> FrameBackpressure {
        if self.fixed_depth { FrameBackpressure::Normal } else { self.pacer.backpressure() }
    }

    pub(super) fn set_cadence(&mut self, cadence: FrameCadence) {
        self.pacer.set_cadence(cadence);
    }
}
