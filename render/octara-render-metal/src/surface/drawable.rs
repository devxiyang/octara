//! Submission and scanout for a drawable delivered to the window thread.

use super::Window;
use crate::submit::SubmitResult;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLDrawable;
use objc2_quartz_core::{CACurrentMediaTime, CAMetalDrawable};
use octara_render::OutputColor;
use octara_render::{
    device::{DeviceGeneration, DeviceNotice},
    presentation::{DrawablePresent, FrameProgress},
};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

type Drawable = ProtocolObject<dyn CAMetalDrawable>;

// Objective-C copies these captures into ordinary heap-aligned block storage.
const _: () = assert!(align_of::<FrameProgress>() <= align_of::<usize>());

/// CPU and hardware timestamps for a frame. Hardware times use the platform media clock.
#[derive(Clone, Copy, Debug)]
pub struct MetalFrameTimestamps {
    pub tick_at: Option<Instant>,
    pub cpu_done_at: Instant,
    pub encode_done_at: Instant,
    pub clock_at: Instant,
    pub clock_media_s: f64,
    pub gpu_start_s: f64,
    pub gpu_end_s: f64,
    /// Actual display time, when the drawable reports one.
    pub presented_at_s: Option<f64>,
    /// The presented handler reported that the drawable did not reach the display.
    pub presentation_cancelled: bool,
}

impl MetalFrameTimestamps {
    pub fn display_delay(self) -> Option<Duration> {
        let presented = self.presented_at_s?;
        (self.gpu_end_s > 0.0).then_some(())?;
        Duration::try_from_secs_f64(presented - self.gpu_end_s).ok()
    }
}

/// Report CPU, GPU, and display timestamps once rendering and presentation have finished.
pub type MetalFrameReport = Box<dyn FnOnce(MetalFrameTimestamps) + Send>;

pub struct MetalDrawableTarget {
    pub(super) drawable: Retained<Drawable>,
    pub(super) color: OutputColor,
    pub(super) window: Rc<RefCell<Option<Window>>>,
    transactional: bool,
    awaiting_scanout: Arc<AtomicBool>,
    encoded: Option<Encoded>,
    stages: Option<StageRequest>,
}

struct Encoded {
    progress: FrameProgress,
    generation: Arc<DeviceGeneration>,
}

impl MetalDrawableTarget {
    pub(super) fn new(
        drawable: Retained<Drawable>,
        color: OutputColor,
        transactional: bool,
        window: Rc<RefCell<Option<Window>>>,
        awaiting_scanout: Arc<AtomicBool>,
    ) -> Self {
        Self { drawable, color, window, transactional, awaiting_scanout, encoded: None, stages: None }
    }

    pub(super) fn recorded(&mut self, progress: FrameProgress, generation: Arc<DeviceGeneration>) {
        self.encoded = Some(Encoded { progress, generation });
    }
}

impl Drop for MetalDrawableTarget {
    fn drop(&mut self) {
        if let Some(recorded) = &self.encoded
            && let Some(window) = self.window.borrow_mut().as_mut()
            && window.generation == recorded.generation.number()
        {
            window.state.discard_unsubmitted();
        }
    }
}

impl MetalDrawableTarget {
    pub fn present(mut self) -> Result<DrawablePresent, String> {
        let Encoded { progress, generation } = self.encoded.take().ok_or("the Metal drawable has no commands")?;
        let mut slot = self.window.borrow_mut();
        let window = slot
            .as_mut()
            .filter(|window| window.generation == generation.number())
            .ok_or("the drawable's Metal window is no longer available")?;
        self.awaiting_scanout.store(true, Ordering::Release);
        let stages = self.stages.take().map(StageProbe::new).map(Arc::new);
        let scanout = self.awaiting_scanout.clone();
        let scanout_progress = progress.clone();
        let scanout_stages = stages.clone();
        let present = RcBlock::new(move |value: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            // SAFETY: Metal holds the drawable alive across the callback.
            let drawable = unsafe { value.as_ref() };
            let time = drawable.presentedTime();
            let timestamp = (time.is_finite() && time > 0.0).then(|| (time * 1_000_000_000.0).round() as u64);
            scanout_progress.record_scanout(timestamp);
            if let Some(stages) = &scanout_stages {
                stages.update(None, Some(time));
            }
            scanout.store(false, Ordering::Release);
        });
        // SAFETY: Metal copies the block and all captured values are thread-safe.
        unsafe { self.drawable.addPresentedHandler(RcBlock::as_ptr(&present)) };
        let complete = {
            let awaiting_scanout = self.awaiting_scanout.clone();
            let progress = progress.clone();
            let submission = generation.begin_submission();
            move |feedback: SubmitResult| {
                let (start, end) = feedback.as_ref().map_or((0.0, 0.0), |timing| (timing.gpu_start_s, timing.gpu_end_s));
                let gpu = if start > 0.0 { Duration::try_from_secs_f64(end - start).ok() } else { None };
                let fallback_ns = (end.is_finite() && end > 0.0).then(|| (end * 1_000_000_000.0).round() as u64);
                progress.complete_with_fallback(gpu, fallback_ns);
                if let Some(stages) = &stages {
                    stages.update(Some((start, end)), feedback.is_err().then_some(0.0));
                }
                if let Err(failure) = feedback {
                    progress.record_scanout(None);
                    awaiting_scanout.store(false, Ordering::Release);
                    if failure.device_removed {
                        generation.mark_lost();
                    } else {
                        generation.notify(DeviceNotice::Failed(failure.error));
                    }
                }
                drop(submission);
            }
        };
        let drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*self.drawable);
        if let Err(error) = window.state.submit_drawable(drawable, self.transactional, complete) {
            window.state.discard_unsubmitted();
            progress.record_scanout(None);
            self.awaiting_scanout.store(false, Ordering::Release);
            return Err(error.to_string());
        }
        Ok(DrawablePresent::Presented)
    }

    pub fn report_stages(&mut self, tick_at: Option<Instant>, cpu_done_at: Instant, report: MetalFrameReport) {
        self.stages = Some(StageRequest { tick_at, cpu_done_at, report });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metal_display_delay_requires_real_ordered_hardware_timestamps() {
        let now = Instant::now();
        let mut times = MetalFrameTimestamps {
            tick_at: None,
            cpu_done_at: now,
            encode_done_at: now,
            clock_at: now,
            clock_media_s: 1.0,
            gpu_start_s: 1.0,
            gpu_end_s: 1.125,
            presented_at_s: Some(1.25),
            presentation_cancelled: false,
        };
        assert_eq!(times.display_delay(), Some(Duration::from_millis(125)));
        times.presented_at_s = None;
        assert_eq!(times.display_delay(), None);
        times.presented_at_s = Some(1.0);
        assert_eq!(times.display_delay(), None);
        times.presented_at_s = Some(1.25);
        times.gpu_end_s = 0.0;
        assert_eq!(times.display_delay(), None);
    }
}
