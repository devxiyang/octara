use super::{CaptureStage, Shell, trace};
use crate::os::{NativeSurfaceSession, OsHost, PlatformEvent};
use crate::window::{DrawTime, DrawTrigger, HostWindow};
use octara::runtime::WindowId;
use octara_gpu::{CaptureWriter, DeviceGeneration, DeviceOptions, FrameProgress, GpuBackend, GpuDevice, GpuTask};
use std::sync::Arc;
use std::time::Instant;

impl Shell {
    pub(super) fn create_device(&mut self, os: &dyn OsHost, surface: &NativeSurfaceSession) -> Result<(), String> {
        self.generation = self.generation.checked_add(1).expect("device generation exhausted");
        let sender = self.sender.clone();
        let generation = Arc::new(DeviceGeneration::new(
            self.generation,
            Some(Arc::new(move |generation, notice| {
                sender.send_event(PlatformEvent::Device { generation, notice });
            })),
        ));
        self.device = Some(self.backend.create_device_with_options(
            surface,
            generation,
            self.surface_renderer.as_ref(),
            DeviceOptions {
                profile: self.config.trace_gpu,
                thread_setup: os.frame_thread_setup().unwrap_or(|| {}),
                optimizations: self.config.render_optimizations,
            },
        )?);
        let pressure = self.app.runtime().memory_pressure();
        if pressure != octara_model::memory::MemoryPressure::Normal
            && let Some(device) = &self.device
        {
            device.set_memory_pressure(pressure);
        }
        Ok(())
    }

    pub(super) fn configure_surfaces(&mut self, os: &dyn OsHost, now: Instant) -> Result<(), String> {
        if self.device.as_ref().is_some_and(|device| device.generation().is_lost()) {
            self.drain = None;
            let old = self.device.take().expect("lost device");
            old.shutdown();
            self.retired.clear();
            for host in self.windows.values_mut() {
                host.invalidate_surface(true);
            }
            if let Some(surface) = self.windows.values().next().map(HostWindow::surface) {
                self.create_device(os, &surface)?;
            }
        }
        let Some(device) = &self.device else { return Ok(()) };
        for host in self.windows.values_mut().filter(|host| host.configures_without_drain() && host.can_configure(now)) {
            if host.configure(&self.backend, device, None)? {
                host.request_frame();
            }
        }
        if self.drain.is_none()
            && (!self.retired.is_empty() || self.windows.values().any(|host| !host.configures_without_drain() && host.can_configure(now)))
        {
            self.drain = Some(device.drain_surfaces().map_err(|error| error.to_string())?);
        }
        if let Some(result) = self.drain.as_mut().and_then(GpuTask::try_take) {
            self.drain = None;
            let lease = result.map_err(|error| error.to_string())?;
            self.retired.clear();
            for host in self.windows.values_mut().filter(|host| !host.configures_without_drain() && host.can_configure(now)) {
                if host.configure(&self.backend, device, Some(&lease))? {
                    host.request_frame();
                }
            }
            drop(lease);
        }
        Ok(())
    }

    pub(super) fn finish_frames(&mut self) -> Result<(), String> {
        let Some(device) = &self.device else { return Ok(()) };
        let reduced_motion = self.app.runtime().system_preferences().reduced_motion;
        let mut shown = Vec::new();
        for host in self.windows.values_mut() {
            let Some(runtime) = self.app.runtime().window(host.id) else { continue };
            let first = host.presented.is_none();
            if host.finish_draw(runtime, device, reduced_motion)? {
                if first {
                    shown.push(host.id);
                }
                self.frames = self.frames.checked_add(1).expect("presentation count exhausted");
                if let Some(progress) = &host.presented {
                    if self.first_frame.is_some() && self.first_progress.is_none() {
                        self.first_progress = Some(progress.clone());
                    }
                    if self.config.trace {
                        trace::presented(host.id, progress.receipt(None));
                    }
                }
            }
        }
        let congested = self.windows.values().any(|host| host.frame_backpressure().defer_background());
        use octara_model::frame_pacing::FrameBackpressure;
        self.app.runtime_mut().set_frame_backpressure(if congested { FrameBackpressure::Congested } else { FrameBackpressure::Normal });
        for id in shown {
            if let Some(host) = self.windows.get_mut(&id)
                && host.externally_paced()
            {
                self.use_display_frames(id);
            }
            self.refresh_viewport(id)?;
        }
        if self.first_progress.as_ref().is_some_and(FrameProgress::gpu_complete)
            && let Some(callback) = self.first_frame.take()
            && let Some(progress) = self.first_progress.take()
        {
            callback(progress.receipt(None));
        }
        Ok(())
    }

