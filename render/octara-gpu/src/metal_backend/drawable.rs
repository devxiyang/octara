//! Submission and scanout for a drawable delivered to the window thread.

use super::device::Window;
use crate::{DeviceGeneration, DeviceNotice, DrawablePresent, DrawableTarget, FrameProgress, MetalFrameReport, MetalFrameTimestamps};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferError, MTLCommandBufferErrorDomain, MTLCommandBufferStatus, MTLDrawable};
use objc2_quartz_core::{CACurrentMediaTime, CAMetalDrawable};
use octara_render::OutputColor;
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

type Command = ProtocolObject<dyn MTLCommandBuffer>;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;

pub struct MetalDrawableTarget {
    pub(super) drawable: Retained<Drawable>,
    pub(super) color: OutputColor,
    pub(super) window: Rc<RefCell<Option<Window>>>,
    pub(super) policy: Rc<Cell<(bool, bool)>>,
    transactional: bool,
    awaiting_scanout: Arc<AtomicBool>,
    encoded: Option<Encoded>,
    stages: Option<StageRequest>,
}

struct Encoded {
    command: Retained<Command>,
    progress: FrameProgress,
    generation: Arc<DeviceGeneration>,
}

impl MetalDrawableTarget {
    pub(super) fn new(
        drawable: Retained<Drawable>,
        color: OutputColor,
        transactional: bool,
        window: Rc<RefCell<Option<Window>>>,
        policy: Rc<Cell<(bool, bool)>>,
        awaiting_scanout: Arc<AtomicBool>,
    ) -> Self {
        Self { drawable, color, window, policy, transactional, awaiting_scanout, encoded: None, stages: None }
    }

    pub(super) fn encode(&mut self, command: Retained<Command>, progress: FrameProgress, generation: Arc<DeviceGeneration>) {
        self.encoded = Some(Encoded { command, progress, generation });
    }
}

impl Drop for MetalDrawableTarget {
    fn drop(&mut self) {
        if self.encoded.is_some()
            && let Some(window) = self.window.borrow_mut().as_mut()
        {
            window.state.discard_unsubmitted();
        }
    }
}

impl DrawableTarget for MetalDrawableTarget {
    fn present(mut self) -> Result<DrawablePresent, String> {
        let Encoded { command, progress, generation } = self.encoded.take().ok_or("the Metal drawable has no commands")?;
        self.awaiting_scanout.store(true, Ordering::Release);
        let stages = self.stages.take().map(StageProbe::new).map(Arc::new);
        let scanout = self.awaiting_scanout.clone();
        let scanout_progress = progress.clone();
        let scanout_stages = stages.clone();
        let present = RcBlock::new(move |value: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            // SAFETY: Metal holds the drawable alive across the callback.
            let drawable = unsafe { value.as_ref() };
            let time = drawable.presentedTime();
            scanout_progress.record_presented_time(time);
            if let Some(stages) = &scanout_stages {
                stages.update(None, Some(time));
            }
            scanout.store(false, Ordering::Release);
        });
        // SAFETY: Metal copies the block and all captured values are thread-safe.
        unsafe { self.drawable.addPresentedHandler(RcBlock::as_ptr(&present)) };
        let complete = {
            let generation = generation.clone();
            let awaiting_scanout = self.awaiting_scanout.clone();
            let submission = Mutex::new(Some(generation.begin_submission()));
            RcBlock::new(move |value: NonNull<Command>| {
                // SAFETY: Metal holds the command buffer alive across the callback.
                let command = unsafe { value.as_ref() };
                let start = command.GPUStartTime();
                let end = command.GPUEndTime();
                let gpu = if start > 0.0 { Duration::try_from_secs_f64(end - start).ok() } else { None };
                progress.complete(gpu);
                if let Some(stages) = &stages {
                    stages.update(Some((start, end)), (command.status() == MTLCommandBufferStatus::Error).then_some(0.0));
                }
                if command.status() == MTLCommandBufferStatus::Error {
                    progress.record_presented_time(0.0);
                    awaiting_scanout.store(false, Ordering::Release);
                    report_failure(&generation, command);
                }
                submission.lock().expect("Metal submission is finished once").take();
            })
        };
        // SAFETY: The callback owns only thread-safe state and Metal copies the block.
        unsafe { command.addCompletedHandler(RcBlock::as_ptr(&complete)) };
        command.commit();
        if self.transactional {
            command.waitUntilScheduled();
            if command.status() == MTLCommandBufferStatus::Error {
                return Err(command.error().map_or_else(|| "Metal could not schedule the frame".into(), |error| error.to_string()));
            }
        }
        self.drawable.present();
        Ok(DrawablePresent::Presented)
    }

    fn report_stages(&mut self, tick_at: Option<Instant>, cpu_done_at: Instant, report: MetalFrameReport) {
        self.stages = Some(StageRequest { tick_at, cpu_done_at, report });
    }
}

fn report_failure(generation: &DeviceGeneration, command: &Command) {
    let error = command.error();
    // SAFETY: Metal exports a constant NSError domain for the lifetime of the process.
    let removed = error.as_ref().is_some_and(|error| {
        &*error.domain() == unsafe { MTLCommandBufferErrorDomain } && error.code() == MTLCommandBufferError::DeviceRemoved.0 as isize
    });
    if removed {
        generation.mark_lost();
    } else {
        generation
            .notify(DeviceNotice::Failed(error.map_or_else(|| "Metal failed to execute the frame".into(), |error| error.to_string())));
    }
}

struct StageRequest {
    tick_at: Option<Instant>,
    cpu_done_at: Instant,
    report: MetalFrameReport,
}

struct StageProbe {
    tick_at: Option<Instant>,
    cpu_done_at: Instant,
    encode_done_at: Instant,
    clock_media_s: f64,
    state: Mutex<StageState>,
}

struct StageState {
    report: Option<MetalFrameReport>,
    gpu: Option<(f64, f64)>,
    presented: Option<f64>,
}

impl StageProbe {
    fn new(request: StageRequest) -> Self {
        Self {
            tick_at: request.tick_at,
            cpu_done_at: request.cpu_done_at,
            encode_done_at: Instant::now(),
            clock_media_s: CACurrentMediaTime(),
            state: Mutex::new(StageState { report: Some(request.report), gpu: None, presented: None }),
        }
    }

    fn update(&self, gpu: Option<(f64, f64)>, presented: Option<f64>) {
        let mut state = self.state.lock().expect("Metal frame stage timings");
        state.gpu = gpu.or(state.gpu);
        state.presented = presented.or(state.presented);
        if let (Some((gpu_start_s, gpu_end_s)), Some(presented)) = (state.gpu, state.presented)
            && let Some(report) = state.report.take()
        {
            let times = MetalFrameTimestamps {
                tick_at: self.tick_at,
                cpu_done_at: self.cpu_done_at,
                encode_done_at: self.encode_done_at,
                clock_at: self.encode_done_at,
                clock_media_s: self.clock_media_s,
                gpu_start_s,
                gpu_end_s,
                presented_at_s: (presented.is_finite() && presented > 0.0).then_some(presented),
                presentation_cancelled: presented == 0.0,
            };
            drop(state);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| report(times)));
        }
    }
}
