//! Admit, encode, and present a window's native frame in one turn.

use super::{DrawTime, DrawTrigger, HostWindow, acquisition_retry_deadline};
use crate::os::{DrawableAcquisition, FrameClockActivity, NativeGpuContext};
use octara::{WindowId, WindowRuntime};
use octara_core::model::{
    geometry::WindowViewport,
    identity::FrameStamp,
    telemetry::{FrameDisplayTick, RenderWork},
    window::WindowGeometryRequest,
};
use octara_pipeline::{FramePublication, NativeEngine};
use octara_render::{
    device::DeviceGeneration,
    frame::{
        RamFrame,
        assets::{DeviceAssets, FrameAssets, FrameReservation},
    },
    presentation::{DrawablePresent, FrameParameters, FrameProgress, GpuError},
};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WakeRegistration {
    pub window: WindowId,
    pub device_generation: u64,
    pub surface_generation: u64,
    pub request_seq: u64,
}

pub(crate) enum FrameOutcome {
    Submitted(FrameStamp, Box<FramePublication>),
    Waiting(WakeRegistration),
    Reconfigure,
    Idle,
}

#[derive(Clone)]
pub(crate) struct SampleRequest {
    pub stamp: FrameStamp,
    pub viewport: WindowViewport,
    pointer_px: [f32; 2],
}

pub(crate) enum FrameStorage {
    Ram(RamFrame),
    Mapped(crate::os::MappedNativeFrame),
}

pub(crate) struct PreparedWindowFrame {
    pub frame: FrameStorage,
    pub assets: FrameAssets,
    pub reservation: FrameReservation,
    pub publication: FramePublication,
    pub request: SampleRequest,
    pub prepare_time: Duration,
}

impl HostWindow {
    pub fn can_request_cadence(&self, now: Instant) -> bool {
        !self.outlines.worker_pending() && self.gpu_wake.is_none() && self.redraw_at.is_none_or(|deadline| deadline <= now)
    }

    pub fn poll_frame_progress(&mut self, now: Instant) {
        self.poll_gpu_completion();
        self.pacing.poll(now);
    }

    fn arm_gpu_wake(&mut self, device_generation: u64) -> FrameOutcome {
        let surface_generation = self.presentation.surface_generation();
        let registration = *self.gpu_wake.get_or_insert_with(|| {
            self.next_wake_seq = self.next_wake_seq.checked_add(1).expect("wake request sequence exhausted");
            WakeRegistration { window: self.id, device_generation, surface_generation, request_seq: self.next_wake_seq }
        });
        self.resume_gpu_wait(device_generation);
        FrameOutcome::Waiting(registration)
    }

    pub fn resume_gpu_wait(&mut self, device_generation: u64) {
        let Some(registration) = self.gpu_wake else { return };
        if registration.device_generation != device_generation || registration.surface_generation != self.presentation.surface_generation()
        {
            self.gpu_wake = None;
            return;
        }
        self.poll_frame_progress(Instant::now());
        if self.pacing.can_submit() {
            self.gpu_wake = None;
            self.request_frame();
        }
    }

    #[cfg(target_os = "ios")]
    pub fn prepare_layout_draw(&mut self, generation: &DeviceGeneration) -> bool {
        // UIKit's layout transaction remains open while the previous drawable retires.
        if generation.is_lost() || self.surface.finish_previous_frame().is_err() {
            generation.mark_lost();
            return false;
        }
        self.poll_frame_progress(Instant::now());
        // The command has retired even if its completion observer has yet to publish telemetry.
        self.pacing.retire_completed_resize_submission();
        self.gpu_wake = None;
        self.outlines.clear();
        true
    }

