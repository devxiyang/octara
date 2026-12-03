//! Admit, encode, and present a window's native frames.

use super::{DrawTime, DrawTrigger, HostWindow, PendingDraw, acquisition_retry_deadline};
use crate::os::{DrawableAcquisition, FrameClockActivity, NativeGpuContext};
use octara::{WindowId, WindowRuntime};
#[cfg(any(target_os = "macos", target_os = "ios"))]
use octara_core::model::telemetry::GpuTimingScope;
use octara_core::model::{
    identity::FrameStamp,
    telemetry::{FrameDisplayTick, RenderWork},
    window::WindowGeometryRequest,
};
use octara_pipeline::NativeEngine;
use octara_render::{
    device::DeviceGeneration,
    presentation::{DrawablePresent, FrameParameters, FrameProgress, GpuError},
};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WakeRegistration {
    pub window: WindowId,
    pub device_generation: u64,
    pub surface_generation: u64,
    pub request_seq: u64,
}

pub(crate) enum FrameOutcome {
    Submitted(FrameStamp),
    Waiting(WakeRegistration),
    Reconfigure,
    Idle,
}

impl HostWindow {
    pub fn can_request_cadence(&self, now: Instant) -> bool {
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        if self.outlines.worker_pending() {
            return false;
        }
        self.gpu_wake.is_none() && self.redraw_at.is_none_or(|deadline| deadline <= now)
    }

    pub fn poll_frame_progress(&mut self, now: Instant) {
        self.poll_gpu_completion();
        self.pacing.poll(now);
    }

    pub fn arm_gpu_wake(&mut self, device_generation: u64) -> FrameOutcome {
        let surface_generation = self.presentation.surface_generation();
        let registration = *self.gpu_wake.get_or_insert_with(|| {
            self.next_wake_seq = self.next_wake_seq.checked_add(1).expect("wake request sequence exhausted");
            WakeRegistration { window: self.id, device_generation, surface_generation, request_seq: self.next_wake_seq }
        });
        // GPU completion might have arrived while the frame was being registered.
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
        if self.pacing.can_submit() && self.ready_for_scene_write() {
            self.gpu_wake = None;
            self.request_frame();
        }
    }

