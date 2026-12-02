//! Ownership transfer and presentation of a Core Animation drawable.

use crate::{DrawableTarget, FrameProgress, MetalFrameReport, MetalFrameTimestamps};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, sel};
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus, MTLDrawable};
use objc2_quartz_core::{CACurrentMediaTime, CAMetalDrawable};
use octara_render::OutputColor;
use octara_render_metal::MetalSurfaceId;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

type Command = ProtocolObject<dyn MTLCommandBuffer>;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;

pub struct MetalDrawableTarget {
    state: DrawableState,
    transactional: bool,
    pub(super) color: OutputColor,
    pub(super) surface_id: MetalSurfaceId,
    stages: Option<StageRequest>,
    pool: Weak<DrawablePool>,
}

#[derive(Default)]
pub(super) struct DrawablePool(Mutex<Option<Box<MetalDrawableTarget>>>);

impl DrawablePool {
    pub(super) fn wrap(
        self: &Arc<Self>,
        drawable: Retained<Drawable>,
        color: OutputColor,
        transactional: bool,
        surface_id: &MetalSurfaceId,
    ) -> Box<MetalDrawableTarget> {
        let spare = self.0.lock().expect("Metal drawable pool").take();
        if let Some(mut spare) = spare {
            spare.state = DrawableState::Acquired(drawable);
            spare.transactional = transactional;
            spare.color = color;
            return spare;
        }
        Box::new(MetalDrawableTarget {
            state: DrawableState::Acquired(drawable),
            transactional,
            color,
            surface_id: surface_id.clone(),
            stages: None,
            pool: Arc::downgrade(self),
        })
    }
}

enum DrawableState {
    Acquired(Retained<Drawable>),
    Transaction(Retained<Drawable>, Retained<Command>),
    Submitted,
}

// SAFETY: Only the owner uses the drawable and its command buffer. Metal's queue and
// handlers have their own retained ownership. A transactional present is main-thread only.
unsafe impl Send for MetalDrawableTarget {}

impl MetalDrawableTarget {
    pub(super) fn requires_transaction(&self) -> bool {
        self.transactional
    }

    pub(super) fn drawable(&self) -> Option<&Drawable> {
        match &self.state {
            DrawableState::Acquired(drawable) => Some(drawable),
            _ => None,
        }
    }

    /// Record presentation on the rendering buffer, or transfer it to the host transaction.
    pub(super) fn record_presentation(&mut self, command: &Retained<Command>, progress: &FrameProgress) -> Option<Arc<StageProbe>> {
        let DrawableState::Acquired(drawable) = std::mem::replace(&mut self.state, DrawableState::Submitted) else {
            unreachable!("only an acquired drawable can be submitted");
        };
        let stages = self.stages.take().map(|request| StageProbe::attach(request, &drawable, progress.clone()));
        if self.transactional {
            self.state = DrawableState::Transaction(drawable, command.clone());
        } else {
            command.presentDrawable(ProtocolObject::from_ref(&*drawable));
        }
        stages
    }
}

impl DrawableTarget for MetalDrawableTarget {
    fn present(mut self: Box<Self>) -> Result<crate::DrawablePresent, String> {
        match std::mem::replace(&mut self.state, DrawableState::Submitted) {
            DrawableState::Acquired(_) => return Err("the Metal drawable was not rendered".into()),
            DrawableState::Submitted => {}
            DrawableState::Transaction(drawable, command) => {
                let _main = MainThreadMarker::new().ok_or("transactional Metal presentation requires the main thread")?;
                command.waitUntilScheduled();
                if command.status() == MTLCommandBufferStatus::Error {
                    return Err(command.error().map_or_else(|| "Metal could not schedule the frame".into(), |error| error.to_string()));
                }
                drawable.present();
            }
        }
        if let Some(pool) = self.pool.upgrade() {
            let mut spare = pool.0.lock().expect("Metal drawable pool");
            if spare.is_none() {
                *spare = Some(self);
            }
        }
        Ok(crate::DrawablePresent::Presented)
    }

    fn report_stages(&mut self, tick_at: Option<Instant>, cpu_done_at: Instant, report: MetalFrameReport) {
        self.stages = Some(StageRequest { tick_at, cpu_done_at, report });
    }
}