    pub fn plan_frame(&mut self, runtime: &WindowRuntime, generation: u64, time: &DrawTime) -> Option<SampleRequest> {
        if self.suspended
            || self.configure_needed()
            || self.requested_size.contains(&0)
            || self.redraw_at.is_some_and(|deadline| deadline > time.now)
            || self.resize_supersedes_frame()
            || self.externally_paced()
                && !matches!(time.trigger, DrawTrigger::Display(_))
                && !(cfg!(target_os = "ios") && matches!(time.trigger, DrawTrigger::ResizeEnd(_)))
        {
            return None;
        }
        self.surface_info?;
        let engine = runtime.host_engine::<NativeEngine>()?;
        let frame = engine.latest().filter(|frame| self.synchronized == Some(frame.number) && frame.epoch == engine.epoch())?;
        self.native_mounts.display_tick();
        let scale = frame.viewport.scale;
        let pointer_px = self.pointer.map_or([-1.0; 2], |point| [point.x * scale, point.y * scale]);
        let retry_scanout =
            matches!(time.trigger, DrawTrigger::Display(_)) && self.presented.as_ref().is_some_and(FrameProgress::scanout_cancelled);
        let moving = self.motion_due || self.motion_at.is_some_and(|at| at <= time.trigger.target());
        let sample = if moving || pointer_px != self.pointer_px { time.sample.max(frame.sampled_at) } else { frame.sampled_at };
        if let Some(previous) = self.presentation.sampled_at(frame.number)
            && (!moving || sample == previous)
            && pointer_px == self.pointer_px
            && !retry_scanout
        {
            return None;
        }
        self.presentation.fence(frame.epoch);
        let stamp = self.presentation.stamp(runtime.tree().id(), generation, frame.number, sample);
        Some(SampleRequest { stamp, viewport: frame.viewport.clone(), pointer_px })
    }

