//! Queue admission and wakeups for the device worker.

use super::*;
use crate::generation::DeviceEvents;
use crate::schedule::{PressureQueue, Schedule};
use std::sync::{Condvar, Mutex};

pub(super) type Job = Box<dyn FnOnce(&mut Worker<'_>) + Send>;

pub(super) struct QueuedJob {
    pub(super) token: Option<Arc<AtomicBool>>,
    pub(super) run: Job,
}

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) state: Mutex<InboxState>,
    pub(super) wake: Condvar,
}

#[derive(Default)]
pub(super) struct InboxState {
    pub(super) jobs: Schedule<QueuedJob>,
    pub(super) presentations: VecDeque<PendingPresentation>,
    pub(super) pressure: PressureQueue,
    pub(super) gpu_event: bool,
    pub(super) resume: bool,
    pub(super) closed: bool,
}

pub(super) enum Wake {
    Event,
    DriverPoll,
    Job(Job),
    Presentation(PendingPresentation),
    Pressure(MemoryPressure),
    Resume,
    Close,
}

impl DeviceEvents for Inbox {
    fn gpu_event(&self) {
        self.signal_gpu_event();
    }

    fn cancel(&self, token: &Arc<AtomicBool>) {
        self.cancel(token);
    }
}

impl Inbox {
    pub(super) fn enqueue(&self, lane: Lane, token: Option<Arc<AtomicBool>>, run: Job) -> Result<(), GpuError> {
        let mut state = self.state.lock().expect("GPU executor inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.jobs.push(lane, Instant::now(), QueuedJob { token, run });
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn accept(&self, presentation: PendingPresentation) -> Result<(), GpuError> {
        let mut state = self.state.lock().expect("GPU executor inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.presentations.push_back(presentation);
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn signal_gpu_event(&self) {
        self.state.lock().expect("GPU executor inbox").gpu_event = true;
        self.wake.notify_one();
    }

    fn cancel(&self, token: &Arc<AtomicBool>) {
        let mut state = self.state.lock().expect("GPU executor inbox");
        let pending = state.jobs.remove(|job| job.token.as_ref().is_some_and(|job| Arc::ptr_eq(job, token)));
        state.gpu_event = true;
        drop(state);
        self.wake.notify_one();
        drop(pending);
    }

    pub(super) fn resume(&self) {
        self.state.lock().expect("GPU executor inbox").resume = true;
        self.wake.notify_one();
    }

    pub(super) fn close(&self) {
        let abandoned = {
            let mut state = self.state.lock().expect("GPU executor inbox");
            let abandoned = std::mem::take(&mut *state);
            state.closed = true;
            abandoned
        };
        self.wake.notify_one();
        // Job and presentation drops may themselves signal the inbox.
        drop(abandoned);
    }

    pub(super) fn next(&self, worker: &Worker<'_>, poll_at: Option<Instant>) -> Wake {
        let mut state = self.state.lock().expect("GPU executor inbox");
        loop {
            if state.closed || worker.generation.is_lost() {
                return Wake::Close;
            }
            if std::mem::take(&mut state.resume) {
                return Wake::Resume;
            }
            if std::mem::take(&mut state.gpu_event) {
                return Wake::Event;
            }
            let now = Instant::now();
            if poll_at.is_some_and(|at| at <= now) {
                return Wake::DriverPoll;
            }
            if !worker.configuring && worker.drain.is_none() {
                if let Some(pressure) = state.pressure.take() {
                    return Wake::Pressure(pressure);
                }
                if let Some(presentation) = state.presentations.pop_front() {
                    return Wake::Presentation(presentation);
                }
                let capacity = worker.generation.capacity();
                if let Some(job) = state.jobs.take(now, capacity.pending_submissions, worker.resource.is_some()) {
                    return Wake::Job(job.run);
                }
            }
            state = match poll_at {
                Some(at) => self.wake.wait_timeout(state, at.saturating_duration_since(now)).expect("GPU executor inbox").0,
                None => self.wake.wait(state).expect("GPU executor inbox"),
            };
        }
    }
}
