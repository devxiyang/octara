//! One Metal queue and encoder, owned by the device worker.

use super::capture::Capture;
use crate::executor::{Reply, ReplyPool, check_frame_fence};
use crate::generation::{DeviceEvents, DeviceNotice, ReadbackLease};
use crate::schedule::{Lane, PressureQueue, Schedule};
use crate::{
    BackendCapabilities, CapturePixels, DeviceDrawnFrame, DeviceGeneration, DeviceOptions, DrawWork, DrawnFrame, FrameCompletion,
    FrameProgress, GpuDevice, GpuError, GpuTask, MetalDrawableTarget,
};
use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLSharedEvent,
    MTLSharedEventListener,
};
use objc2_quartz_core::CAMetalDrawable;
use octara_model::capture::PaintSample;
use octara_model::memory::MemoryPressure;
use octara_model::paint::{FrameScene, SnapshotPool};
use octara_render::plan::GpuTimings;
use octara_render_metal::{MetalPresentation, MetalRenderer, MetalSurfaceTarget};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

mod completion;
use completion::{completion_error, on_completed, report_draw_failure};

type Device = ProtocolObject<dyn MTLDevice>;
type Command = ProtocolObject<dyn MTLCommandBuffer>;
type Job = Box<dyn FnOnce(&mut Worker) + Send>;
const DRAW_QUEUE_CAPACITY: usize = 128;

pub struct MetalGpuDevice {
    device: Retained<Device>,
    generation: Arc<DeviceGeneration>,
    inbox: Arc<Inbox>,
    draw_replies: ReplyPool<DeviceDrawnFrame<Self>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MetalGpuDevice {
    /// Start a Metal device and encoder. A surface is only needed for on-screen drawing.
    pub fn new(generation: Arc<DeviceGeneration>, profile: bool, thread_setup: fn()) -> Result<Self, String> {
        Self::with_options(generation, DeviceOptions::new(profile, thread_setup))
    }

    pub(super) fn with_options(generation: Arc<DeviceGeneration>, options: DeviceOptions) -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("no system Metal device is available")?;
        let (draws, incoming_draws) = mpsc::sync_channel(DRAW_QUEUE_CAPACITY);
        let inbox = Arc::new(Inbox { state: Mutex::default(), draws, worker: OnceLock::new() });
        generation.attach(&inbox).map_err(|error| error.to_string())?;
        let worker_device = device.clone();
        let worker_generation = generation.clone();
        let worker_inbox = inbox.clone();
        let (started, status) = mpsc::sync_channel(0);
        let worker = thread::Builder::new().name("octara-metal".into()).spawn(move || {
            let _ = worker_inbox.worker.set(thread::current());
            let _ = catch_unwind(AssertUnwindSafe(options.thread_setup));
            let result = catch_unwind(AssertUnwindSafe(|| {
                let worker =
                    autoreleasepool(|_| Worker::new(worker_device, worker_generation.clone(), Arc::downgrade(&worker_inbox), options));
                match worker {
                    Ok(worker) if started.send(Ok(())).is_ok() => worker.run(&worker_inbox, &incoming_draws),
                    Ok(_) => {}
                    Err(error) => {
                        let _ = started.send(Err(error));
                    }
                }
            }));
            worker_generation.stop();
            worker_inbox.close();
            if result.is_err() {
                worker_generation.notify(DeviceNotice::Failed("the Metal device worker panicked".into()));
            }
        });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                generation.stop();
                return Err(error.to_string());
            }
        };
        let device = Self { device, generation, inbox, draw_replies: ReplyPool::default(), worker: Some(worker) };
        match status.recv().unwrap_or_else(|_| Err("the Metal device worker stopped during startup".into())) {
            Ok(()) => Ok(device),
            Err(error) => {
                device.shutdown();
                Err(error)
            }
        }
    }

    pub(super) fn raw_device(&self) -> &Device {
        &self.device
    }

    pub(super) fn owns_surface_lease(&self, lease: &MetalSurfaceLease) -> bool {
        lease.inbox.ptr_eq(&Arc::downgrade(&self.inbox))
    }

    fn enqueue<T: Send + 'static>(
        &self,
        lane: Lane,
        run: impl FnOnce(&mut Worker, Reply<T>) + Send + 'static,
    ) -> Result<GpuTask<T>, GpuError> {
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        let (reply, task) = Reply::new(self.generation.clone());
        let mut state = self.inbox.state.lock().expect("Metal device inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.jobs.push(
            lane,
            Instant::now(),
            QueuedJob {
                token: task.cancelled.clone(),
                command: Work::Job(Box::new(move |worker| {
                    if !reply.cancelled() {
                        run(worker, reply);
                    }
                })),
            },
        );
        drop(state);
        self.inbox.wake();
        Ok(task)
    }

    fn enqueue_draw(
        &self,
        work: DrawWork<Box<MetalDrawableTarget>>,
        collect_receipts: bool,
    ) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError> {
        let expected = self.generation.number();
        let actual = work.stamp.device_generation;
        if expected != actual {
            return Err(GpuError::WrongGeneration { expected, actual });
        }
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        let (reply, task) = self.draw_replies.start(self.generation.clone());
        let command = Work::Draw(work, reply, collect_receipts);
        self.inbox.draws.try_send((Instant::now(), QueuedJob { token: task.cancelled.clone(), command })).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => GpuError::Busy,
            mpsc::TrySendError::Disconnected(_) => GpuError::Stopped { may_have_submitted: false },
        })?;
        self.inbox.wake();
        Ok(task)
    }

    fn stop(&self) {
        self.generation.stop();
        self.inbox.close();
    }
}

