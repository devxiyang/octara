//! Admit, encode, and present a window's native frames.

use super::{DrawTime, DrawTrigger, HostWindow, PendingDraw, acquisition_retry_deadline};
use crate::os::{DrawableAcquisition, FrameClockActivity, NativeGpuDevice};
use octara::WindowRuntime;
use octara_gpu::{DrawWork, DrawablePresent, DrawableTarget, GpuDevice, GpuError, SurfaceSession};
use octara_model::{
    identity::FrameStamp,
    telemetry::{FrameDisplayTick, GpuTimingScope, RenderWork},
    window::WindowGeometryRequest,
};
use std::time::Instant;

impl HostWindow {
    pub fn set_adaptive_pacing(&mut self, adaptive: bool) {
        self.pacing.set_adaptive(adaptive);
    }

    pub fn wait_for_resizing_draw(&mut self, timeout: std::time::Duration) -> bool {
        let immediate = self.os.presentation().is_some_and(|presentation| presentation.supports_immediate_present());
        immediate && self.draw.as_ref().filter(|pending| pending.resizing).is_some_and(|pending| pending.task.wait_ready(timeout))
    }

    pub fn needs_wake_frame(&mut self, now: Instant) -> bool {
        self.pacing.poll(now);
        !self.pending_resize
            && !self.live_resize
            && !self.continuous_input
            && self.draw.is_none()
            && self.pacing.is_idle()
            && self.os.presentation().is_some_and(|presentation| presentation.supports_immediate_present())
            && self.publication.latest().is_some_and(|frame| {
                self.synchronized == Some(frame.number)
                    && frame.epoch == self.publication.epoch()
                    && !self.presentation.presented_revision(frame.number)
            })
    }

