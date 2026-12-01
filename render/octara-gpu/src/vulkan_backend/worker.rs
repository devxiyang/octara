use super::VulkanDrawableTarget;
use crate::executor::{Reply, check_frame_fence};
use crate::generation::{DeviceEvents, SubmissionLease};
use crate::schedule::{Lane, PressureQueue, Schedule};
use crate::{
    BackendCapabilities, CapturePixels, DeviceDrawnFrame, DeviceGeneration, DeviceNotice, DeviceOptions, DrawWork, DrawnFrame,
    FrameProgress, GpuDevice, GpuError, GpuTask,
};
use octara_model::capture::{PaintSample, PaintedPicture};
use octara_model::memory::MemoryPressure;
use octara_model::paint::{FrameScene, Picture};
use octara_model::telemetry::{FrameBackend, FrameCapabilities};
use octara_render_vulkan::{Device, Instance, Presentation, Renderer};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, Weak, atomic::AtomicBool, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const TIMELINE_POLL_INTERVAL: Duration = Duration::from_millis(1);

pub struct VulkanGpuDevice {
    pub(super) device: Arc<Device>,
    pub(super) generation: Arc<DeviceGeneration>,
    inbox: Arc<Inbox>,
    worker: Option<thread::JoinHandle<()>>,
}

impl VulkanGpuDevice {
    /// Starts a native Vulkan device without a window for offscreen rendering.
    pub fn headless(generation: Arc<DeviceGeneration>, profile: bool) -> Result<Self, String> {
        Self::spawn(Device::new(Instance::new()?, None)?, generation, DeviceOptions::new(profile, || {}))
    }

    pub(super) fn spawn(device: Arc<Device>, generation: Arc<DeviceGeneration>, options: DeviceOptions) -> Result<Self, String> {
        let inbox = Arc::new(Inbox::default());
        generation.attach(&inbox).map_err(|error| error.to_string())?;
        let (started, status) = mpsc::sync_channel(1);
        let (worker_device, worker_generation, worker_inbox) = (device.clone(), generation.clone(), inbox.clone());
        let worker = thread::Builder::new().name("octara-vulkan".into()).spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                (options.thread_setup)();
                match Renderer::with_optimizations(worker_device.clone(), options.optimizations) {
                    Ok(renderer) if started.send(Ok(())).is_ok() => {
                        let worker = Worker {
                            device: worker_device,
                            generation: worker_generation.clone(),
                            renderer,
                            pending: VecDeque::with_capacity(crate::schedule::MAX_PENDING_SUBMISSIONS),
                            profile: options.profile,
                        };
                        worker.run(&worker_inbox);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = started.send(Err(error));
                    }
                }
            }));
            worker_generation.stop();
            worker_inbox.close();
            if result.is_err() {
                worker_generation.notify(DeviceNotice::Failed("the Vulkan worker panicked".into()));
            }
        });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                generation.stop();
                return Err(error.to_string());
            }
        };
        let running = Self { device, generation, inbox, worker: Some(worker) };
        match status.recv().unwrap_or_else(|_| Err("the Vulkan worker stopped during startup".into())) {
            Ok(()) => Ok(running),
            Err(error) => {
                running.shutdown();
                Err(error)
            }
        }
    }

    pub(super) fn owns_surface_lease(&self, lease: &VulkanSurfaceLease) -> bool {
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
        let mut state = self.inbox.state.lock().expect("Vulkan device inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.jobs.push(
            lane,
            Instant::now(),
            QueuedJob {
                token: task.cancelled.clone(),
                run: Box::new(move |worker| {
                    if !reply.cancelled() {
                        run(worker, reply);
                    }
                }),
            },
        );
        drop(state);
        self.inbox.ready.notify_one();
        Ok(task)
    }

    fn stop(&self) {
        self.generation.stop();
        self.inbox.close();
    }
}