impl GpuDevice for MetalGpuDevice {
    type Drawable = MetalDrawableTarget;
    type SurfaceLease = MetalSurfaceLease;
    type Presentation = MetalPresentation;

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities { metal: true }
    }

    fn frame_capabilities(&self) -> octara_model::telemetry::FrameCapabilities {
        use octara_model::telemetry::{FrameBackend, FrameCapabilities};
        FrameCapabilities::for_backend(FrameBackend::NativeMetal)
    }

    fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.inbox.state.lock().expect("Metal device inbox").pressure.push(pressure);
        self.inbox.wake();
    }

    fn draw(&self, work: DrawWork<Box<MetalDrawableTarget>>) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError> {
        self.enqueue_draw(work, true)
    }

    fn draw_window(&self, work: DrawWork<Box<MetalDrawableTarget>>) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError> {
        self.enqueue_draw(work, false)
    }

    fn drain_surfaces(&self) -> Result<GpuTask<MetalSurfaceLease>, GpuError> {
        let inbox = Arc::downgrade(&self.inbox);
        self.enqueue(Lane::Drain, move |worker, reply| {
            worker.wait_for_submitted();
            let result = reply.check_live().and_then(|()| {
                let strong = inbox.upgrade().ok_or_else(|| reply.stopped())?;
                strong.state.lock().expect("Metal device inbox").paused = true;
                Ok(MetalSurfaceLease { inbox })
            });
            reply.finish(result);
        })
    }

    fn accept_presentation(&self, presentation: MetalPresentation) -> Result<(), GpuError> {
        if presentation.is_empty() {
            return Ok(());
        }
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        let mut state = self.inbox.state.lock().expect("Metal device inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.presentations.push_back(presentation);
        drop(state);
        self.inbox.wake();
        Ok(())
    }

    fn capture(&self, list: Arc<FrameScene>, scale: f32, sample: Option<PaintSample>) -> Result<GpuTask<CapturePixels>, GpuError> {
        let lease = self.generation.reserve_readback()?;
        self.enqueue(Lane::Capture, move |worker, reply| worker.capture(list, scale, sample, lease, reply))
    }

    fn shutdown(mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for MetalGpuDevice {
    fn drop(&mut self) {
        self.stop();
    }
}

#[must_use = "retain the lease throughout surface configuration"]
pub struct MetalSurfaceLease {
    inbox: Weak<Inbox>,
}

impl Drop for MetalSurfaceLease {
    fn drop(&mut self) {
        if let Some(inbox) = self.inbox.upgrade() {
            inbox.state.lock().expect("Metal device inbox").paused = false;
            inbox.wake();
        }
    }
}

struct Inbox {
    state: Mutex<InboxState>,
    draws: mpsc::SyncSender<TimedJob>,
    worker: OnceLock<thread::Thread>,
}

type TimedJob = (Instant, QueuedJob);

#[derive(Default)]
struct InboxState {
    jobs: Schedule<QueuedJob>,
    presentations: VecDeque<MetalPresentation>,
    pressure: PressureQueue,
    paused: bool,
    closed: bool,
}

struct QueuedJob {
    token: Arc<AtomicBool>,
    command: Work,
}

#[expect(clippy::large_enum_variant, reason = "draw commands occupy bounded queue slots without per-frame boxing")]
enum Work {
    Draw(DrawWork<Box<MetalDrawableTarget>>, Reply<DeviceDrawnFrame<MetalGpuDevice>>, bool),
    Job(Job),
    Accept(MetalPresentation),
    Pressure(MemoryPressure),
}

impl DeviceEvents for Inbox {
    fn gpu_event(&self) {
        self.wake();
    }

    fn cancel(&self, token: &Arc<AtomicBool>) {
        let pending = self.state.lock().expect("Metal device inbox").jobs.remove(|job| Arc::ptr_eq(&job.token, token));
        self.wake();
        drop(pending);
    }
}

impl Inbox {
    fn wake(&self) {
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    fn close(&self) {
        let abandoned = {
            let mut state = self.state.lock().expect("Metal device inbox");
            let abandoned = std::mem::take(&mut *state);
            state.closed = true;
            abandoned
        };
        self.wake();
        drop(abandoned);
    }

    fn next(&self, generation: &DeviceGeneration, pacer: &SubmissionPacer, draws: &mpsc::Receiver<TimedJob>) -> Option<Work> {
        loop {
            let mut state = self.state.lock().expect("Metal device inbox");
            if state.closed || generation.is_lost() {
                return None;
            }
            if !state.paused {
                let room = DRAW_QUEUE_CAPACITY - state.jobs.queued_draws();
                for (at, draw) in draws.try_iter().take(room) {
                    if !draw.token.load(Ordering::Acquire) {
                        state.jobs.push(Lane::Draw, at, draw);
                    }
                }
                if let Some(pressure) = state.pressure.take() {
                    return Some(Work::Pressure(pressure));
                }
                if let Some(presentation) = state.presentations.pop_front() {
                    return Some(Work::Accept(presentation));
                }
                // The event paces GPU execution. Completion also releases the
                // CPU-side resources and the ring's reservation for each reader.
                let pending = generation.capacity().pending_submissions.max(pacer.pending());
                if let Some(job) = state.jobs.take(Instant::now(), pending, false) {
                    return Some(job.command);
                }
            }
            drop(state);
            // A wake before or during this call leaves an unpark token.
            thread::park();
        }
    }
}

struct SubmissionEvent {
    timeline: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    listener: Retained<MTLSharedEventListener>,
}

struct SubmissionPacer {
    event: Option<SubmissionEvent>,
    inbox: Weak<Inbox>,
    submitted: u64,
    failed: Arc<AtomicU64>,
}

impl SubmissionPacer {
    fn new(device: &Device, inbox: Weak<Inbox>) -> Self {
        let event =
            device.newSharedEvent().map(|timeline| SubmissionEvent { timeline, listener: MTLSharedEventListener::sharedListener() });
        Self { event, inbox, submitted: 0, failed: Arc::default() }
    }

    fn pending(&self) -> usize {
        let Some(event) = &self.event else { return 0 };
        let signaled = event.timeline.signaledValue();
        // Failed commands may never execute their GPU signal. Advance the event
        // after completion so those submissions still retire from the queue.
        let failed = self.failed.load(Ordering::Acquire);
        if failed > signaled {
            event.timeline.setSignaledValue(failed);
        }
        self.submitted.saturating_sub(signaled.max(failed)) as usize
    }

    fn record(&mut self, command: &Command) -> impl FnOnce(bool) + Send + use<> {
        self.submitted += 1;
        let value = self.submitted;
        if let Some(event) = &self.event {
            let inbox = self.inbox.clone();
            let wake = RcBlock::new(move |_: NonNull<ProtocolObject<dyn MTLSharedEvent>>, _: u64| {
                if let Some(inbox) = inbox.upgrade() {
                    inbox.gpu_event();
                }
            });
            // Metal copies the block, which holds only a thread-safe weak inbox.
            unsafe { event.timeline.notifyListener_atValue_block(&event.listener, value, RcBlock::as_ptr(&wake)) };
            command.encodeSignalEvent_value(ProtocolObject::from_ref(&*event.timeline), value);
        }
        let failed = self.failed.clone();
        move |succeeded| {
            if !succeeded {
                failed.fetch_max(value, Ordering::Release);
            }
        }
    }
}

struct Worker {
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    renderer: MetalRenderer,
    generation: Arc<DeviceGeneration>,
    last_command: Option<Retained<Command>>,
    pacer: SubmissionPacer,
    progress: SnapshotPool<OnceLock<FrameCompletion>>,
    profile: bool,
}

impl Worker {
    fn new(
        device: Retained<Device>,
        generation: Arc<DeviceGeneration>,
        inbox: Weak<Inbox>,
        options: DeviceOptions,
    ) -> Result<Self, String> {
        let queue = device.newCommandQueue().ok_or("Metal could not create the command queue")?;
        let pacer = SubmissionPacer::new(&device, inbox);
        let renderer = MetalRenderer::with_optimizations(device, options.optimizations)?;
        Ok(Self { queue, renderer, generation, last_command: None, pacer, progress: SnapshotPool::default(), profile: options.profile })
    }

    fn run(mut self, inbox: &Inbox, draws: &mpsc::Receiver<TimedJob>) {
        while let Some(work) = inbox.next(&self.generation, &self.pacer, draws) {
            autoreleasepool(|_| match work {
                Work::Draw(work, mut reply, collect_receipts) => {
                    let result = self.draw(work, &mut reply, collect_receipts);
                    reply.finish(result);
                }
                Work::Job(job) => job(&mut self),
                Work::Accept(presentation) => self.renderer.accept_presentation(presentation),
                Work::Pressure(pressure) => self.renderer.trim_memory(pressure),
            });
        }
    }

    fn wait_for_submitted(&mut self) {
        if let Some(command) = self.last_command.take() {
            command.waitUntilCompleted();
        }
    }

    fn command(&self) -> Result<Retained<Command>, GpuError> {
        self.queue.commandBuffer().ok_or_else(|| GpuError::Submission("Metal could not create a command buffer".into()))
    }

    fn draw(
        &mut self,
        work: DrawWork<Box<MetalDrawableTarget>>,
        reply: &mut Reply<DeviceDrawnFrame<MetalGpuDevice>>,
        collect_receipts: bool,
    ) -> Result<DeviceDrawnFrame<MetalGpuDevice>, GpuError> {
        let DrawWork { mut target, list, scale, stamp, valid_until, fence, backpressure, measure_profile, report } = work;
        let live = |reply: &Reply<_>| {
            reply.check_live()?;
            check_frame_fence(stamp, fence.as_ref(), valid_until)
        };
        live(reply)?;
        let texture = target.drawable().ok_or_else(|| GpuError::Drawable("the Metal drawable was already submitted".into()))?.texture();
        let command = self.command()?;
        let output = MetalSurfaceTarget { id: &target.surface_id, texture: &texture, color: target.color };
        self.renderer.set_backpressure(backpressure);
        let frame = if collect_receipts {
            self.renderer.encode_surface(&command, output, &list, scale, Some(stamp.sample))
        } else {
            self.renderer.encode_window(&command, output, &list, scale, stamp.sample)
        };
        self.renderer.set_backpressure(Default::default());
        let mut frame = frame.map_err(GpuError::Recording)?;
        let current = live(reply);
        let stages = current.is_ok().then(|| target.record_presentation(&command)).flatten();
        let progress = FrameProgress::recycled(stamp, &mut self.progress);
        let complete = progress.clone();
        let report = report.filter(|_| current.is_ok());
        let measured = self.profile || measure_profile || report.is_some();
        let mut profile = frame.profile;
        profile.gpu_sampled = stages.is_some() || report.is_some();
        let upload = profile.atlas_upload_bytes + profile.instance_upload_bytes + profile.spatial_upload_bytes;
        let generation = self.generation.clone();
        let submission = generation.begin_submission(upload);
        let signal_completion = self.pacer.record(&command);
        on_completed(&command, move |command| {
            let succeeded = command.status() == MTLCommandBufferStatus::Completed;
            signal_completion(succeeded);
            let (start, end) = (command.GPUStartTime(), command.GPUEndTime());
            let span = (start > 0.0 && end >= start).then(|| Duration::try_from_secs_f64(end - start).ok()).flatten();
            if succeeded {
                complete.complete(span);
            } else {
                report_draw_failure(&generation, command);
            }
            drop(submission);
            if let Some(stages) = stages {
                stages.completed(start, end);
            }
            if let Some(report) = report.filter(|_| succeeded) {
                report(GpuTimings { passes: Vec::new(), span, measured_pass_span: None, truncated: false });
            }
        });
        // An encoded frame updates retained backing and atlas state. Submit those commands
        // even if its presentation opportunity expired while the worker was encoding.
        reply.may_have_submitted = true;
        command.commit();
        self.last_command = Some(command);
        current?;
        if !target.requires_transaction() {
            self.renderer.accept_presentation(std::mem::take(&mut frame.presentation));
        }
        Ok(DrawnFrame {
            target,
            stamp,
            effects: frame.receipts,
            profile: measured.then_some(profile),
            presentation: frame.presentation,
            progress,
        })
    }

    fn capture(
        &mut self,
        list: Arc<FrameScene>,
        scale: f32,
        sample: Option<PaintSample>,
        lease: Arc<ReadbackLease>,
        mut reply: Reply<CapturePixels>,
    ) {
        let result = (|| {
            reply.check_live()?;
            let command = self.command()?;
            let capture = Capture::new(&self.queue.device(), &list, scale).map_err(GpuError::Readback)?;
            let frame = self
                .renderer
                .encode(&command, &capture.texture, &list, scale, octara_render::OutputColor::SrgbStraight, sample)
                .map_err(GpuError::Readback)?;
            let storage = capture.encode_readback(&command, frame.receipts).map_err(GpuError::Readback)?;
            Ok((command, storage, frame.profile))
        })();
        let (command, storage, profile) = match result {
            Ok(recorded) => recorded,
            Err(error) => {
                reply.finish(Err(error));
                return;
            }
        };
        lease.allocated(storage.bytes() as u64);
        let readback_complete = lease.gpu_completion();
        let generation = self.generation.clone();
        let submission =
            generation.begin_submission(profile.atlas_upload_bytes + profile.instance_upload_bytes + profile.spatial_upload_bytes);
        reply.may_have_submitted = true;
        let signal_completion = self.pacer.record(&command);
        on_completed(&command, move |command| {
            signal_completion(command.status() == MTLCommandBufferStatus::Completed);
            let result = match completion_error(command) {
                Some(error) => {
                    if error.device_lost {
                        generation.mark_metal_lost();
                    }
                    Err(generation.unavailable(true).unwrap_or(GpuError::Readback(error.message)))
                }
                None => Ok(CapturePixels::new(storage.size(), move || storage.unpack(), lease)),
            };
            drop(readback_complete);
            drop(submission);
            reply.finish(result);
        });
        command.commit();
        self.last_command = Some(command);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        autoreleasepool(|_| self.wait_for_submitted());
    }
}
