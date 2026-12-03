//! Missing glyph outlines are prepared on the utility lane before GPU submission.

use super::{FrameOutcome, HostWindow, WakeRegistration};
use crate::os::{PlatformEvent, PlatformSender};
use octara::runtime::task::{WorkerJob, WorkerPool, WorkerQos};
use octara_render::frame::assets::{DeviceAssets, OutlineBatch, OutlineRequest};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

struct PendingBatch {
    request: OutlineRequest,
    registration: WakeRegistration,
    receiver: mpsc::Receiver<OutlineBatch>,
    queued: Option<WorkerJob>,
}

impl PendingBatch {
    fn start(registration: WakeRegistration, request: OutlineRequest, events: PlatformSender) -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        let job_request = request.clone();
        let job: WorkerJob = Box::new(move || {
            if sender.send(job_request.prepare()).is_ok() {
                events.send_event(PlatformEvent::GlyphOutlinesReady {
                    window: registration.window,
                    device_generation: registration.device_generation,
                    surface_generation: registration.surface_generation,
                    request_seq: registration.request_seq,
                });
            }
        });
        Self { request, registration, receiver, queued: Some(job) }
    }

    fn submit(&mut self, submit: impl FnOnce(WorkerJob) -> Result<(), WorkerJob>) {
        if let Some(job) = self.queued.take() {
            self.queued = submit(job).err();
        }
    }
}

#[derive(Default)]
pub(crate) struct OutlinePreparation {
    pending: Option<PendingBatch>,
}

impl OutlinePreparation {
    pub(super) fn clear(&mut self) {
        self.pending = None;
    }

    pub(super) fn worker_pending(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.queued.is_none())
    }

    pub(crate) fn accepts_wake(&self, registration: WakeRegistration) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.registration == registration)
    }

    fn poll(&mut self, assets: &DeviceAssets) -> Result<Option<(WakeRegistration, bool)>, String> {
        let Some(pending) = &mut self.pending else { return Ok(None) };
        if assets.outlines_ready(&pending.request) {
            self.pending = None;
            return Ok(None);
        }
        pending.submit(|job| WorkerPool::native().try_submit(WorkerQos::Utility, job));
        match pending.receiver.try_recv() {
            Ok(batch) => {
                self.pending = None;
                assets.install_outlines(batch).map_err(|error| error.to_string())?;
                Ok(None)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(Some((pending.registration, pending.queued.is_some()))),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                Err("the glyph outline worker stopped".into())
            }
        }
    }
}

impl HostWindow {
    pub fn poll_outlines(&mut self, assets: &DeviceAssets, now: Instant, interval: Duration) -> Result<Option<FrameOutcome>, String> {
        Ok(self.outlines.poll(assets)?.map(|(registration, retry)| {
            if retry {
                self.redraw_at = now.checked_add(interval);
            }
            FrameOutcome::Waiting(registration)
        }))
    }

    pub fn wait_for_outlines(
        &mut self,
        request: OutlineRequest,
        assets: &DeviceAssets,
        events: &PlatformSender,
        now: Instant,
        interval: Duration,
    ) -> Result<Option<FrameOutcome>, String> {
        self.prepared = None;
        self.next_wake_seq = self.next_wake_seq.checked_add(1).expect("wake request sequence exhausted");
        let registration = WakeRegistration {
            window: self.id,
            device_generation: assets.device_generation(),
            surface_generation: self.presentation.surface_generation(),
            request_seq: self.next_wake_seq,
        };
        self.outlines.pending = Some(PendingBatch::start(registration, request, events.clone()));
        // A peer window or fast worker can finish before the registration is observed.
        self.poll_outlines(assets, now, interval)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use octara::WindowId;
    use octara_core::model::paint::{FontFace, FontId};
    use octara_render::frame::assets::{AssetResolver, FontInstanceKey, GlyphBinding, GlyphRequest};

    fn font() -> FontInstanceKey {
        FontInstanceKey {
            face: FontFace { id: FontId(1), data: octara_render::fonts::cjk::REGULAR.into(), index: 0 },
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
        }
    }

    pub(crate) fn cold_batch() -> (OutlinePreparation, DeviceAssets, WakeRegistration, mpsc::Receiver<PlatformEvent>) {
        let assets = DeviceAssets::new(2, 1);
        let mut resolver = assets.begin().unwrap();
        assert_eq!(resolver.resolve_glyph(&font(), GlyphRequest::new(351, 32.0)).unwrap(), GlyphBinding::Missing);
        let request = resolver.finish().missing.unwrap();
        let registration = WakeRegistration { window: WindowId::default(), device_generation: 2, surface_generation: 3, request_seq: 4 };
        let (wake, events) = mpsc::channel();
        let platform = PlatformSender::new(move |event| wake.send(event).unwrap());
        let pending = PendingBatch::start(registration, request, platform);
        (OutlinePreparation { pending: Some(pending) }, assets, registration, events)
    }

    pub(crate) fn start_worker(preparation: &mut OutlinePreparation) -> WorkerJob {
        let pending = preparation.pending.as_mut().unwrap();
        let mut utility = None;
        pending.submit(|job| {
            utility = Some(job);
            Ok(())
        });
        assert!(pending.receiver.try_recv().is_err());
        utility.unwrap()
    }

    pub(crate) fn glyph_after_wake(preparation: &mut OutlinePreparation, assets: &DeviceAssets) -> GlyphBinding {
        assert!(preparation.poll(assets).unwrap().is_none());
        assets.begin().unwrap().resolve_glyph(&font(), GlyphRequest::new(351, 32.0)).unwrap()
    }

    #[test]
    fn a_full_utility_queue_keeps_ownership_of_the_outline_job() {
        let (mut preparation, assets, registration, events) = cold_batch();
        let pending = preparation.pending.as_mut().unwrap();
        pending.submit(Err);
        assert!(pending.queued.is_some());
        assert!(events.try_recv().is_err());

        start_worker(&mut preparation)();
        assert!(matches!(events.try_recv(), Ok(PlatformEvent::GlyphOutlinesReady { .. })));
        assert!(preparation.accepts_wake(registration));
        assert_ne!(glyph_after_wake(&mut preparation, &assets), GlyphBinding::Missing);
    }
}
