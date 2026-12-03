//! Prepares missing font outlines on the host's utility lane before admission.

use super::WakeRegistration;
use crate::os::{NativeGpuContext, NativeSurfaceSession, PlatformEvent, PlatformSender};
use octara::runtime::{
    WindowId,
    task::{WorkerJob, WorkerPool, WorkerQos},
};
use octara_render::{
    GpuScene,
    curves::{GlyphBatch, GlyphBatchRequest},
    pages::SceneFontInstance,
};
use octara_render::{device::DeviceGeneration, presentation::GpuError};
use std::sync::{Arc, mpsc};

#[derive(Clone, Copy, PartialEq, Eq)]
struct RequestKey {
    device: u64,
    scene: u64,
    pages: u64,
    order: u64,
}

struct PendingBatch {
    key: RequestKey,
    registration: WakeRegistration,
    receiver: mpsc::Receiver<GlyphBatch>,
    queued: Option<WorkerJob>,
}

impl PendingBatch {
    fn start(key: RequestKey, registration: WakeRegistration, request: GlyphBatchRequest, platform: PlatformSender) -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        let job: WorkerJob = Box::new(move || {
            if sender.send(request.prepare()).is_ok() {
                platform.send_event(PlatformEvent::GlyphOutlinesReady {
                    window: registration.window,
                    device_generation: registration.device_generation,
                    surface_generation: registration.surface_generation,
                    request_seq: registration.request_seq,
                });
            }
        });
        Self { key, registration, receiver, queued: Some(job) }
    }

    fn submit(&mut self, submit: impl FnOnce(WorkerJob) -> Result<(), WorkerJob>) {
        if let Some(job) = self.queued.take() {
            self.queued = submit(job).err();
        }
    }
}

#[derive(Default)]
pub(crate) struct OutlinePreparation {
    ready: Option<(RequestKey, Vec<SceneFontInstance>)>,
    pending: Option<PendingBatch>,
}

pub(super) enum OutlineStatus {
    Ready,
    Waiting(WakeRegistration),
    Retry(WakeRegistration),
}

impl OutlinePreparation {
    pub(super) fn worker_pending(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.queued.is_none())
    }

    pub(crate) fn accepts_wake(&self, registration: WakeRegistration) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.registration == registration)
    }

    pub(super) fn prepare(
        &mut self,
        device: &Arc<NativeGpuContext>,
        generation: &DeviceGeneration,
        surface: &NativeSurfaceSession,
        scene: &GpuScene,
        (window, surface_generation, request_seq): (WindowId, u64, &mut u64),
        sender: &PlatformSender,
    ) -> Result<OutlineStatus, GpuError> {
        let key = RequestKey {
            device: generation.number(),
            scene: scene.id(),
            pages: scene.page_geometry_revision(),
            order: scene.order_revision(),
        };
        if self.pending.as_ref().is_some_and(|pending| {
            pending.registration.device_generation != key.device || pending.registration.surface_generation != surface_generation
        }) {
            self.pending = None;
        }
        loop {
            if let Some(pending) = self.pending.as_mut() {
                pending.submit(|job| WorkerPool::native().try_submit(WorkerQos::Utility, job));
                // Read after installing the registration so completion before registration and completion
                // after returning to the event loop both make progress.
                match pending.receiver.try_recv() {
                    Ok(batch) => {
                        let current = pending.key == key && batch.fonts == scene.fonts;
                        self.pending = None;
                        device.install_glyph_batch(batch).map_err(|error| GpuError::Encode(error.to_string()))?;
                        if current {
                            self.ready = Some((key, scene.fonts.clone()));
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        let registration = pending.registration;
                        return Ok(if pending.queued.is_some() {
                            OutlineStatus::Retry(registration)
                        } else {
                            OutlineStatus::Waiting(registration)
                        });
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.pending = None;
                        return Err(GpuError::Encode("the glyph outline worker stopped".into()));
                    }
                }
            }
            if self.ready.as_ref().is_some_and(|(ready, fonts)| *ready == key && *fonts == scene.fonts) {
                return Ok(OutlineStatus::Ready);
            }
            let Some(request) = surface.missing_glyphs(device, generation, scene)? else {
                self.ready = Some((key, scene.fonts.clone()));
                return Ok(OutlineStatus::Ready);
            };
            *request_seq = request_seq.checked_add(1).expect("wake request sequence exhausted");
            let registration = WakeRegistration { window, device_generation: key.device, surface_generation, request_seq: *request_seq };
            self.pending = Some(PendingBatch::start(key, registration, request, sender.clone()));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use octara_core::model::paint::{FontFace, FontId};

    pub(crate) fn cold_batch() -> (OutlinePreparation, WakeRegistration, mpsc::Receiver<PlatformEvent>) {
        let window = WindowId::default();
        let registration = WakeRegistration { window, device_generation: 2, surface_generation: 3, request_seq: 4 };
        let key = RequestKey { device: 2, scene: 1, pages: 1, order: 1 };
        let font = octara_render::fonts::cjk::REGULAR;
        let request = GlyphBatchRequest {
            fonts: vec![SceneFontInstance::from(FontFace { id: FontId(1), data: font.into(), index: 0 })],
            keys: vec![(0, 351)],
        };
        let (wake, events) = mpsc::channel();
        let platform = PlatformSender::new(move |event| wake.send(event).unwrap());
        let pending = PendingBatch::start(key, registration, request, platform);
        (OutlinePreparation { pending: Some(pending), ..Default::default() }, registration, events)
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

    pub(crate) fn prepared_batch(preparation: &mut OutlinePreparation) -> GlyphBatch {
        preparation.pending.take().unwrap().receiver.try_recv().unwrap()
    }

    #[test]
    fn a_full_utility_queue_keeps_ownership_of_the_outline_job() {
        let (mut preparation, registration, events) = cold_batch();
        let pending = preparation.pending.as_mut().unwrap();
        pending.submit(Err);
        assert!(pending.queued.is_some());
        assert!(events.try_recv().is_err());

        start_worker(&mut preparation)();
        assert!(matches!(events.try_recv(), Ok(PlatformEvent::GlyphOutlinesReady { .. })));
        assert!(preparation.accepts_wake(registration));
        let batch = prepared_batch(&mut preparation);
        assert!(batch.entries[0].2.is_some());
        assert!(!batch.curves.curves.is_empty());
    }
}
