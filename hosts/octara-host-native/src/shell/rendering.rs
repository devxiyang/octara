use super::{CaptureStage, Shell, trace};
use crate::capture_output::CaptureWriter;
use crate::os::{NativeGpuContext, NativeSurfaceSession, OsHost, PlatformEvent, PlatformSender};
use crate::window::{DrawTime, DrawTrigger, FrameOutcome, FrameStorage, PreparedWindowFrame, SampleRequest};
use octara::runtime::WindowId;
use octara_core::model::capture::Picture;
use octara_pipeline::{NativeEngine, SampledFrame};
use octara_render::{
    device::DeviceGeneration,
    frame::{
        FrameView, FrameWriter, RamFrameWriter,
        assets::{CpuAssetResolver, DeviceAssets, FrameAssets, FrameReservation, PreparedFrameAssets},
    },
    presentation::FrameProgress,
};
use std::sync::Arc;
use std::time::Instant;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn apple_frame_device() -> Result<Arc<NativeGpuContext>, octara_render_metal::MetalError> {
    use octara_render_metal::SubmitBackend;

    match std::env::var_os("OCTARA_METAL_SUBMIT").as_deref() {
        Some(mode) if mode == "metal3" => NativeGpuContext::system_default_frame_with_backend(SubmitBackend::Metal3),
        Some(mode) if mode == "metal4" => NativeGpuContext::system_default_frame_with_backend(SubmitBackend::Metal4),
        _ => NativeGpuContext::system_default_frame(),
    }
}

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
            apple_frame_device()
        };
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let context = NativeGpuContext::for_frame_surface(surface.physical_surface());
        self.install_device(context.map_err(|error| error.to_string())?);
        Ok(())
    }

    fn install_device(&mut self, context: Arc<NativeGpuContext>) {
        self.generation = self.generation.checked_add(1).expect("device generation exhausted");
        self.device_generation = Some(Self::track_device(self.generation, &self.sender));
        let pressure = self.app.runtime().memory_pressure();
        if pressure != octara_core::model::memory::MemoryPressure::Normal {
            context.frame_assets(self.generation);
            context.set_memory_pressure(pressure);
        }
        self.device = Some(context);
    }

    pub(super) fn configure_surfaces(&mut self, now: Instant) -> Result<(), String> {
        if self.device_generation.as_ref().is_some_and(|generation| generation.is_lost()) {
            let old = self.device.take().expect("lost device");
            let generation = self.device_generation.take().expect("lost device generation");
            let successor = generation.number().checked_add(1).expect("device generation exhausted");
            old.frame_assets(generation.number()).replace_device(successor);
            old.drain(&generation);
            self.retired.clear();
            for host in self.windows.values_mut() {
                host.invalidate_surface(true);
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            self.install_device(old.renew_default_frame().map_err(|error| error.to_string())?);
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
            if host.configure(device, generation)? {
                host.request_frame();
            }
        }
        Ok(())
    }

    pub(super) fn poll_frames(&mut self) {
        let now = Instant::now();
        for host in self.windows.values_mut() {
            host.poll_frame_progress(now);
        }
        use octara_core::model::frame_pacing::FrameBackpressure;
        let congested = self.windows.values().any(|host| host.frame_backpressure().defer_background());
        self.app.runtime_mut().set_frame_backpressure(if congested { FrameBackpressure::Congested } else { FrameBackpressure::Normal });
        if self.first_progress.as_ref().is_some_and(FrameProgress::gpu_complete)
            && let Some(callback) = self.first_frame.take()
            && let Some(progress) = self.first_progress.take()
        {
            callback(progress.receipt(None));
        }
    }

    pub(super) fn tick_window(&mut self, id: WindowId, trigger: DrawTrigger) -> Result<(), String> {
        let (Some(host), Some(runtime), Some(device), Some(generation)) =
            (self.windows.get_mut(&id), self.app.runtime().window(id), self.device.as_ref(), self.device_generation.as_ref())
        else {
            return Ok(());
        };
        let layout_draw = cfg!(target_os = "ios") && matches!(trigger, DrawTrigger::ResizeEnd(_));
        #[cfg(target_os = "ios")]
        if layout_draw && !host.prepare_layout_draw(generation) {
            return Ok(());
        }
        let now = Instant::now();
        let sample =
            if self.config.manual_clock { self.app.runtime().now() } else { trigger.target().saturating_duration_since(self.started) };
        let interval = runtime.frame_interval();
        let time = DrawTime { sample, now, started: self.started, trigger, interval, trace_stages: self.config.trace_frame_stages };
        let Some(request) = host.plan_frame(runtime, generation.number(), &time) else { return Ok(()) };
        let assets = device.frame_assets(generation.number());

        let mapped_target = self.mapped_frames.then(|| MappedTarget { surface: host.surface(), device, generation });
        if !host.has_prepared(&request) {
            host.retain_prepared(None);
            if let Some(outcome) = host.poll_outlines(&assets, now, interval)? {
                debug_assert!(matches!(outcome, FrameOutcome::Waiting(registration) if registration.window == id));
                return Ok(());
            }
            loop {
                let Some(candidate) = prepare_window_frame(self.app.runtime_mut(), id, request.clone(), &assets, mapped_target.as_ref())?
                else {
                    return Ok(());
                };
                match candidate {
                    Candidate::Frame(frame) => {
                        host.retain_prepared(Some(*frame));
                        break;
                    }
                    Candidate::Outlines(missing) if layout_draw => {
                        assets.install_outlines(missing.prepare()).map_err(|error| error.to_string())?;
                    }
                    Candidate::Outlines(missing) => {
                        if let Some(outcome) = host.wait_for_outlines(missing, &assets, &self.sender, now, interval)? {
                            debug_assert!(matches!(outcome, FrameOutcome::Waiting(registration) if registration.window == id));
                            return Ok(());
                        }
                    }
                }
            }
        }

        let Some(runtime) = self.app.runtime().window(id) else { return Ok(()) };
        let first = host.presented.is_none();
        let outcome = host.submit_prepared(runtime, device, generation, &assets, time)?;
        match outcome {
            FrameOutcome::Submitted(stamp, publication) => {
                let already_reported =
                    runtime.host_engine::<NativeEngine>().and_then(NativeEngine::submitted).is_some_and(|(previous_stamp, previous)| {
                        previous_stamp.tree == stamp.tree
                            && previous_stamp.native_rev == stamp.native_rev
                            && previous.diagnostics() == publication.diagnostics()
                    });
                let diagnostics = if already_reported { Vec::new() } else { publication.diagnostics().to_vec() };
                let installed = self
                    .app
                    .runtime_mut()
                    .with_host_engine_mut::<NativeEngine, _>(id, |_, engine| engine.install_submitted(stamp, *publication));
                debug_assert_eq!(installed, Some(true));
                if installed == Some(true) {
                    for diagnostic in diagnostics {
                        self.app.runtime_mut().report_diagnostic(diagnostic);
                    }
                }
                if let Some(runtime) = self.app.runtime().window(id) {
                    host.did_install_frame(runtime);
                }
                self.frames = self.frames.checked_add(1).expect("presentation count exhausted");
                if let Some(progress) = &host.presented {
                    debug_assert_eq!(progress.stamp(), stamp);
                    if self.first_frame.is_some() && self.first_progress.is_none() {
                        self.first_progress = Some(progress.clone());
                    }
                    if self.config.trace {
                        trace::presented(host.id, progress.receipt(None));
                    }
                }
                if first {
                    if host.externally_paced() {
                        self.use_display_frames(id);
                    }
                    self.refresh_viewport(id)?;
                }
            }
            FrameOutcome::Waiting(registration) => debug_assert_eq!(registration.window, id),
            FrameOutcome::Reconfigure => host.request_frame(),
            FrameOutcome::Idle => {}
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
                if let (Some(device), Some(host)) = (&self.device, self.windows.values().next()) {
                    let at = self.app.runtime().now();
                    let Some(result) = self
                        .app
                        .runtime_mut()
                        .with_host_engine_mut::<NativeEngine, _>(host.id, |tree, engine| {
                            let viewport = engine.latest()?.viewport.clone();
                            Some((|| {
                                let scale = viewport.scale;
                                let sample = engine.sample_capture(tree, viewport, at).map_err(|error| error.to_string())?;
                                let mut writer = RamFrameWriter::new(sample.viewport_px(), scale);
                                let mut resolver = CpuAssetResolver::default();
                                sample.emit(&mut writer, &mut resolver).map_err(|error| error.to_string())?;
                                let frame = writer.finish().map_err(|error| error.to_string())?;
                                capture_direct_frame(device, frame.view(), &resolver.finish())
                            })())
                        })
                        .flatten()
                    else {
                        return Ok(());
                    };
                    let picture = result?;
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

enum Candidate {
    Frame(Box<PreparedWindowFrame>),
    Outlines(octara_render::frame::assets::OutlineRequest),
}

impl Candidate {
    fn ready(
        frame: FrameStorage,
        assets: FrameAssets,
        reservation: FrameReservation,
        sample: SampledFrame<'_>,
        request: SampleRequest,
        started: Instant,
    ) -> Self {
        let publication = sample.into_publication();
        Self::Frame(Box::new(PreparedWindowFrame { frame, assets, reservation, publication, request, prepare_time: started.elapsed() }))
    }
}

struct MappedTarget<'a> {
    surface: NativeSurfaceSession,
    device: &'a Arc<NativeGpuContext>,
    generation: &'a Arc<DeviceGeneration>,
}

fn prepare_window_frame(
    app: &mut octara::runtime::AppRuntime,
    id: WindowId,
    request: SampleRequest,
    assets: &DeviceAssets,
    mapped_target: Option<&MappedTarget<'_>>,
) -> Result<Option<Candidate>, String> {
    let start = Instant::now();
    app.with_host_engine_mut::<NativeEngine, _>(id, |tree, engine| {
        let sample = engine.sample(tree, request.viewport.clone(), request.stamp.sample.sampled_at).map_err(|error| error.to_string())?;
        let emit = |writer: &mut dyn FrameWriter| {
            let mut resolver = assets.begin().map_err(|error| error.to_string())?;
            sample.emit(writer, &mut resolver).map_err(|error| error.to_string())?;
            Ok::<_, String>(resolver.finish())
        };

        if let Some(target) = mapped_target {
            use octara_render::{frame::FrameError, presentation::GpuError};

            // Retry from the same immutable sample after the pool grows. The failed
            // attempt's reservation drops before any asset can become ready.
            for _ in 0..2 {
                let mut writer =
                    match target.surface.mapped_writer(target.device, target.generation, sample.viewport_px(), request.viewport.scale) {
                        Ok(writer) => writer,
                        Err(GpuError::Busy | GpuError::Unavailable) => break,
                        Err(error) => return Err(error.to_string()),
                    };
                let PreparedFrameAssets { assets, reservation, missing } = emit(&mut writer)?;
                let frame = writer.finish();
                if let Some(missing) = missing {
                    return Ok(Candidate::Outlines(missing));
                }
                match frame {
                    Ok(frame) => {
                        return Ok(Candidate::ready(FrameStorage::Mapped(frame), assets, reservation, sample, request, start));
                    }
                    Err(FrameError::SizeOverflow) => drop(reservation),
                    Err(error) => return Err(error.to_string()),
                }
            }
        }

        let mut writer = RamFrameWriter::new(sample.viewport_px(), request.viewport.scale);
        let PreparedFrameAssets { assets, reservation, missing } = emit(&mut writer)?;
        if let Some(missing) = missing {
            return Ok(Candidate::Outlines(missing));
        }
        let frame = writer.finish().map_err(|error| error.to_string())?;
        Ok(Candidate::ready(FrameStorage::Ram(frame), assets, reservation, sample, request, start))
    })
    .transpose()
}

fn capture_direct_frame(device: &Arc<NativeGpuContext>, view: FrameView<'_>, assets: &FrameAssets) -> Result<Picture, String> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut capture = octara_render_metal::MetalFrameSession::new(device.clone()).map_err(|error| error.to_string())?;
        capture.capture(view, assets).map_err(|error| error.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let [width, height] = view.header.viewport_px.map(|axis| (axis.ceil() as u32).max(1));
        let mut capture = octara_render_vulkan::VulkanFrameCapture::new(device.clone()).map_err(|error| error.to_string())?;
        capture.capture(view, assets, width, height, [0.0; 4]).map_err(|error| error.to_string())
    }
}
