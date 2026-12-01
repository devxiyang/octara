//! The wgpu device worker owns command submission and driver polling.

mod inbox;
use inbox::{Inbox, Wake};

use crate::executor::{DrawWork, DrawnFrame, FrameProgress, GpuError, GpuTask, Reply, check_frame_fence};
use crate::generation::{DeviceGeneration, DeviceNotice};
use crate::readback::CapturePixels;
use crate::schedule::Lane;
use octara_model::capture::PaintSample;
use octara_model::memory::MemoryPressure;
use octara_model::paint::FrameScene;
use octara_render::gpu::{CanvasUpdates, FrameInput, FrameProfileRequest, FrameTarget, PendingPresentation, Readback, with_error_scopes};
use octara_render::plan::OutputColor;
use octara_render::{SurfaceRendererFactory, WgpuRenderer, wgpu};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// A host-owned drawable sent to the worker for texture access and returned on success.
pub trait DrawTarget: Send + 'static {
    fn texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<(wgpu::Texture, OutputColor), String>;
}

impl DrawTarget for (wgpu::Texture, OutputColor) {
    fn texture(&mut self, _: &wgpu::Device, _: &wgpu::Queue) -> Result<(wgpu::Texture, OutputColor), String> {
        Ok(self.clone())
    }
}

/// The retained canvases from one scene. Each job records at most one canvas update.
pub struct CanvasWork {
    list: Arc<FrameScene>,
    scale: f32,
    sample: PaintSample,
    owner: Weak<()>,
    updates: Option<CanvasUpdates>,
}

impl CanvasWork {
    pub fn new(list: Arc<FrameScene>, scale: f32, sample: PaintSample, owner: Weak<()>) -> Self {
        Self { list, scale, sample, owner, updates: None }
    }

    pub fn is_finished(&self) -> bool {
        self.owner.strong_count() == 0 || self.updates.as_ref().is_some_and(CanvasUpdates::is_empty)
    }
}

/// Access to the drained device. Dropping the lease resumes the executor.
#[must_use = "retain the lease throughout surface configuration"]
pub struct SurfaceLease {
    device: wgpu::Device,
    inbox: Weak<Inbox>,
}

impl SurfaceLease {
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn resume(self) {
        drop(self);
    }
}

impl Drop for SurfaceLease {
    fn drop(&mut self) {
        if let Some(inbox) = self.inbox.upgrade() {
            inbox.resume();
        }
    }
}

/// The native worker owns the renderer, queue admission, and driver polling.
pub struct DeviceExecutor {
    generation: Arc<DeviceGeneration>,
    inbox: Arc<Inbox>,
    worker: Option<thread::JoinHandle<()>>,
}

impl DeviceExecutor {
    /// Starts the device worker with the built-in renderer and an optional surface backend.
    pub fn spawn_for_device(
        device: wgpu::Device,
        queue: wgpu::Queue,
        generation: Arc<DeviceGeneration>,
        factory: Option<&SurfaceRendererFactory>,
    ) -> std::io::Result<Self> {
        Self::spawn_for_device_with_thread_setup(device, queue, generation, factory, || {})
    }