    pub fn tick(
        &mut self,
        runtime: &WindowRuntime,
        device: &Arc<NativeGpuContext>,
        generation: &Arc<DeviceGeneration>,
        time: DrawTime,
        #[cfg(not(any(target_os = "macos", target_os = "ios")))] sender: &crate::os::PlatformSender,
    ) -> Result<FrameOutcome, String> {
        let DrawTime { sample, now, started, trigger, interval, trace_stages } = time;
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = trace_stages;
        self.pacing.poll(now);
        let display_target = match trigger {
            DrawTrigger::Display(pulse) => Some(pulse.target),
            _ => None,
        };
        if self.suspended
            || self.configure_needed()
            || self.requested_size.contains(&0)
            || self.redraw_at.is_some_and(|deadline| deadline > now)
        {
            return Ok(FrameOutcome::Idle);
        }
        if !self.pacing.can_submit() {
            return Ok(self.arm_gpu_wake(generation.number()));
        }
        let Some(engine) = runtime.host_engine::<NativeEngine>() else { return Ok(FrameOutcome::Idle) };
        let externally_paced = self.externally_paced();
        let telemetry = runtime.frame_telemetry().map(|telemetry| {
            let mut capabilities = octara_core::model::telemetry::FrameCapabilities::for_backend(crate::shell::native_frame_backend());
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            {
                capabilities.present = cfg!(target_os = "linux");
            }
            capabilities.display_tick = externally_paced || matches!(trigger, DrawTrigger::Display(_));
            telemetry.set_capabilities(capabilities);
            (telemetry, capabilities)
        });
        if externally_paced && display_target.is_none() {
            return Ok(FrameOutcome::Idle);
        }
        // Stop acquiring old viewport frames after seeing a resize on the clock.
        if self.resize_supersedes_frame() {
            return Ok(FrameOutcome::Idle);
        }
        let Some(surface) = self.surface_info else { return Ok(FrameOutcome::Idle) };
        // Freeze the native deltas accumulated through this publication before admitting the draw.
        let Some(frame) = engine.latest().filter(|frame| self.synchronized == Some(frame.number) && frame.epoch == engine.epoch()) else {
            return Ok(FrameOutcome::Idle);
        };
        let moving = self.gpu_tracks_active();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let eligible = !moving && runtime.window_geometry().fullscreen && self.presentation.presented_revision(frame.number);
            let promoted = if eligible {
                self.surface
                    .with_completed_spatial(|index, world, _| {
                        if self.presented_gpu_frame != Some(index) {
                            return None;
                        }
                        engine.with_gpu_scene(|projection, _| super::media_overlay::candidate(projection, world)).flatten()
                    })
                    .flatten()
            } else {
                None
            };
            self.native_mounts.set_display_overlay(promoted);
        }
        if display_target.is_some() || !externally_paced {
            self.native_mounts.display_tick();
        }
        let scale = runtime.options().viewport.scale;
        let pointer_px = self.pointer.map_or([-1.0; 2], |point| [point.x * scale, point.y * scale]);
        let retry_scanout = display_target.is_some() && self.presented.as_ref().is_some_and(FrameProgress::scanout_cancelled);
        let sample = if moving || pointer_px != self.pointer_px { sample.max(frame.sampled_at) } else { frame.sampled_at };
        if let Some(previous) = self.presentation.sampled_at(frame.number)
            && (!moving || sample == previous)
            && pointer_px == self.pointer_px
            && !retry_scanout
        {
            return Ok(FrameOutcome::Idle);
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            use super::outlines::OutlineStatus;
            let outlines = &mut self.outlines;
            let scope = (self.id, self.presentation.surface_generation(), &mut self.next_wake_seq);
            let status = engine
                .with_gpu_scene(|projection, _| outlines.prepare(device, generation, &self.surface, &projection.scene, scope, sender))
                .transpose()
                .map_err(|error| error.to_string())?;
            match status {
                Some(OutlineStatus::Ready) => {}
                Some(OutlineStatus::Waiting(registration)) => return Ok(FrameOutcome::Waiting(registration)),
                Some(OutlineStatus::Retry(registration)) => {
                    self.redraw_at = Some(now + interval);
                    return Ok(FrameOutcome::Waiting(registration));
                }
                None => return Ok(FrameOutcome::Idle),
            }
        }
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
        engine.with_gpu_scene(|projection, _| {
            #[cfg(target_os = "linux")]
            if let Some(presentation) = self.os.presentation() {
                self.surface.with_completed_spatial(|_, world, _| presentation.update_native_input(projection, world));
            }
            if projection.scene.flags & octara_render::abi::SCENE_HAS_NATIVE_CUTOUT == 0 {
                return;
            }
            let applied = self.surface.with_completed_spatial(|_, world, _| {
                self.pending_module_views.place_for_cutouts(projection.native_cutout_geometry_at(Some(world)));
            });
            if applied.is_none() {
                self.pending_module_views.place_for_cutouts(projection.native_cutout_geometry_at(None));
            }
        });
        self.presentation.fence(frame.epoch);
        let transactional = self.pending_module_views.prepare(frame.number, frame.epoch);
        let resizing = self.presentation.size_changed_since_present() || matches!(trigger, DrawTrigger::ResizeEnd(_));
        let target = match self.os.presentation() {
            Some(presentation) => {
                presentation.set_transactional_presentation(frame.number, transactional, resizing);
                presentation.try_acquire_drawable(&self.surface, surface.color, display_target)
            }
            None => self.surface.acquire(surface.color),
        };
        match target {
            DrawableAcquisition::Ready(target) => {
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                let mut target = target;
                let stamp = self.presentation.stamp(runtime.tree().id(), generation.number(), frame.number, sample);
                let ticket = telemetry.map(|(telemetry, _)| telemetry.begin_render(stamp));
                if let (Some(((telemetry, _), ticket)), DrawTrigger::Display(pulse)) = (telemetry.zip(ticket), trigger) {
                    telemetry.record_display_tick(
                        ticket,
                        FrameDisplayTick {
                            target: pulse.target.saturating_duration_since(started),
                            received_at: pulse.received_at.saturating_duration_since(started),
                            interval: pulse.interval,
                        },
                    );
                }
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                let presentation = telemetry
                    .zip(ticket)
                    .filter(|((_, capabilities), _)| capabilities.present)
                    .map(|((telemetry, _), ticket)| (telemetry.clone(), ticket));
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                if trace_stages || presentation.is_some() {
                    let id = self.id;
                    let tick_at = match trigger {
                        DrawTrigger::Display(pulse) => Some(pulse.received_at),
                        DrawTrigger::Redraw(_) | DrawTrigger::ResizeEnd(_) => None,
                    };
                    target.report_stages(
                        tick_at,
                        Instant::now(),
                        Box::new(move |stages| {
                            if let Some((telemetry, ticket)) = presentation {
                                if let Some(delay) = stages.display_delay() {
                                    telemetry.record_present(ticket, delay);
                                }
                                if stages.gpu_start_s > 0.0
                                    && let Ok(duration) = std::time::Duration::try_from_secs_f64(stages.gpu_end_s - stages.gpu_start_s)
                                {
                                    telemetry.record_gpu(ticket, duration, GpuTimingScope::Frame);
                                }
                            }
                            if trace_stages {
                                crate::trace::frame_stages(id, stamp, stages);
                            }
                        }),
                    );
                }
                let Some(result) = engine.with_gpu_scene(|projection, scene_revision| {
                    self.surface.draw(
                        device,
                        generation,
                        target,
                        &projection.scene,
                        FrameParameters { stamp, scene_revision, scale, pointer_px },
                    )
                }) else {
                    self.abandon_native_view_frame();
                    return Ok(FrameOutcome::Idle);
                };
                match result {
                    Ok(frame) => {
                        let budget = match trigger {
                            DrawTrigger::Display(pulse) => pulse.interval,
                            _ => interval,
                        };
                        let deadline = match trigger {
                            DrawTrigger::Display(pulse) => Some(pulse.target),
                            _ => None,
                        };
                        let pending = PendingDraw { frame, pointer_px, telemetry: ticket, budget, deadline, admitted_at: now, resizing };
                        return self.present_frame(runtime, generation, pending);
                    }
                    Err(GpuError::Busy) if !externally_paced => self.redraw_at = Some(now + interval),
                    Err(GpuError::Busy) => {}
                    Err(_) if generation.is_lost() => self.invalidate_surface(true),
                    Err(error) => return Err(error.to_string()),
                }
            }
            retry @ (DrawableAcquisition::WaitingForClock | DrawableAcquisition::Retry | DrawableAcquisition::RetryAfter(_)) => {
                self.redraw_at = acquisition_retry_deadline(&retry, now, externally_paced, interval);
            }
            DrawableAcquisition::Reconfigure => {
                self.invalidate_surface(false);
                return Ok(FrameOutcome::Reconfigure);
            }
            DrawableAcquisition::Lost => {
                self.invalidate_surface(true);
                return Ok(FrameOutcome::Reconfigure);
            }
            DrawableAcquisition::Suspended => {}
        }
        self.abandon_native_view_frame();
        Ok(FrameOutcome::Idle)
    }

    fn present_frame(
        &mut self,
        runtime: &WindowRuntime,
        generation: &DeviceGeneration,
        pending: PendingDraw,
    ) -> Result<FrameOutcome, String> {
        let engine = runtime.host_engine::<NativeEngine>().expect("the renderer admitted this window");
        self.pacing.poll(Instant::now());
        if generation.is_lost() {
            self.invalidate_surface(true);
            return Ok(FrameOutcome::Reconfigure);
        }
        let frame = pending.frame;
        let telemetry = runtime.frame_telemetry().zip(pending.telemetry);
        if let Some((telemetry, ticket)) = telemetry {
            telemetry.record_encode(ticket, frame.profile.encode);
            telemetry.record_render_work(
                ticket,
                RenderWork {
                    retained_prepare: !frame.profile.scene_updated,
                    draw_batches: frame.profile.draw_calls,
                    render_passes: 1,
                    ..Default::default()
                },
            );
        }
        self.presentation.fence(engine.epoch());
        if (self.resize_supersedes_frame() && !self.can_present_coalesced_resize(pending.resizing))
            || !self.presentation.accepts(frame.stamp, runtime.tree().id(), generation.number())
        {
            self.abandon_native_view_frame();
            self.request_frame();
            return Ok(FrameOutcome::Reconfigure);
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let mut suboptimal = false;
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let mut suboptimal = frame.target.suboptimal();
        self.os.pre_present_notify(frame.stamp);
        let mut commit_native_views = || {
            self.pending_module_views.commit(frame.stamp.native_rev, frame.stamp.epoch, |_, placement, retired| {
                if let Some(view) = retired {
                    view.place(&placement);
                } else {
                    self.native_mounts.place(&placement);
                }
            });
        };
        let presented = match self.os.presentation() {
            Some(presentation) => presentation.present_with_native_views(frame.target, frame.stamp.native_rev, &mut commit_native_views),
            None => frame.target.present().inspect(|&presented| {
                if presented.is_presented() {
                    commit_native_views();
                }
            }),
        };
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
        self.presented_gpu_frame = Some(frame.profile.frame_index);
        self.pointer_px = pending.pointer_px;
        self.pacing.submit(frame.progress.clone(), pending.budget, pending.deadline);
        if let Some(scene) = self.os.scene() {
            scene.did_present();
        }
        if let Some((telemetry, ticket)) = telemetry {
            telemetry.accept_render(ticket);
        }
        let first = self.presentation.did_present(frame.stamp);
        self.record_presented(frame.progress);
        self.synchronize_accessibility(runtime);
        if first {
            if !self.externally_paced() {
                self.os.show();
            }
            if std::mem::take(&mut self.initial_fullscreen) {
                self.os.set_window_geometry(WindowGeometryRequest { fullscreen: Some(true), ..Default::default() });
            }
        }
        if suboptimal {
            self.invalidate_surface(false);
        }
        if let Some(latest) = engine.latest() {
            if self.pending_resize || self.live_resize || self.configure_needed() || !self.presentation.presented_revision(latest.number) {
                self.request_frame();
            } else if !self.continuous_input {
                let moving = self.gpu_tracks_active();
                if moving {
                    self.set_frame_clock_activity(FrameClockActivity::Interactive);
                } else if self.externally_paced() {
                    self.idle_frame_clock_if_clean();
                } else {
                    self.set_frame_clock_activity(FrameClockActivity::Idle);
                }
                if moving && !self.externally_paced() {
                    let activity = FrameClockActivity::Interactive;
                    if let Some(interval) = activity.cadence().interval() {
                        self.redraw_at = pending.admitted_at.checked_add(interval);
                    }
                    if self.redraw_at.is_none_or(|at| at <= Instant::now()) {
                        self.os.request_redraw();
                    }
                }
            }
        }
        Ok(FrameOutcome::Submitted(frame.stamp))
    }

    pub(crate) fn record_presented(&mut self, progress: FrameProgress) {
        self.presented = Some(progress.clone());
        self.recent_presented[self.recent_cursor] = Some(progress);
        self.recent_cursor = (self.recent_cursor + 1) % self.recent_presented.len();
    }

    pub(crate) fn record_scanout(&self, stamp: FrameStamp, timestamp_ns: Option<u64>) {
        for progress in self.recent_presented.iter().flatten() {
            if progress.stamp() == stamp {
                progress.record_scanout(timestamp_ns);
                break;
            }
        }
    }

    pub(crate) fn last_scanout(&self) -> Option<octara_core::model::capture::FrameReceipt> {
        let len = self.recent_presented.len();
        for offset in 1..=len {
            let slot = (self.recent_cursor + len - offset) % len;
            if let Some(progress) = &self.recent_presented[slot]
                && progress.scanout_settled()
            {
                return Some(progress.receipt(None));
            }
        }
        None
    }

    fn can_present_coalesced_resize(&self, resizing: bool) -> bool {
        // An admitted resize can still scan out before the next coalesced layout.
        // The platform must have reserved enough backing to crop to the new viewport.
        resizing
            && self.requested_extent != self.requested_size
            && self.os.in_live_resize() == self.live_resize
            && self.os.physical_size().into_iter().zip(self.requested_extent).all(|(size, extent)| size > 0 && size <= extent)
    }
}
