use super::{CaptureStage, Shell, trace};
use crate::capture_output::CaptureWriter;
use crate::os::{NativeGpuContext, NativeSurfaceSession, OsHost, PlatformEvent, PlatformSender};
use crate::window::{DrawTime, DrawTrigger};
use octara::runtime::WindowId;
use octara_render::{device::DeviceGeneration, presentation::FrameProgress};
use std::sync::Arc;
use std::time::Instant;

impl Shell {
    pub(super) fn track_device(number: u64, sender: &PlatformSender) -> Arc<DeviceGeneration> {
        let sender = sender.clone();
        Arc::new(DeviceGeneration::new(
            number,
            Some(Arc::new(move |generation, notice| {
                sender.send_event(PlatformEvent::Device { generation, notice });
            })),
        ))
    }

    pub(super) fn create_device(&mut self, surface: &NativeSurfaceSession) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let context = {
            let _ = surface;
            NativeGpuContext::system_default()
        };
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let context = NativeGpuContext::for_surface(surface.physical_surface());
        self.install_device(context.map_err(|error| error.to_string())?);
        Ok(())
    }

    fn install_device(&mut self, context: Arc<NativeGpuContext>) {
        self.generation = self.generation.checked_add(1).expect("device generation exhausted");
        self.device_generation = Some(Self::track_device(self.generation, &self.sender));
        let pressure = self.app.runtime().memory_pressure();
        if pressure != octara_core::model::memory::MemoryPressure::Normal {
            context.set_memory_pressure(pressure);
        }
        self.device = Some(context);
    }

    pub(super) fn configure_surfaces(&mut self, now: Instant) -> Result<(), String> {
        if self.device_generation.as_ref().is_some_and(|generation| generation.is_lost()) {
            let old = self.device.take().expect("lost device");
            let generation = self.device_generation.take().expect("lost device generation");
            old.drain(&generation);
            self.retired.clear();
            for host in self.windows.values_mut() {
                host.invalidate_surface(true);
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            self.install_device(old.renew_default().map_err(|error| error.to_string())?);
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            if let Some(host) = self.windows.values().next() {
                let surface = host.surface();
                self.create_device(&surface)?;
            }
        }
        let (Some(device), Some(generation)) = (&self.device, &self.device_generation) else { return Ok(()) };
        for host in &self.retired {
            host.poll_gpu_completion();
        }
        if generation.pending_submissions() == 0 {
            self.retired.clear();
        }
        for host in self.windows.values_mut().filter(|host| host.can_configure(now)) {
            if host.configure(device, generation, self.app.runtime_mut())? {
                host.request_frame();
            }
        }
        Ok(())
    }

    pub(super) fn finish_frames(&mut self) -> Result<(), String> {
        let Some(generation) = &self.device_generation else { return Ok(()) };
        let mut shown = Vec::new();
        for host in self.windows.values_mut() {
            host.poll_gpu_completion();
            let Some(runtime) = self.app.runtime().window(host.id) else { continue };
            host.synchronize_completed_accessibility(runtime);
            let first = host.presented.is_none();
            if host.finish_draw(runtime, generation)? {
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
        use octara_core::model::frame_pacing::FrameBackpressure;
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
        if let Some(host) = self.windows.get(&id) {
            host.poll_gpu_completion();
            if !host.ready_for_scene_write() {
                return Ok(());
            }
        }
        if let Some(result) = self
            .app
            .runtime_mut()
            .with_host_engine_mut::<octara_pipeline::NativeEngine, _>(id, |tree, engine| engine.flush_scene_updates(tree))
            && !result.map_err(|error| error.to_string())?
        {
            return Ok(());
        }
        if let (Some(host), Some(runtime), Some(device), Some(generation)) =
            (self.windows.get_mut(&id), self.app.runtime().window(id), self.device.as_ref(), self.device_generation.as_ref())
        {
            let now = Instant::now();
            let sample =
                if self.config.manual_clock { self.app.runtime().now() } else { trigger.target().saturating_duration_since(self.started) };
            let interval = self.app.runtime().frame_interval();
            let time = DrawTime { sample, now, started: self.started, trigger, interval, trace_stages: self.config.trace_frame_stages };
            host.draw(runtime, device, generation, time)?;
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
                if let (Some(device), Some(host)) = (&self.device, self.windows.values_mut().next()) {
                    let at = self.app.runtime().now();
                    let scale = host.viewport().scale;
                    let size = host.os.physical_size().map(|axis| axis.max(1));
                    let Some(result) = self
                        .app
                        .runtime()
                        .window(host.id)
                        .and_then(|window| window.host_engine::<octara_pipeline::NativeEngine>())
                        .and_then(|engine| {
                            engine.with_gpu_scene(|projection, _| {
                                device.capture_picture(&projection.scene, size[0], size[1], scale, at.as_secs_f64())
                            })
                        })
                    else {
                        return Ok(());
                    };
                    let picture = result.map_err(|error| error.to_string())?;
                    if self.capture_writer.is_none() {
                        let setup = os.background_thread_setup().unwrap_or(|| {});
                        self.capture_writer = Some(CaptureWriter::spawn_with_thread_setup(setup).map_err(|error| error.to_string())?);
                    }
                    let output = self.capture_writer.as_ref().expect("capture writer").stage(request.path.clone(), picture, notify);
                    self.capture_stage = Some(CaptureStage::Write(output));
                }
            }
            None => {}
        }
        Ok(())
    }

    pub(super) fn stop_rendering(&mut self) {
        self.capture_stage = None;
        if let Some(writer) = self.capture_writer.take() {
            writer.shutdown();
        }
        if let (Some(device), Some(generation)) = (self.device.take(), self.device_generation.take()) {
            // GPU work must release all borrowed surfaces before the native windows are dropped.
            device.drain(&generation);
        }
        self.retired.clear();
    }
}
