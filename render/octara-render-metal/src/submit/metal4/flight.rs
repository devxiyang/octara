//! One commit's event ordering, completion feedback, and reusable ownership.

use super::{Command, Event, Metal4Queue, Slot, retained};
use crate::{
    MetalError,
    submit::{SubmitFailure, SubmitResult, SubmitStatus, SubmitTiming},
};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{
    ptr::NonNull,
    sync::{Arc, Condvar, Mutex},
};

pub(super) struct TimelineValue {
    event: Retained<Event>,
    value: u64,
}

impl TimelineValue {
    pub(super) fn new(event: &Event, value: u64) -> Self {
        Self { event: retained(event), value }
    }

    fn ready(&self) -> bool {
        self.event.signaledValue() >= self.value
    }

    fn release(&self) {
        if !self.ready() {
            self.event.setSignaledValue(self.value);
        }
    }
}

enum Phase {
    Idle,
    Recording,
    Recorded,
    Submitted,
    Finished(SubmitResult),
}

struct State {
    epoch: u64,
    phase: Phase,
    waits: Vec<TimelineValue>,
    signals: Vec<TimelineValue>,
}

impl State {
    fn available(&self, event: &Event) -> bool {
        match &self.phase {
            Phase::Idle | Phase::Finished(Err(_)) => true,
            Phase::Finished(Ok(_)) => event.signaledValue() >= self.epoch,
            _ => false,
        }
    }
}

pub(super) struct Flight {
    state: Mutex<State>,
    wake: Condvar,
}

impl Default for Flight {
    fn default() -> Self {
        Self { state: Mutex::new(State { epoch: 0, phase: Phase::Idle, waits: Vec::new(), signals: Vec::new() }), wake: Condvar::new() }
    }
}

impl Flight {
    pub(super) fn begin(&self, event: &Event, epoch: u64) -> Result<(), MetalError> {
        let mut state = self.state.lock().expect("Metal 4 flight state");
        if !state.available(event) {
            return Err("The Metal 4 slot is still recording or submitted".into());
        }
        state.epoch = epoch;
        state.phase = Phase::Recording;
        state.waits.clear();
        state.signals.clear();
        Ok(())
    }

    pub(super) fn is_available(&self, event: &Event) -> bool {
        self.state.lock().expect("Metal 4 flight state").available(event)
    }

    pub(super) fn recorded(&self) {
        let mut state = self.state.lock().expect("Metal 4 flight state");
        assert!(matches!(state.phase, Phase::Recording));
        state.phase = Phase::Recorded;
    }

    pub(super) fn abort_recording(&self) {
        let mut state = self.state.lock().expect("Metal 4 flight state");
        if matches!(state.phase, Phase::Recording) {
            abort(&mut state);
        }
    }

    pub(super) fn wait_event(&self, event: &Event, value: u64) {
        self.state.lock().expect("Metal 4 flight state").waits.push(TimelineValue::new(event, value));
    }

    pub(super) fn signal_event(&self, event: &Event, value: u64) {
        self.state.lock().expect("Metal 4 flight state").signals.push(TimelineValue::new(event, value));
    }

    fn finish(&self, event: &Event, epoch: u64, result: SubmitResult) {
        let mut state = self.state.lock().expect("Metal 4 flight state");
        assert_eq!(state.epoch, epoch);
        if result.is_err() {
            state.signals.iter().for_each(TimelineValue::release);
            if event.signaledValue() < epoch {
                event.setSignaledValue(epoch);
            }
        }
        state.phase = Phase::Finished(result);
        self.wake.notify_all();
    }
}

fn abort(state: &mut State) {
    state.signals.iter().for_each(TimelineValue::release);
    state.waits.clear();
    state.signals.clear();
    state.phase = Phase::Idle;
}

pub(crate) struct Metal4Prepared {
    slot: Arc<Slot>,
    queue: Metal4Queue,
    epoch: u64,
}

impl Metal4Prepared {
    pub(super) fn new(slot: Arc<Slot>, queue: Metal4Queue, epoch: u64) -> Self {
        Self { slot, queue, epoch }
    }

    pub(crate) fn submit(
        &self,
        drawable: Option<&ProtocolObject<dyn MTLDrawable>>,
        _transactional: bool,
        completion: Option<impl FnOnce(SubmitResult) + Send + 'static>,
    ) -> Result<(), MetalError> {
        let mut state = self.slot.flight.state.lock().expect("Metal 4 flight state");
        if !matches!(state.phase, Phase::Recorded) {
            return Err("The Metal 4 command was already submitted".into());
        }
        let mut command = NonNull::<Command>::from_ref(&self.slot.command);
        let options = MTL4CommitOptions::new();
        let epoch = self.epoch;
        let owner = Mutex::new(Some((self.slot.clone(), completion)));
        let feedback = RcBlock::new(move |value: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
            let Some((slot, callback)) = owner.lock().expect("Metal 4 completion").take() else { return };
            // Metal owns this feedback object until the callback returns.
            let result = feedback_result(unsafe { value.as_ref() });
            let callback_result = callback.as_ref().map(|_| copy_result(&result));
            slot.flight.finish(&slot.event, epoch, result);
            drop(slot);
            if let (Some(callback), Some(result)) = (callback, callback_result) {
                callback(result);
            }
        });
        // Metal copies and holds the handler through completion.
        unsafe { options.addFeedbackHandler(RcBlock::as_ptr(&feedback)) };