struct StageRequest {
    tick_at: Option<Instant>,
    cpu_done_at: Instant,
    report: MetalFrameReport,
}

pub(super) struct StageProbe {
    cpu: StageCpuTimes,
    state: Mutex<StageState>,
}

struct StageCpuTimes {
    tick_at: Option<Instant>,
    cpu_done_at: Instant,
    encode_done_at: Instant,
    clock_at: Instant,
    clock_media_s: f64,
}

struct StageState {
    report: Option<MetalFrameReport>,
    gpu: Option<(f64, f64)>,
    presented: Option<Presentation>,
}

#[derive(Clone, Copy)]
enum Presentation {
    Scanout(f64),
    Cancelled,
    Unavailable,
}

impl Presentation {
    fn from_timestamp(time: f64) -> Self {
        if time == 0.0 {
            Self::Cancelled
        } else if time.is_finite() && time > 0.0 {
            Self::Scanout(time)
        } else {
            Self::Unavailable
        }
    }
}

impl StageProbe {
    fn attach(request: StageRequest, drawable: &Drawable, progress: FrameProgress) -> Arc<Self> {
        let encode_done_at = Instant::now();
        let clock_media_s = CACurrentMediaTime();
        let clock_at = encode_done_at + encode_done_at.elapsed() / 2;
        let cpu = StageCpuTimes { tick_at: request.tick_at, cpu_done_at: request.cpu_done_at, encode_done_at, clock_at, clock_media_s };
        let responds = drawable.respondsToSelector(sel!(addPresentedHandler:)) && drawable.respondsToSelector(sel!(presentedTime));
        let probe = Arc::new(Self {
            cpu,
            state: Mutex::new(StageState {
                report: Some(request.report),
                gpu: None,
                presented: (!responds).then_some(Presentation::Unavailable),
            }),
        });
        if !responds {
            return probe;
        }
        let on_presented = probe.clone();
        let callback = RcBlock::new(move |drawable: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            // SAFETY: Metal keeps its drawable alive through the presented callback.
            let drawable = unsafe { drawable.as_ref() };
            let presented = Presentation::from_timestamp(drawable.presentedTime());
            if let Presentation::Scanout(time) = presented {
                progress.record_presented_at_ns(((time * 1_000_000_000.0).round() as u64).max(1));
            }
            on_presented.record(|state| state.presented = Some(presented));
        });
        // SAFETY: Metal copies the block. It captures only thread-safe timing state.
        unsafe { drawable.addPresentedHandler(RcBlock::as_ptr(&callback)) };
        probe
    }

    pub(super) fn completed(&self, gpu_start_s: f64, gpu_end_s: f64) {
        self.record(|state| state.gpu = Some((gpu_start_s, gpu_end_s)));
    }

    fn record(&self, update: impl FnOnce(&mut StageState)) {
        let mut state = self.state.lock().expect("Metal frame stage timings");
        update(&mut state);
        if let (Some((gpu_start_s, gpu_end_s)), Some(presented)) = (state.gpu, state.presented)
            && let Some(report) = state.report.take()
        {
            let times = MetalFrameTimestamps {
                tick_at: self.cpu.tick_at,
                cpu_done_at: self.cpu.cpu_done_at,
                encode_done_at: self.cpu.encode_done_at,
                clock_at: self.cpu.clock_at,
                clock_media_s: self.cpu.clock_media_s,
                gpu_start_s,
                gpu_end_s,
                presented_at_s: match presented {
                    Presentation::Scanout(time) => Some(time),
                    _ => None,
                },
                presentation_cancelled: matches!(presented, Presentation::Cancelled),
            };
            drop(state);
            let _ = catch_unwind(AssertUnwindSafe(|| report(times)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Presentation;

    #[test]
    fn distinguishes_dropped_drawables_from_scanouts_and_invalid_timestamps() {
        assert!(matches!(Presentation::from_timestamp(0.0), Presentation::Cancelled));
        assert!(matches!(Presentation::from_timestamp(2.0), Presentation::Scanout(2.0)));
        assert!(matches!(Presentation::from_timestamp(f64::NAN), Presentation::Unavailable));
    }
}