    /// Run host scheduling setup on the device worker before servicing GPU work.
    pub fn spawn_for_device_with_thread_setup(
        device: wgpu::Device,
        queue: wgpu::Queue,
        generation: Arc<DeviceGeneration>,
        factory: Option<&SurfaceRendererFactory>,
        setup: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self> {
        let backend = factory.map(|factory| factory(&device));
        let mut renderer = WgpuRenderer::with_device(device, queue);
        if let Some(backend) = backend {
            renderer = renderer.with_surface_renderer(backend);
        }
        Self::spawn_with_thread_setup(renderer, generation, setup)
    }

    pub fn spawn(renderer: WgpuRenderer, generation: Arc<DeviceGeneration>) -> std::io::Result<Self> {
        Self::spawn_with_thread_setup(renderer, generation, || {})
    }

    fn spawn_with_thread_setup(
        mut renderer: WgpuRenderer,
        generation: Arc<DeviceGeneration>,
        setup: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self> {
        let inbox = Arc::new(Inbox::default());
        generation.attach(&inbox)?;
        generation.watch_loss(renderer.device());
        let profile_inbox = Arc::downgrade(&inbox);
        renderer.set_profile_wake(move || {
            if let Some(inbox) = profile_inbox.upgrade() {
                inbox.signal_gpu_event();
            }
        });
        let worker_generation = generation.clone();
        let worker_inbox = inbox.clone();
        let worker = thread::Builder::new().name("octara-device".into()).spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(setup));
            let result = catch_unwind(AssertUnwindSafe(|| Worker::new(renderer, &worker_generation, &worker_inbox).run()));
            let failure = match result {
                Ok(result) => result.err(),
                Err(_) => Some("the device executor panicked while servicing the GPU".into()),
            };
            worker_generation.stop();
            worker_inbox.close();
            if let Some(failure) = failure {
                worker_generation.notify(DeviceNotice::Failed(failure));
            }
        });
        match worker {
            Ok(worker) => Ok(Self { generation, inbox, worker: Some(worker) }),
            Err(error) => {
                generation.stop();
                Err(error)
            }
        }
    }

    pub fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    pub fn draw<T: DrawTarget>(&self, work: DrawWork<T>) -> Result<GpuTask<DrawnFrame<T>>, GpuError> {
        let expected = self.generation.number();
        if work.stamp.device_generation != expected {
            return Err(GpuError::WrongGeneration { expected, actual: work.stamp.device_generation });
        }
        self.enqueue(Lane::Draw, move |worker, mut reply| {
            let result = worker.draw(work, &mut reply);
            reply.finish(result);
        })
    }

    /// Pause after existing submissions drain. The host configures the surfaces under the lease.
    pub fn drain_surfaces(&self) -> Result<GpuTask<SurfaceLease>, GpuError> {
        self.enqueue(Lane::Drain, |worker, reply| worker.drain = Some(reply))
    }

    pub(crate) fn owns_surface_lease(&self, lease: &SurfaceLease) -> bool {
        lease.inbox.ptr_eq(&Arc::downgrade(&self.inbox))
    }

    /// Put an accepted frame's texture history in the renderer before the next drawing.
    pub fn accept_presentation(&self, presentation: PendingPresentation) -> Result<(), GpuError> {
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        self.inbox.accept(presentation)
    }

    pub(crate) fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.inbox.state.lock().expect("GPU executor inbox").pressure.push(pressure);
        self.inbox.wake.notify_one();
    }

    /// Record a bounded resource operation and deliver its result after the GPU completes it.
    pub fn resource<T: Send + 'static>(
        &self,
        record: impl FnOnce(&wgpu::Device, &mut wgpu::CommandEncoder) -> Result<T, String> + Send + 'static,
    ) -> Result<GpuTask<T>, GpuError> {
        let lease = self.generation.reserve_resource()?;
        self.enqueue(Lane::Resource, move |worker, mut reply| {
            let result = worker.record_resource(record, &mut reply);
            match result {
                Ok(value) => {
                    let complete = Arc::new(AtomicBool::new(false));
                    let signal = complete.clone();
                    worker.generation.observe_submission(worker.renderer.queue(), 0, move || signal.store(true, Ordering::Release));
                    worker.resource = Some(Resource {
                        complete,
                        finish: Box::new(move || {
                            drop(lease);
                            reply.finish(Ok(value));
                        }),
                    });
                }
                Err(error) => {
                    drop(lease);
                    reply.finish(Err(error));
                }
            }
        })
    }

    pub fn capture(&self, list: Arc<FrameScene>, scale: f32, sample: Option<PaintSample>) -> Result<GpuTask<CapturePixels>, GpuError> {
        let lease = self.generation.reserve_readback()?;
        self.enqueue(Lane::Capture, move |worker, mut reply| {
            let generation = worker.generation;
            let result = generation.run(|| {
                reply.check_live()?;
                let inbox = Arc::downgrade(worker.inbox);
                let recorded = worker
                    .renderer
                    .record_capture_with_wake(&list, scale, sample, move || {
                        if let Some(inbox) = inbox.upgrade() {
                            inbox.signal_gpu_event();
                        }
                    })
                    .map_err(GpuError::Readback)?;
                lease.allocated(recorded.readback_bytes());
                reply.check_live()?;
                reply.may_have_submitted = true;
                recorded.on_submitted_work_done(lease.gpu_completion());
                recorded.submit().map_err(GpuError::Readback)
            });
            match result.unwrap_or_else(|| Err(reply.stopped())) {
                Ok(readback) => {
                    generation.observe_submission(worker.renderer.queue(), readback.upload_bytes(), || {});
                    worker.readback = Some(PendingCapture { readback, reply, lease });
                }
                Err(error) => reply.finish(Err(error)),
            }
        })
    }

    pub fn prepare_canvas(&self, work: CanvasWork) -> Result<GpuTask<(CanvasWork, bool)>, GpuError> {
        self.enqueue(Lane::Canvas, move |worker, mut reply| {
            let result = worker.prepare_canvas(work, &mut reply);
            reply.finish(result);
        })
    }

    /// Stop taking new work and release the queued jobs.
    pub fn stop(&self) {
        self.generation.stop();
        self.inbox.close();
    }

    /// Stop and join the GPU worker after the host event loop exits.
    pub fn shutdown(mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn enqueue<T: Send + 'static>(
        &self,
        lane: Lane,
        run: impl FnOnce(&mut Worker<'_>, Reply<T>) + Send + 'static,
    ) -> Result<GpuTask<T>, GpuError> {
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        let (reply, task) = Reply::new(self.generation.clone());
        let token = Some(task.cancelled.clone());
        self.inbox.enqueue(
            lane,
            token,
            Box::new(move |worker| {
                if !reply.cancelled() {
                    run(worker, reply);
                }
            }),
        )?;
        Ok(task)
    }
}