        let queue = &self.queue.0;
        let submission = queue.submission.lock().expect("Metal 4 queue submission");
        if let Some(drawable) = drawable {
            queue.native.waitForDrawable(drawable);
        }
        for wait in &state.waits {
            queue.native.waitForEvent_value(ProtocolObject::from_ref(&*wait.event), wait.value);
        }
        state.phase = Phase::Submitted;
        // The pointer addresses one live, ended command that belongs to this queue's device.
        unsafe { queue.native.commit_count_options(NonNull::from(&mut command), 1, &options) };
        for signal in &state.signals {
            queue.native.signalEvent_value(ProtocolObject::from_ref(&*signal.event), signal.value);
        }
        queue.native.signalEvent_value(ProtocolObject::from_ref(&*self.slot.event), self.epoch);
        if let Some(drawable) = drawable {
            queue.native.signalDrawable(drawable);
        }
        drop(submission);
        drop(state);
        if let Some(drawable) = drawable {
            drawable.present();
        }
        Ok(())
    }

    pub(crate) fn order_consumers(&self) {
        let queue = &self.queue.0;
        let _submission = queue.submission.lock().expect("Metal 4 queue submission");
        queue.native.waitForEvent_value(ProtocolObject::from_ref(&*self.slot.event), self.epoch);
    }

    pub(crate) fn transfer_retired(&self) -> bool {
        self.slot.event.signaledValue() >= self.epoch
    }

    pub(crate) fn release_transfer_resources(&self) {
        assert!(self.transfer_retired());
        self.slot.temporary.clear();
    }

    pub(crate) fn status(&self) -> SubmitStatus {
        let state = self.slot.flight.state.lock().expect("Metal 4 flight state");
        match &state.phase {
            Phase::Recording | Phase::Recorded => SubmitStatus::Recorded,
            Phase::Finished(Ok(_)) if self.transfer_retired() => SubmitStatus::Completed,
            Phase::Finished(Err(_)) | Phase::Idle => SubmitStatus::Failed,
            Phase::Submitted | Phase::Finished(Ok(_)) => SubmitStatus::Submitted,
        }
    }

    pub(crate) fn wait(&self) -> Result<SubmitTiming, MetalError> {
        let state = self.slot.flight.state.lock().expect("Metal 4 flight state");
        let state = self.slot.flight.wake.wait_while(state, |state| matches!(state.phase, Phase::Submitted)).expect("Metal 4 flight state");
        match &state.phase {
            Phase::Finished(Ok(timing)) => {
                let timing = *timing;
                drop(state);
                if self.slot.event.waitUntilSignaledValue_timeoutMS(self.epoch, 5000) {
                    Ok(timing)
                } else {
                    Err("The Metal 4 command did not reach its retirement timeline".into())
                }
            }
            Phase::Finished(Err(failure)) => Err(failure.error.clone().into()),
            _ => Err("The Metal 4 command has not been submitted".into()),
        }
    }
}

impl Drop for Metal4Prepared {
    fn drop(&mut self) {
        let mut state = self.slot.flight.state.lock().expect("Metal 4 flight state");
        if matches!(state.phase, Phase::Recorded) {
            abort(&mut state);
        }
    }
}

fn feedback_result(feedback: &ProtocolObject<dyn MTL4CommitFeedback>) -> SubmitResult {
    if let Some(error) = feedback.error() {
        // Avoid a strong reference to the Metal 4 global on baseline operating systems.
        let device_removed = error.code() == MTL4CommandQueueError::DeviceRemoved.0
            && error.domain().isEqualToString(&NSString::from_str("MTL4CommandQueueErrorDomain"));
        Err(SubmitFailure { error: error.to_string(), device_removed })
    } else {
        Ok(SubmitTiming { gpu_start_s: feedback.GPUStartTime(), gpu_end_s: feedback.GPUEndTime() })
    }
}

fn copy_result(result: &SubmitResult) -> SubmitResult {
    match result {
        Ok(timing) => Ok(*timing),
        Err(failure) => Err(SubmitFailure { error: failure.error.clone(), device_removed: failure.device_removed }),
    }
}
