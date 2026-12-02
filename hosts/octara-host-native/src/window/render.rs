//! Admit, encode, and present a window's native frames.

use super::{DrawTime, DrawTrigger, HostWindow, PendingDraw, acquisition_retry_deadline};
use crate::os::{DrawableAcquisition, FrameClockActivity, NativeGpuDevice};
use octara::WindowRuntime;
use octara_gpu::{DrawablePresent, DrawableTarget, FrameParameters, GpuDevice, GpuError, SurfaceSession};
use octara_model::{
    identity::FrameStamp,
    telemetry::{FrameDisplayTick, GpuTimingScope, RenderWork},
    window::WindowGeometryRequest,
};
use std::time::Instant;

impl HostWindow {
    pub fn draw(&mut self, runtime: &WindowRuntime, device: &NativeGpuDevice, time: DrawTime) -> Result<Option<FrameStamp>, String> {
        let DrawTime { sample, now, started, trigger, interval, trace_stages } = time;
        self.pacing.poll(now);
        let display_target = match trigger {
            DrawTrigger::Display(pulse) => Some(pulse.target),
            _ => None,
        };
        if self.draw.is_some()
            || !self.pacing.can_submit()
            || self.suspended
            || self.configure_needed()
            || self.requested_size.contains(&0)
            || self.redraw_at.is_some_and(|deadline| deadline > now)
        {
            return Ok(None);
        }
        let externally_paced = self.externally_paced();
        let telemetry = runtime.frame_telemetry().map(|telemetry| {
            let mut capabilities = device.frame_capabilities();
            capabilities.display_tick = externally_paced || matches!(trigger, DrawTrigger::Display(_));
            telemetry.set_capabilities(capabilities);
            (telemetry, capabilities)
        });
        if externally_paced && display_target.is_none() {
            return Ok(None);
        }
        // Stop acquiring old viewport frames after seeing a resize on the clock.
        if self.resize_supersedes_frame() {
            return Ok(None);
        }
        let Some(surface) = self.surface_info else { return Ok(None) };
        // Freeze the native deltas accumulated through this publication before admitting the draw.
        let Some(frame) =
            self.publication.latest().filter(|frame| self.synchronized == Some(frame.number) && frame.epoch == self.publication.epoch())
        else {
            return Ok(None);
        };
        let sample = if frame.scene.as_ref().is_some_and(|scene| scene.continuously_animated(frame.sampled_at.as_secs_f64())) {
            sample.max(frame.sampled_at)
        } else {
            frame.sampled_at
        };
        if frame.scene.as_ref().and_then(|scene| scene.scroll_horizon()).is_some_and(|horizon| sample.as_secs_f64() >= horizon) {
            return Ok(None);
        }
        let retry_scanout = display_target.is_some() && self.presented.as_ref().is_some_and(octara_gpu::FrameProgress::scanout_cancelled);
        if !self.presentation.needs_draw(frame.number, sample) && !retry_scanout {
            return Ok(None);
        }
        let projection = self.sample_gpu(&frame, sample.as_secs_f64()).map_err(|error| error.to_string())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.pending_module_views.place_for_cutouts(projection.native_cutout_geometry());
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
            DrawableAcquisition::Ready(mut target) => {
                let stamp = self.presentation.stamp(runtime.tree().id(), device.generation().number(), frame.number, sample);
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
                let presentation = telemetry
                    .zip(ticket)
                    .filter(|((_, capabilities), _)| capabilities.present)
                    .map(|((telemetry, _), ticket)| (telemetry.clone(), ticket));
                if trace_stages || presentation.is_some() {
                    let id = self.id;
                    let tick_at = match trigger {
                        DrawTrigger::Display(pulse) => Some(pulse.received_at),
                        DrawTrigger::Redraw(_) | DrawTrigger::ResizeEnd(_) => None,
                    };
                    DrawableTarget::report_stages(
                        target.as_mut(),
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
                let scale = runtime.options().viewport.scale;
                let pointer_px = self.pointer.map_or([0.0; 2], |point| [point.x * scale, point.y * scale]);
                match device.draw(target, &projection.scene, FrameParameters { stamp, scale, pointer_px }) {
                    Ok(frame) => {
                        let budget = match trigger {
                            DrawTrigger::Display(pulse) => pulse.interval,
                            _ => interval,
                        };
                        let deadline = match trigger {
                            DrawTrigger::Display(pulse) => Some(pulse.target),
                            _ => None,
                        };
                        self.draw = Some(PendingDraw {
                            frame,
                            #[cfg(any(target_os = "macos", target_os = "ios"))]
                            projection,
                            telemetry: ticket,
                            budget,
                            deadline,
                            admitted_at: now,
                            resizing,
                        });
                        return Ok(Some(stamp));
                    }
                    Err(GpuError::Busy) if !externally_paced => self.redraw_at = Some(now + interval),
                    Err(GpuError::Busy) => {}
                    Err(_) if device.generation().is_lost() => self.invalidate_surface(true),
                    Err(error) => return Err(error.to_string()),
                }
            }
            retry @ (DrawableAcquisition::WaitingForClock | DrawableAcquisition::Retry) => {
                self.redraw_at = acquisition_retry_deadline(&retry, now, externally_paced, interval);
            }
            DrawableAcquisition::Reconfigure => self.invalidate_surface(false),
            DrawableAcquisition::Lost => self.invalidate_surface(true),
            DrawableAcquisition::Suspended => {}
        }
        self.abandon_native_view_frame();
        Ok(None)
    }

    pub fn finish_draw(&mut self, runtime: &WindowRuntime, device: &NativeGpuDevice, reduced_motion: bool) -> Result<bool, String> {
        self.pacing.poll(Instant::now());
        let Some(pending) = self.draw.take() else { return Ok(false) };
        let generation = device.generation();
        if generation.is_lost() {
            self.invalidate_surface(true);
            return Ok(false);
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
        self.presentation.fence(self.publication.epoch());
        if (self.resize_supersedes_frame() && !self.can_present_coalesced_resize(pending.resizing))
            || !self.presentation.accepts(frame.stamp, runtime.tree().id(), generation.number())
        {
            self.abandon_native_view_frame();
            self.request_frame();
            return Ok(false);
        }
        let suboptimal = frame.target.suboptimal();
        self.os.pre_present_notify();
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
                if presented == DrawablePresent::Presented {
                    commit_native_views();
                }
            }),
        };
        match presented {
            Ok(DrawablePresent::Presented) => {}
            Ok(DrawablePresent::Reconfigure) => {
                self.invalidate_surface(false);
                return Ok(false);
            }
            Err(_) if generation.is_lost() => {
                self.invalidate_surface(true);
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.hit_routing.record(frame.profile.frame_index, pending.projection);
        self.pacing.submit(frame.progress.clone(), pending.budget, pending.deadline);
        if let Some(scene) = self.os.scene() {
            scene.did_present();
        }
        if let Some((telemetry, ticket)) = telemetry {
            telemetry.accept_render(ticket);
        }
        let first = self.presentation.did_present(frame.stamp);
        self.presented = Some(frame.progress);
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
        if let Some(latest) = self.publication.latest() {
            if self.pending_resize || self.live_resize || self.configure_needed() || !self.presentation.presented_revision(latest.number) {
                self.request_frame();
            } else if !self.continuous_input {
                use octara_model::frame_pacing::FrameCadence;
                let time = frame.stamp.sample.sampled_at.as_secs_f64();
                let cadence = latest.scene.as_ref().map_or(FrameCadence::Idle, |scene| scene.frame_cadence(time, reduced_motion));
                let activity = match cadence {
                    FrameCadence::Interactive => FrameClockActivity::Interactive,
                    FrameCadence::Standard => FrameClockActivity::Standard,
                    FrameCadence::Low => FrameClockActivity::Low,
                    FrameCadence::Idle => FrameClockActivity::Idle,
                };
                if activity != FrameClockActivity::Idle || !self.externally_paced() {
                    self.set_frame_clock_activity(activity);
                } else {
                    self.idle_frame_clock_if_clean();
                }
                if cadence != FrameCadence::Idle && !self.externally_paced() {
                    if let Some(interval) = activity.cadence().interval() {
                        self.redraw_at = pending.admitted_at.checked_add(interval);
                    }
                    if self.redraw_at.is_none_or(|at| at <= Instant::now()) {
                        self.os.request_redraw();
                    }
                }
            }
        }
        Ok(true)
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