impl Drop for DeviceExecutor {
    fn drop(&mut self) {
        self.stop();
    }
}

const INITIAL_POLL: Duration = Duration::from_millis(2);
const MAX_POLL: Duration = Duration::from_millis(16);

struct DriverPoll {
    interval: Duration,
    at: Option<Instant>,
}

impl Default for DriverPoll {
    fn default() -> Self {
        Self { interval: INITIAL_POLL, at: None }
    }
}

impl DriverPoll {
    fn deadline(&mut self, pending: bool, now: Instant) -> Option<Instant> {
        if pending {
            Some(*self.at.get_or_insert(now + self.interval))
        } else {
            self.reset();
            None
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn polled(&mut self, now: Instant) {
        self.interval = (self.interval * 2).min(MAX_POLL);
        self.at = Some(now + self.interval);
    }
}

struct Resource {
    complete: Arc<AtomicBool>,
    finish: Box<dyn FnOnce() + Send>,
}

struct PendingCapture {
    readback: Readback,
    reply: Reply<CapturePixels>,
    lease: Arc<crate::generation::ReadbackLease>,
}

struct Worker<'a> {
    renderer: WgpuRenderer,
    generation: &'a Arc<DeviceGeneration>,
    inbox: &'a Arc<Inbox>,
    drain: Option<Reply<SurfaceLease>>,
    configuring: bool,
    resource: Option<Resource>,
    readback: Option<PendingCapture>,
    profile_queued: bool,
}

impl<'a> Worker<'a> {
    fn new(renderer: WgpuRenderer, generation: &'a Arc<DeviceGeneration>, inbox: &'a Arc<Inbox>) -> Self {
        Self { renderer, generation, inbox, drain: None, configuring: false, resource: None, readback: None, profile_queued: false }
    }

    fn run(mut self) -> Result<(), String> {
        let mut poll = DriverPoll::default();
        loop {
            let poll_at = poll.deadline(self.needs_poll(), Instant::now());
            let mut queue_empty = false;
            match self.inbox.next(&self, poll_at) {
                Wake::Close => return Ok(()),
                Wake::Resume => self.configuring = false,
                Wake::Event => {
                    // Queue/map callbacks have already made their results available.
                    poll.reset();
                    if self.drain.is_some() {
                        poll.at = Some(Instant::now());
                    }
                }
                Wake::DriverPoll => {
                    let generation = self.generation;
                    if let Some(status) = generation.run(|| self.renderer.device().poll(wgpu::PollType::Poll)) {
                        let status = status.map_err(|error| format!("cannot poll the GPU device: {error}"))?;
                        queue_empty = status.is_queue_empty();
                    }
                    poll.polled(Instant::now());
                }
                Wake::Presentation(presentation) => self.renderer.accept_presentation(presentation),
                Wake::Pressure(pressure) => self.renderer.trim_memory(pressure),
                Wake::Job(job) => {
                    job(&mut self);
                    if self.drain.is_some() {
                        poll.at = Some(Instant::now());
                    }
                }
            }
            self.collect();
            if queue_empty && self.generation.capacity().pending_submissions == 0 {
                self.finish_drain();
            }
        }
    }

    fn needs_poll(&self) -> bool {
        !self.configuring
            && (self.drain.is_some()
                || self.generation.gpu_work_pending()
                || self.resource.is_some()
                || self.readback.is_some()
                || self.renderer.profile_needs_poll())
    }

    fn collect(&mut self) {
        if self.configuring || self.generation.unavailable(false).is_some() {
            return;
        }
        // Check loss only after wgpu returns. A queue callback can precede a loss
        // notification during the same poll.
        if let Some(resource) = self.resource.take_if(|resource| resource.complete.load(Ordering::Acquire)) {
            (resource.finish)();
        }
        self.drain.take_if(|reply| reply.cancelled());
        self.readback.take_if(|pending| pending.reply.cancelled());
        if let Some(mapped) = self.readback.as_mut().and_then(|pending| pending.readback.take_mapped()) {
            let PendingCapture { reply, lease, .. } = self.readback.take().expect("the mapped capture was pending");
            reply
                .finish(mapped.map(|mapped| CapturePixels::new(mapped.size(), move || mapped.finish(), lease)).map_err(GpuError::Readback));
        }
        if !self.profile_queued && self.renderer.profile_resolves_ready() {
            self.profile_queued = self.inbox.enqueue(Lane::Profile, None, Box::new(|worker| worker.resolve_profile())).is_ok();
        }
    }