impl GpuDevice for VulkanGpuDevice {
    type Drawable = VulkanDrawableTarget;
    type SurfaceLease = VulkanSurfaceLease;
    type Presentation = Option<Presentation>;

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::default()
    }

    fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.inbox.state.lock().expect("Vulkan device inbox").pressure.push(pressure);
        self.inbox.ready.notify_one();
    }

    fn frame_capabilities(&self) -> FrameCapabilities {
        FrameCapabilities::for_backend(FrameBackend::NativeVulkan)
    }

    fn draw(&self, work: DrawWork<Box<VulkanDrawableTarget>>) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError> {
        let expected = self.generation.number();
        let actual = work.stamp.device_generation;
        if expected != actual {
            return Err(GpuError::WrongGeneration { expected, actual });
        }
        self.enqueue(Lane::Draw, move |worker, mut reply| {
            let result = worker.draw(work, &mut reply);
            reply.finish(result);
        })
    }

    fn drain_surfaces(&self) -> Result<GpuTask<VulkanSurfaceLease>, GpuError> {
        let inbox = Arc::downgrade(&self.inbox);
        self.enqueue(Lane::Drain, move |worker, reply| {
            let result = (|| {
                reply.check_live()?;
                worker.wait_for_submitted().map_err(|error| worker.report_error(error, GpuError::Submission, false))?;
                reply.check_live()?;
                let held = inbox.upgrade().ok_or_else(|| reply.stopped())?;
                held.state.lock().expect("Vulkan device inbox").paused = true;
                Ok(VulkanSurfaceLease { inbox })
            })();
            reply.finish(result);
        })
    }

    fn accept_presentation(&self, presentation: Option<Presentation>) -> Result<(), GpuError> {
        if let Some(error) = self.generation.unavailable(false) {
            return Err(error);
        }
        let Some(presentation) = presentation else {
            return Ok(());
        };
        let mut state = self.inbox.state.lock().expect("Vulkan device inbox");
        if state.closed {
            return Err(GpuError::Stopped { may_have_submitted: false });
        }
        state.presentations.push_back(presentation);
        drop(state);
        self.inbox.ready.notify_one();
        Ok(())
    }

    fn capture(&self, list: Arc<FrameScene>, scale: f32, sample: Option<PaintSample>) -> Result<GpuTask<CapturePixels>, GpuError> {
        let lease = self.generation.reserve_readback()?;
        self.enqueue(Lane::Capture, move |worker, mut reply| {
            let result = (|| {
                reply.check_live()?;
                let ready = lease.gpu_completion();
                let _submission = worker.generation.begin_submission(0);
                reply.may_have_submitted = true;
                let capture = worker.renderer.capture(&list, scale, sample);
                ready();
                let capture = capture.map_err(|error| worker.report_error(error, GpuError::Readback, true))?;
                lease.allocated(capture.rgba.len() as u64);
                let size = [capture.width, capture.height];
                Ok(CapturePixels::new(
                    size,
                    move || {
                        let picture =
                            Picture::new(capture.width, capture.height, capture.rgba).ok_or("invalid Vulkan capture dimensions")?;
                        Ok(PaintedPicture { picture, effects: capture.effects })
                    },
                    lease,
                ))
            })();
            reply.finish(result);
        })
    }

    fn shutdown(mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for VulkanGpuDevice {
    fn drop(&mut self) {
        self.stop();
    }
}

#[must_use = "retain the lease throughout surface configuration"]
pub struct VulkanSurfaceLease {
    inbox: Weak<Inbox>,
}

impl Drop for VulkanSurfaceLease {
    fn drop(&mut self) {
        if let Some(inbox) = self.inbox.upgrade() {
            inbox.state.lock().expect("Vulkan device inbox").paused = false;
            inbox.ready.notify_one();
        }
    }
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;

struct QueuedJob {
    token: Arc<AtomicBool>,
    run: Job,
}

enum Work {
    Job(Job),
    Accept(Presentation),
    Pressure(MemoryPressure),
    PollTimeline,
}

#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    ready: Condvar,
}

#[derive(Default)]
struct InboxState {
    jobs: Schedule<QueuedJob>,
    presentations: VecDeque<Presentation>,
    pressure: PressureQueue,
    paused: bool,
    closed: bool,
}

impl DeviceEvents for Inbox {
    fn gpu_event(&self) {
        // Synchronize with the worker's predicate check before signaling.
        drop(self.state.lock().expect("Vulkan device inbox"));
        self.ready.notify_one();
    }

    fn cancel(&self, token: &Arc<AtomicBool>) {
        let removed = self.state.lock().expect("Vulkan device inbox").jobs.remove(|job| Arc::ptr_eq(&job.token, token));
        self.ready.notify_one();
        drop(removed);
    }
}

impl Inbox {
    fn close(&self) {
        let abandoned = {
            let mut state = self.state.lock().expect("Vulkan device inbox");
            let abandoned = std::mem::take(&mut *state);
            state.closed = true;
            abandoned
        };
        self.ready.notify_one();
        drop(abandoned);
    }

    fn next(&self, generation: &DeviceGeneration, pending: usize) -> Option<Work> {
        let mut state = self.state.lock().expect("Vulkan device inbox");
        loop {
            if state.closed || generation.is_lost() {
                return None;
            }
            if !state.paused {
                if let Some(pressure) = state.pressure.take() {
                    return Some(Work::Pressure(pressure));
                }
                if let Some(presentation) = state.presentations.pop_front() {
                    return Some(Work::Accept(presentation));
                }
                if let Some(job) = state.jobs.take(Instant::now(), pending, false) {
                    return Some(Work::Job(job.run));
                }
            }
            if pending != 0 {
                // The Vulkan timeline has no wake callback. Every wake lets the
                // worker observe completion before feeding more submissions.
                let _wake = self.ready.wait_timeout(state, TIMELINE_POLL_INTERVAL).expect("Vulkan device inbox");
                return Some(Work::PollTimeline);
            }
            state = self.ready.wait(state).expect("Vulkan device inbox");
        }
    }
}

struct Pending {
    serial: u64,
    progress: FrameProgress,
    _lease: SubmissionLease,
}

struct Worker {
    device: Arc<Device>,
    generation: Arc<DeviceGeneration>,
    renderer: Renderer,
    pending: VecDeque<Pending>,
    profile: bool,
}

impl Worker {
    fn run(mut self, inbox: &Inbox) {
        loop {
            if let Err(error) = self.observe_completed() {
                if !self.device.is_lost() {
                    self.generation.notify(DeviceNotice::Failed(error));
                } else {
                    self.generation.mark_vulkan_lost();
                }
                return;
            }
            match inbox.next(&self.generation, self.pending.len()) {
                Some(Work::Job(job)) => job(&mut self),
                Some(Work::Accept(presentation)) => self.renderer.accept_presentation(presentation),
                Some(Work::Pressure(pressure)) => self.renderer.trim_memory(pressure),
                Some(Work::PollTimeline) => {}
                None => return,
            }
        }
    }

    fn observe_completed(&mut self) -> Result<(), String> {
        if !self.pending.is_empty() {
            let completed = self.renderer.completed_submission()?;
            while self.pending.front().is_some_and(|entry| entry.serial <= completed) {
                let entry = self.pending.pop_front().expect("completed Vulkan work");
                entry.progress.complete(self.renderer.submission_gpu_time(entry.serial));
            }
        }
        Ok(())
    }

    fn wait_for_submitted(&mut self) -> Result<(), String> {
        self.device.idle()?;
        for entry in self.pending.drain(..) {
            entry.progress.complete(self.renderer.submission_gpu_time(entry.serial));
        }
        Ok(())
    }

    fn report_error(&self, error: String, map: impl FnOnce(String) -> GpuError, submitted: bool) -> GpuError {
        if self.device.is_lost() {
            self.generation.mark_vulkan_lost();
        }
        self.generation.unavailable(submitted).unwrap_or_else(|| map(error))
    }

    fn draw(
        &mut self,
        work: DrawWork<Box<VulkanDrawableTarget>>,
        reply: &mut Reply<DeviceDrawnFrame<VulkanGpuDevice>>,
    ) -> Result<DeviceDrawnFrame<VulkanGpuDevice>, GpuError> {
        let DrawWork { mut target, list, scale, stamp, valid_until, fence, backpressure, measure_profile, .. } = work;
        reply.check_live()?;
        check_frame_fence(stamp, fence.as_ref(), valid_until)?;
        self.renderer.set_backpressure(backpressure);
        let rendered = self.renderer.draw(&mut target.acquired, &list, scale, Some(stamp.sample));
        self.renderer.set_backpressure(Default::default());
        let rendered = rendered.map_err(|error| self.report_error(error, GpuError::Recording, false))?;
        reply.may_have_submitted = true;
        let profile = rendered.profile;
        let upload = profile.atlas_upload_bytes + profile.instance_upload_bytes + profile.spatial_upload_bytes;
        let progress = FrameProgress::new(stamp);
        self.pending.push_back(Pending {
            serial: rendered.submission,
            progress: progress.clone(),
            _lease: self.generation.begin_submission(upload),
        });
        reply.check_live()?;
        check_frame_fence(stamp, fence.as_ref(), valid_until)?;
        Ok(DrawnFrame {
            stamp,
            target,
            effects: rendered.receipts,
            profile: (self.profile || measure_profile).then_some(profile),
            presentation: rendered.presentation,
            progress,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.wait_for_submitted();
    }
}
