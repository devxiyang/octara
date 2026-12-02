//! Prepares missing font outlines on the host's utility lane before admission.

use crate::os::{NativeGpuContext, NativeSurfaceSession};
use octara::runtime::task::{WorkerJob, WorkerPool, WorkerQos};
use octara_render::{GpuScene, curves::GlyphBatch};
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
    receiver: mpsc::Receiver<GlyphBatch>,
    queued: Option<WorkerJob>,
}

#[derive(Default)]
pub(super) struct OutlinePreparation {
    ready: Option<RequestKey>,
    pending: Option<PendingBatch>,
}

impl OutlinePreparation {
    pub(super) fn prepare(
        &mut self,
        device: &Arc<NativeGpuContext>,
        generation: &DeviceGeneration,
        surface: &NativeSurfaceSession,
        scene: &GpuScene,
    ) -> Result<bool, GpuError> {
        let key = RequestKey {
            device: generation.number(),
            scene: scene.id(),
            pages: scene.page_geometry_revision(),
            order: scene.order_revision(),
        };
        if let Some(pending) = self.pending.as_mut() {
            if pending.key.device != key.device {
                self.pending = None;
            } else {
                if let Some(job) = pending.queued.take() {
                    pending.queued = WorkerPool::native().try_submit(WorkerQos::Utility, job).err();
                }
                match pending.receiver.try_recv() {
                    Ok(batch) => {
                        let completed = pending.key;
                        self.pending = None;
                        device.install_glyph_batch(batch).map_err(|error| GpuError::Encode(error.to_string()))?;
                        self.ready = Some(completed);
                    }
                    Err(mpsc::TryRecvError::Empty) => return Ok(false),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.pending = None;
                        return Err(GpuError::Encode("the glyph outline worker stopped".into()));
                    }
                }
            }
        }
        if self.ready == Some(key) {
            return Ok(true);
        }
        let Some(request) = surface.missing_glyphs(device, generation, scene)? else {
            self.ready = Some(key);
            return Ok(true);
        };
        let (sender, receiver) = mpsc::sync_channel(1);
        let job: WorkerJob = Box::new(move || {
            let _ = sender.send(request.prepare());
        });
        let queued = WorkerPool::native().try_submit(WorkerQos::Utility, job).err();
        self.pending = Some(PendingBatch { key, receiver, queued });
        Ok(false)
    }
}