    fn finish_drain(&mut self) {
        if let Some(reply) = self.drain.take() {
            if reply.check_live().is_err() {
                return;
            }
            self.configuring = true;
            reply.finish(Ok(SurfaceLease { device: self.renderer.device().clone(), inbox: Arc::downgrade(self.inbox) }));
        }
    }

    fn draw<T: DrawTarget>(&mut self, work: DrawWork<T>, reply: &mut Reply<DrawnFrame<T>>) -> Result<DrawnFrame<T>, GpuError> {
        let DrawWork { mut target, list, scale, stamp, valid_until, fence, measure_profile, report, .. } = work;
        let alive = || check_frame_fence(stamp, fence.as_ref(), valid_until);
        let generation = self.generation;
        generation
            .run(|| {
                reply.check_live()?;
                alive()?;
                let (texture, color) = target.texture(self.renderer.device(), self.renderer.queue()).map_err(GpuError::Drawable)?;
                self.renderer.set_target_generation(stamp.surface_generation);
                let encoder =
                    self.renderer.device().create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Octara window frame") });
                let input = FrameInput { list: &list, scale, sample: Some(stamp.sample) };
                let request = match report {
                    Some(report) => FrameProfileRequest::Gpu(report),
                    None if measure_profile => FrameProfileRequest::Cpu,
                    None => FrameProfileRequest::Off,
                };
                let (recorded, mut profile) =
                    self.renderer.record(encoder, FrameTarget { texture: &texture, color }, input, request).map_err(GpuError::Frame)?;
                reply.check_live()?;
                alive()?;
                let effects = recorded.paint_receipts().to_vec();
                let upload_bytes = recorded.upload_bytes();
                reply.may_have_submitted = true;
                let (_, presentation) = recorded.submit_for_presentation();
                if let Some(profile) = &mut profile {
                    profile.atlas_resident_bytes = self.renderer.atlas_resident_bytes();
                }
                let progress = FrameProgress::new(stamp);
                let complete = progress.clone();
                generation.observe_submission(self.renderer.queue(), upload_bytes, move || complete.complete(None));
                Ok(DrawnFrame { target, stamp, effects, profile, presentation, progress })
            })
            .unwrap_or_else(|| Err(reply.stopped()))
    }

    fn record_resource<T>(
        &mut self,
        record: impl FnOnce(&wgpu::Device, &mut wgpu::CommandEncoder) -> Result<T, String>,
        reply: &mut Reply<T>,
    ) -> Result<T, GpuError> {
        let generation = self.generation;
        generation
            .run(|| {
                reply.check_live()?;
                let device = self.renderer.device();
                let (recorded, error) = with_error_scopes(device, || {
                    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Octara resource") });
                    let value = record(device, &mut encoder)?;
                    Ok::<_, String>((encoder.finish(), value))
                });
                if let Some(error) = error {
                    return Err(GpuError::Recording(error.to_string()));
                }
                let (commands, value) = recorded.map_err(GpuError::Recording)?;
                reply.check_live()?;
                reply.may_have_submitted = true;
                self.renderer.submit_commands([commands]).map_err(|error| GpuError::Submission(error.to_string()))?;
                Ok(value)
            })
            .unwrap_or_else(|| Err(reply.stopped()))
    }

    fn prepare_canvas(&mut self, mut work: CanvasWork, reply: &mut Reply<(CanvasWork, bool)>) -> Result<(CanvasWork, bool), GpuError> {
        let generation = self.generation;
        generation
            .run(|| {
                reply.check_live()?;
                if work.is_finished() {
                    return Ok((work, false));
                }
                let updates = work.updates.get_or_insert_with(|| self.renderer.canvas_updates(&work.list, work.scale));
                let should_submit = || {
                    let current = work.owner.strong_count() != 0 && reply.check_live().is_ok();
                    reply.may_have_submitted = current;
                    current
                };
                let submitted = self
                    .renderer
                    .prepare_next_canvas(updates, work.sample.revision, should_submit)
                    .map_err(|error| GpuError::Submission(error.to_string()))?;
                if submitted {
                    generation.observe_submission(self.renderer.queue(), 0, || {});
                }
                Ok((work, submitted))
            })
            .unwrap_or_else(|| Err(reply.stopped()))
    }

    fn resolve_profile(&mut self) {
        self.profile_queued = false;
        if self.generation.unavailable(false).is_some() {
            return;
        }
        let result = self.generation.run(|| self.renderer.flush_profile_resolves());
        match result {
            Some(Ok(count)) if count != 0 => self.generation.observe_submission(self.renderer.queue(), 0, || {}),
            Some(Err(error)) => self.generation.notify(DeviceNotice::Failed(format!("cannot resolve GPU profile: {error}"))),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