    pub(super) fn draw(&mut self, id: WindowId, trigger: DrawTrigger) -> Result<(), String> {
        if self.drain.is_none()
            && let (Some(host), Some(runtime), Some(device)) =
                (self.windows.get_mut(&id), self.app.runtime().window(id), self.device.as_ref())
        {
            let now = Instant::now();
            let runtime_now = self.app.runtime().now();
            let sample = if self.config.manual_clock { runtime_now } else { trigger.target().saturating_duration_since(self.started) };
            if !self.config.manual_clock
                && let DrawTrigger::Display(pulse) = trigger
                && let Some(horizon) = host.scroll_horizon().filter(|horizon| runtime_now < *horizon && *horizon <= sample)
                && let Some(deadline) = self.started.checked_add(horizon)
            {
                // Use this pulse once the runtime has settled the predicted scroll horizon.
                host.defer_scroll_draw(deadline, pulse);
                return Ok(());
            }
            let interval = self.app.runtime().frame_interval();
            let time = DrawTime { sample, now, started: self.started, trigger, interval, trace_stages: self.config.trace_frame_stages };
            if let Some(stamp) = host.draw(runtime, device, time)?
                && self.config.trace_frame_clock
                && let DrawTrigger::Lead { received_at, .. } = trigger
            {
                trace::input_lead(id, stamp, received_at, self.started);
            }
        }
        Ok(())
    }

    pub(super) fn capture(&mut self, os: &dyn OsHost) -> Result<(), String> {
        let Some(request) = self.config.capture.as_ref() else { return Ok(()) };
        if self.capture_finished {
            return Ok(());
        }
        let wake = os.wake();
        let notify = move || wake();
        match self.capture_stage.as_mut() {
            Some(CaptureStage::Read(task, path)) => {
                if let Some(capture) = task.try_take() {
                    let pixels = capture.map_err(|error| error.to_string())?;
                    if self.capture_writer.is_none() {
                        let setup = os.background_thread_setup().unwrap_or(|| {});
                        self.capture_writer = Some(CaptureWriter::spawn_with_thread_setup(setup).map_err(|error| error.to_string())?);
                    }
                    let output = self.capture_writer.as_ref().expect("capture writer").stage(path.clone(), move || pixels.finish(), notify);
                    self.capture_stage = Some(CaptureStage::Write(output));
                }
            }
            Some(CaptureStage::Write(task)) => {
                if let Some(result) = task.try_take() {
                    self.capture_stage = Some(CaptureStage::Publish(result?.publish(notify)));
                }
            }
            Some(CaptureStage::Publish(task)) => {
                if let Some(result) = task.try_take() {
                    result?;
                    self.capture_finished = true;
                    self.capture_stage = None;
                }
            }
            None if self.started.elapsed() >= request.after => {
                if let (Some(device), Some(host)) = (&self.device, self.windows.values_mut().next())
                    && let Some(frame) = host.publication.latest()
                {
                    let at = self.app.runtime().now();
                    let draw = frame.scene.as_ref().map_or_else(|| frame.draw.clone(), |scene| scene.sample(at.as_secs_f64()));
                    match device.capture(
                        draw,
                        host.viewport().scale,
                        Some(octara_model::capture::PaintSample { revision: frame.number, sampled_at: at }),
                    ) {
                        Ok(task) => self.capture_stage = Some(CaptureStage::Read(task, request.path.clone())),
                        Err(octara_gpu::GpuError::Busy) => {}
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            None => {}
        }
        Ok(())
    }

    pub(super) fn stop_rendering(&mut self) {
        self.capture_stage = None;
        self.capture_writer.take();
        self.drain = None;
        if let Some(device) = self.device.take() {
            // GPU work must release all borrowed surfaces before the native windows are dropped.
            device.shutdown();
        }
        self.retired.clear();
    }
}
