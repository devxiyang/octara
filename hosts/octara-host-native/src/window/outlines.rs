//! Prepares missing font outlines on the host's utility lane before admission.

use octara::runtime::task::{WorkerJob, WorkerPool, WorkerQos};
use octara_gpu::{GpuDevice, GpuError, SurfaceSession};
use octara_render::{GpuScene, curves::GlyphBatch};
use std::sync::mpsc;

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
    pub(super) fn prepare<S: SurfaceSession>(&mut self, device: &S::Device, surface: &S, scene: &GpuScene) -> Result<bool, GpuError> {
        let key = RequestKey {
            device: device.generation().number(),
            scene: scene.id(),
            pages: scene.page_data_revision(),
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
                        device.install_glyph_batch(batch)?;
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
        let Some(request) = surface.missing_glyphs(device, scene)? else {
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