    pub fn draw(&mut self, runtime: &WindowRuntime, device: &NativeGpuDevice, time: DrawTime) -> Result<Option<FrameStamp>, String> {
        let DrawTime { sample, now, started, trigger, interval, trace_stages } = time;
        self.pacing.poll(now);
        let paced_acquisition = !matches!(trigger, DrawTrigger::Redraw(_));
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
        if externally_paced && !paced_acquisition {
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
        if !self.presentation.needs_draw(frame.number, sample) {
            return Ok(None);
        }
        self.presentation.fence(frame.epoch);
        let transactional = self.pending_module_views.prepare(frame.number, frame.epoch);
        let resizing = self.presentation.size_changed_since_present() || matches!(trigger, DrawTrigger::ResizeEnd(_));
        let target = match self.os.presentation() {
            Some(presentation) => {
                presentation.set_transactional_presentation(frame.number, transactional, resizing);
                presentation.try_acquire_drawable(&self.surface, surface.color, paced_acquisition)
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
                let list = if let Some(((telemetry, _), ticket)) = telemetry.zip(ticket).filter(|_| frame.scene.is_some()) {
                    let started = Instant::now();
                    let (list, nodes, spans) = frame.sample_with_work(sample.as_secs_f64(), &mut self.sample_scratch);
                    telemetry.record_paint_sample(ticket, started.elapsed(), nodes, spans);
                    list
                } else {
                    frame.sample(sample.as_secs_f64(), &mut self.sample_scratch)
                };
                let presentation = telemetry
                    .zip(ticket)
                    .filter(|((_, capabilities), _)| capabilities.present)
                    .map(|((telemetry, _), ticket)| (telemetry.clone(), ticket));
                if trace_stages || presentation.is_some() {
                    let id = self.id;
                    let tick_at = match trigger {
                        DrawTrigger::Display(pulse) => Some(pulse.received_at),
                        DrawTrigger::Lead { .. } | DrawTrigger::Redraw(_) | DrawTrigger::ResizeEnd(_) | DrawTrigger::Wake(_) => None,
                    };
                    DrawableTarget::report_stages(
                        target.as_mut(),
                        tick_at,
                        Instant::now(),
                        Box::new(move |stages| {
                            if let (Some((telemetry, ticket)), Some(delay)) = (presentation, stages.display_delay()) {
                                telemetry.record_present(ticket, delay);
                            }
                            if trace_stages {
                                crate::trace::frame_stages(id, stamp, stages);
                            }
                        }),
                    );
                }
                let report = telemetry.zip(ticket).filter(|((_, capabilities), _)| capabilities.gpu).map(|((telemetry, _), ticket)| {
                    let telemetry = telemetry.clone();
                    move |times: octara_render::plan::GpuTimings| {
                        if let Some(span) = times.span {
                            telemetry.record_gpu(ticket, span, GpuTimingScope::Frame);
                        } else if let Some(span) = times.measured_pass_span {
                            telemetry.record_gpu(ticket, span, GpuTimingScope::MeasuredPasses);
                        }
                    }
                });
                match device.draw_window(DrawWork {
                    target,
                    list,
                    scale: runtime.options().viewport.scale,
                    stamp,
                    valid_until: None,
                    fence: Some(self.publication.fencing_clock()),
                    backpressure: self.pacing.backpressure(),
                    measure_profile: ticket.is_some(),
                    report: report.map(|report| Box::new(report) as Box<dyn FnOnce(_) + Send>),
                }) {
                    Ok(task) => {
                        let budget = match trigger {
                            DrawTrigger::Display(pulse) => pulse.interval,
                            _ => interval,
                        };
                        let deadline = match trigger {
                            DrawTrigger::Display(pulse) => Some(pulse.target),
                            DrawTrigger::Lead { target, .. } => target.checked_add(interval),
                            _ => None,
                        };
                        self.draw = Some(PendingDraw { task, telemetry: ticket, budget, deadline, admitted_at: now, resizing });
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
        let Some(result) = self.draw.as_mut().and_then(|pending| pending.task.try_take()) else { return Ok(false) };
        let pending = self.draw.take().expect("completed native draw");
        let telemetry = runtime.frame_telemetry().zip(pending.telemetry);
        let generation = device.generation();
        if generation.is_lost() {
            self.invalidate_surface(true);
            return Ok(false);
        }
        let frame = match result {
            Ok(frame) => frame,
            Err(GpuError::Expired) => {
                self.abandon_native_view_frame();
                self.request_frame();
                return Ok(false);
            }
            Err(error) => return Err(error.to_string()),
        };
        if let (Some((telemetry, ticket)), Some(profile)) = (telemetry, frame.profile.as_ref()) {
            telemetry.record_encode(ticket, profile.encode);
            let reused = u32::try_from(profile.scheduled_chunks_reused).unwrap_or(u32::MAX);
            let built = u32::try_from(profile.scheduled_chunks_built).unwrap_or(u32::MAX);
            let incremental_retained = reused > 0 && reused >= built;
            telemetry.record_render_work(
                ticket,
                RenderWork {
                    prepare: profile.prepare,
                    retained_prepare: profile.retained_prepare || incremental_retained,
                    draw_batches: profile.draw_batches,
                    render_passes: profile.render_passes,
                    atlas_bytes: profile.atlas_bytes,
                    atlas_resident_bytes: profile.atlas_resident_bytes,
                    atlas_upload_bytes: profile.atlas_upload_bytes,
                    instance_upload_bytes: profile.instance_upload_bytes,
                    spatial_upload_bytes: profile.spatial_upload_bytes,
                    scheduled_chunks_reused: reused,
                    scheduled_chunks_built: built,
                },
            );
        }
        self.presentation.fence(self.publication.epoch());
        let progress = frame.progress();
        self.pacing.submit(progress.clone(), pending.budget, pending.deadline);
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
            self.pending_module_views.commit(frame.stamp.native_rev, frame.stamp.epoch, |id, change, retired| {
                if let Some(view) = retired {
                    if let Some(placement) = change.placement {
                        view.place(&placement);
                    }
                    if let Some(hidden) = change.snapshot_hidden {
                        view.set_occluded_by_snapshot(hidden);
                    }
                } else {
                    if let Some(placement) = change.placement {
                        self.native_mounts.place(&placement);
                    }
                    if let Some(hidden) = change.snapshot_hidden {
                        self.native_mounts.set_occluded_by_snapshot(id, hidden);
                        if !hidden {
                            self.publication.did_restore_native_snapshot(id);
                        }
                    }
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
        if let Err(error) = device.accept_presentation(frame.presentation)
            && !device.generation().is_lost()
        {
            return Err(error.to_string());
        }
        if let Some(scene) = self.os.scene() {
            scene.did_present();
        }
        if let Some((telemetry, ticket)) = telemetry {
            telemetry.accept_render(ticket);
            #[cfg(debug_assertions)]
            if let Some(profile) = frame.profile.as_ref() {
                telemetry.record_inspection_damage(frame.stamp.sample.revision, || {
                    use octara_model::geometry::Rect;
                    let viewport = runtime.options().viewport;
                    if let Some(damage) = &profile.inspection_damage {
                        damage
                            .rectangles()
                            .iter()
                            .map(|rect| {
                                let rect = rect.rect();
                                Rect::new(
                                    rect.x / viewport.scale,
                                    rect.y / viewport.scale,
                                    rect.w / viewport.scale,
                                    rect.h / viewport.scale,
                                )
                            })
                            .collect()
                    } else if profile.partial_raster {
                        Vec::new()
                    } else {
                        vec![Rect::new(0.0, 0.0, viewport.size.width, viewport.size.height)]
                    }
                });
            }
        }
        let first = self.presentation.did_present(frame.stamp);
        self.presented = Some(progress);
        if first {
            self.os.show();
            if std::mem::take(&mut self.initial_fullscreen) {
                self.os.set_window_geometry(WindowGeometryRequest { fullscreen: Some(true), ..Default::default() });
            }
        }
        self.capture_native_airspace();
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
                self.set_frame_clock_activity(activity);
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