    pub fn has_prepared(&self, request: &SampleRequest) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|prepared| prepared.request.stamp == request.stamp && prepared.request.pointer_px == request.pointer_px)
    }

    pub fn retain_prepared(&mut self, frame: Option<PreparedWindowFrame>) {
        self.prepared = frame;
    }

    pub fn submit_prepared(
        &mut self,
        runtime: &WindowRuntime,
        device: &Arc<NativeGpuContext>,
        generation: &Arc<DeviceGeneration>,
        assets: &DeviceAssets,
        time: DrawTime,
    ) -> Result<FrameOutcome, String> {
        self.poll_frame_progress(time.now);
        let Some(prepared) = self.prepared.as_ref() else { return Ok(FrameOutcome::Idle) };
        if generation.is_lost() {
            self.invalidate_surface(true);
            return Ok(FrameOutcome::Reconfigure);
        }
        let stamp = prepared.request.stamp;
        if !self.presentation.accepts(stamp, runtime.tree().id(), generation.number()) || self.resize_supersedes_frame() {
            self.prepared = None;
            return Ok(FrameOutcome::Reconfigure);
        }
        if !self.pacing.can_submit() {
            return Ok(self.arm_gpu_wake(generation.number()));
        }
        let externally_paced = self.externally_paced();
        let display_target = match time.trigger {
            DrawTrigger::Display(pulse) => Some(pulse.target),
            _ => None,
        };
        let surface = self.surface_info.expect("the host planned a configured frame");
        let prepared = self.prepared.as_ref().expect("the host checked its candidate");
        self.pending_module_views.sample_placements(
            prepared.publication.placement_plan.placements.iter().filter(|placement| self.native_mounts.contains(placement.id)).cloned(),
        );
        let transactional = self.pending_module_views.prepare(stamp);
        let resizing = self.presentation.size_changed_since_present() || matches!(time.trigger, DrawTrigger::ResizeEnd(_));
        let target = match self.os.presentation() {
            Some(presentation) => {
                presentation.set_transactional_presentation(stamp.native_rev, transactional, resizing);
                presentation.try_acquire_drawable(&self.surface, surface.color, display_target)
            }
            None => self.surface.acquire(surface.color),
        };
        let mut target = match target {
            DrawableAcquisition::Ready(target) => target,
            retry @ (DrawableAcquisition::WaitingForClock | DrawableAcquisition::Retry | DrawableAcquisition::RetryAfter(_)) => {
                self.redraw_at = acquisition_retry_deadline(&retry, time.now, externally_paced, time.interval);
                self.abandon_native_view_frame();
                return Ok(FrameOutcome::Idle);
            }
            DrawableAcquisition::Reconfigure => {
                self.invalidate_surface(false);
                return Ok(FrameOutcome::Reconfigure);
            }
            DrawableAcquisition::Lost => {
                self.invalidate_surface(true);
                return Ok(FrameOutcome::Reconfigure);
            }
            DrawableAcquisition::Suspended => {
                self.abandon_native_view_frame();
                return Ok(FrameOutcome::Idle);
            }
        };
        let PreparedWindowFrame { frame, assets: bindings, reservation, publication, request, prepare_time } =
            self.prepared.take().expect("the acquired drawable has a frame candidate");
        let telemetry = runtime.frame_telemetry();
        let ticket = telemetry.map(|telemetry| {
            let mut capabilities = octara_core::model::telemetry::FrameCapabilities::for_backend(crate::shell::native_frame_backend());
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            {
                capabilities.present = cfg!(target_os = "linux");
            }
            capabilities.display_tick = externally_paced || display_target.is_some();
            telemetry.set_capabilities(capabilities);
            let ticket = telemetry.begin_render(stamp);
            if let DrawTrigger::Display(pulse) = time.trigger {
                telemetry.record_display_tick(
                    ticket,
                    FrameDisplayTick {
                        target: pulse.target.saturating_duration_since(time.started),
                        received_at: pulse.received_at.saturating_duration_since(time.started),
                        interval: pulse.interval,
                    },
                );
            }
            ticket
        });
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.report_drawable_stages(&mut target, &time, stamp, telemetry.zip(ticket));
        target.set_frame_reservation(reservation, assets.clone());
        let parameters = FrameParameters { stamp };
        let storage = match &frame {
            FrameStorage::Ram(_) => "ram",
            FrameStorage::Mapped(_) => "mapped",
        };
        let drawn = match frame {
            FrameStorage::Ram(frame) => self.surface.draw_frame(device, generation, target, frame.view(), &bindings, parameters),
            FrameStorage::Mapped(frame) => self.surface.draw_mapped_frame(device, generation, target, frame, &bindings, parameters),
        };
        let submitted = match drawn {
            Ok(frame) => frame,
            Err(GpuError::Busy) => {
                self.abandon_native_view_frame();
                return Ok(self.arm_gpu_wake(generation.number()));
            }
            Err(_) if generation.is_lost() => {
                self.invalidate_surface(true);
                return Ok(FrameOutcome::Reconfigure);
            }
            Err(error) => {
                self.abandon_native_view_frame();
                return Err(error.to_string());
            }
        };
        if let Some((telemetry, ticket)) = telemetry.zip(ticket) {
            telemetry.record_encode(ticket, submitted.profile.encode);
            telemetry.record_render_work(
                ticket,
                RenderWork {
                    prepare: prepare_time,
                    draw_batches: submitted.profile.draw_calls,
                    render_passes: submitted.profile.render_passes,
                    frame_stream_upload_bytes: Some(submitted.profile.upload_bytes),
                    ..Default::default()
                },
            );
        }
        #[cfg(target_os = "linux")]
        if let Some(presentation) = self.os.presentation() {
            presentation.update_native_input(request.viewport.size, publication.native_hit_regions());
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let mut suboptimal = false;
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let mut suboptimal = submitted.target.suboptimal();
        self.os.pre_present_notify(stamp);
        let mut commit_native_views = || {
            self.pending_module_views.commit(stamp, |_, placement, retired| {
                if let Some(view) = retired {
                    view.place(&placement);
                } else {
                    self.native_mounts.place(&placement);
                }
            });
        };
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let present_request_s = time.trace_stages.then(|| objc2_quartz_core::CACurrentMediaTime());
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let present_request_s = None;
        let presented = match self.os.presentation() {
            Some(presentation) => presentation.present_with_native_views(submitted.target, stamp.native_rev, &mut commit_native_views),
            None => submitted.target.present().inspect(|&presented| {
                if presented.is_presented() {
                    commit_native_views();
                }
            }),
        };
        if time.trace_stages {
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let backend = match device.submit_backend() {
                octara_render_metal::SubmitBackend::Metal3 => "metal3",
                octara_render_metal::SubmitBackend::Metal4 => "metal4",
            };
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let backend = "vulkan";
            crate::trace::frame_wire(self.id, stamp, backend, storage, prepare_time, submitted.profile, present_request_s);
        }
        match presented {
            Ok(DrawablePresent::Presented) => {}
            Ok(DrawablePresent::PresentedSuboptimal) => suboptimal = true,
            Ok(DrawablePresent::Reconfigure) => {
                self.invalidate_surface(false);
                return Ok(FrameOutcome::Reconfigure);
            }
            Err(_) if generation.is_lost() => {
                self.invalidate_surface(true);
                return Ok(FrameOutcome::Reconfigure);
            }
            Err(error) => return Err(error),
        }
        self.pointer_px = request.pointer_px;
        self.pacing.submit(submitted.progress.clone(), time.interval, display_target);
        if let Some(scene) = self.os.scene() {
            scene.did_present();
        }
        if let Some((telemetry, ticket)) = telemetry.zip(ticket) {
            telemetry.accept_render(ticket);
        }
        let first = self.presentation.did_present(stamp);
        self.record_presented(submitted.progress);
        self.motion_due = false;
        self.motion_at = publication.next_deadline().and_then(|deadline| time.started.checked_add(deadline));
        if first {
            if !externally_paced {
                self.os.show();
            }
            if std::mem::take(&mut self.initial_fullscreen) {
                self.os.set_window_geometry(WindowGeometryRequest { fullscreen: Some(true), ..Default::default() });
            }
        }
        if suboptimal {
            self.invalidate_surface(false);
            self.request_frame();
        } else if self.pending_resize || self.live_resize || self.configure_needed() {
            self.request_frame();
        } else if self.motion_at.is_some_and(|at| at <= time.now + time.interval) && externally_paced {
            self.set_frame_clock_activity(FrameClockActivity::Interactive);
        } else if externally_paced {
            self.idle_frame_clock_if_clean();
        } else {
            self.set_frame_clock_activity(FrameClockActivity::Idle);
        }
        Ok(FrameOutcome::Submitted(stamp, Box::new(publication)))
    }

    pub fn wake_motion(&mut self, now: Instant) -> bool {
        if self.motion_at.is_some_and(|deadline| deadline <= now) {
            self.motion_at = None;
            self.motion_due = true;
            true
        } else {
            false
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn report_drawable_stages(
        &self,
        target: &mut crate::os::Drawable,
        time: &DrawTime,
        stamp: FrameStamp,
        telemetry: Option<(&octara_core::model::telemetry::FrameTelemetry, octara_core::model::telemetry::FrameTelemetryTicket)>,
    ) {
        use octara_core::model::telemetry::GpuTimingScope;
        if !time.trace_stages && telemetry.is_none() {
            return;
        }
        let trace = time.trace_stages;
        let id = self.id;
        let tick = match time.trigger {
            DrawTrigger::Display(pulse) => Some(pulse.received_at),
            _ => None,
        };
        let telemetry = telemetry.map(|(storage, ticket)| (storage.clone(), ticket));
        target.report_stages(
            tick,
            Instant::now(),
            Box::new(move |stages| {
                if let Some((telemetry, ticket)) = telemetry {
                    if let Some(delay) = stages.display_delay() {
                        telemetry.record_present(ticket, delay);
                    }
                    if stages.gpu_start_s > 0.0
                        && let Ok(duration) = Duration::try_from_secs_f64(stages.gpu_end_s - stages.gpu_start_s)
                    {
                        telemetry.record_gpu(ticket, duration, GpuTimingScope::Frame);
                    }
                }
                if trace {
                    crate::trace::frame_stages(id, stamp, stages);
                }
            }),
        );
    }
}
