//! Native orchestration driven by platform events, runtime deadlines, and GPU completion.

mod activity;
mod commands;
mod frame_input;
mod input;
#[path = "os/handles.rs"]
mod native_handles;
mod preferences;
mod rendering;
mod tracing;

use self::frame_input::FrameInput;
use crate::capture_output::{CaptureOutput, CaptureWriter, StagedCapture};
#[cfg(target_os = "linux")]
use crate::os;
use crate::os::{LoopState, NativeGpuContext, OsHost, PlatformEvent, PlatformSender, ShellDriver};
use crate::window::HostWindow;
use crate::{NativeAppOptions, ShellConfig, ShellHook, trace};
use octara::module::HostLifecycleEvent;
use octara::runtime::task::WorkerPool;
use octara::runtime::{RestartState, WindowId};
use octara::{App, AppDefinition, PreparedApp};
use octara_core::model::capture::FrameReceipt;
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_render::{device::DeviceGeneration, presentation::FrameProgress};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Window state published by the native host for an observation callback.
pub struct ShellFrames<'a> {
    windows: &'a BTreeMap<WindowId, HostWindow>,
}

impl ShellFrames<'_> {
    pub fn presented(&self, window: WindowId) -> Option<FrameReceipt> {
        self.windows.get(&window)?.presented.as_ref().map(|progress| progress.receipt(None))
    }

    /// Return the latest frame for `window` whose hardware display scanout has settled.
    pub fn last_scanout(&self, window: WindowId) -> Option<FrameReceipt> {
        self.windows.get(&window)?.last_scanout()
    }
}

enum CaptureStage {
    Write(CaptureOutput<StagedCapture>),
    Publish(CaptureOutput<PathBuf>),
}

struct Shell {
    config: ShellConfig,
    definition: Option<PreparedApp>,
    #[cfg(target_os = "linux")]
    linux_launch: os::activation::Launch,
    #[cfg(target_os = "linux")]
    memory_monitor: Option<os::memory_pressure::Monitor>,
    first_frame: Option<Box<dyn FnOnce(FrameReceipt)>>,
    first_progress: Option<FrameProgress>,
    hook: Option<Box<dyn ShellHook>>,
    hook_deadline: Option<Instant>,
    app: App,
    sender: PlatformSender,
    pending_lifecycle: Vec<HostLifecycleEvent>,
    foreground: Option<bool>,
    focus_changed: bool,
    windows: BTreeMap<WindowId, HostWindow>,
    retired: Vec<HostWindow>,
    pending_windows: BTreeSet<WindowId>,
    frame_input: FrameInput,
    physical_event: bool,
    device: Option<Arc<NativeGpuContext>>,
    device_generation: Option<Arc<DeviceGeneration>>,
    generation: u64,
    mapped_frames: bool,
    started: Instant,
    frames: u64,
    capture_writer: Option<CaptureWriter>,
    capture_stage: Option<CaptureStage>,
    capture_finished: bool,
    terminating: bool,
}

impl Shell {
    fn new(definition: AppDefinition, host: &dyn OsHost, sender: PlatformSender, options: NativeAppOptions) -> Result<Self, String> {
        let NativeAppOptions { config, media_transport, hook, first_frame, .. } = options;
        let config = config.unwrap_or_else(ShellConfig::from_env);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let device = Some(rendering::apple_frame_device().map_err(|error| error.to_string())?);
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let device = None;
        let generation = u64::from(device.is_some());
        let device_generation = device.as_ref().map(|_| Self::track_device(generation, &sender));
        let supports_vibrancy = host.supports_window_vibrancy();
        let workers = if config.manual_clock { WorkerPool::inline() } else { WorkerPool::native() };
        let mut app = App::new(move |_, _| {
            let config = NativeEngineConfig { system_fonts: true, supports_window_vibrancy: supports_vibrancy, ..Default::default() };
            let engine = NativeEngine::direct(config);
            let engine = engine.with_telemetry_backend(native_frame_backend());
            Box::new(if workers.is_native() { engine.with_parallel_layout() } else { engine })
        });
        app.runtime_mut().set_worker_pool(workers);
        if !config.manual_clock {
            app.runtime_mut().set_realtime_cache_budget();
        }
        app.runtime_mut().set_media_loader(crate::media::NativeMediaLoader::new(workers, media_transport));
        app.runtime_mut().set_module_host_kind(host.module_surface_kind());
        app.runtime_mut().set_wake(Some(host.wake()));
        let mut shell = Self {
            #[cfg(target_os = "linux")]
            memory_monitor: (!config.manual_clock).then(|| os::memory_pressure::Monitor::new(Instant::now())).flatten(),
            config,
            definition: None,
            #[cfg(target_os = "linux")]
            linux_launch: os::activation::Launch::default(),
            first_frame,
            first_progress: None,
            hook: None,
            hook_deadline: None,
            app,
            sender,
            pending_lifecycle: Vec::new(),
            foreground: None,
            focus_changed: false,
            windows: BTreeMap::new(),
            retired: Vec::new(),
            pending_windows: BTreeSet::new(),
            frame_input: FrameInput::default(),
            physical_event: false,
            device,
            device_generation,
            generation,
            mapped_frames: prefer_mapped_frames(),
            started: Instant::now(),
            frames: 0,
            capture_writer: None,
            capture_stage: None,
            capture_finished: false,
            terminating: false,
        };
        shell.refresh_system_preferences(host)?;
        shell.hook = hook;
        let restart = read_restart(&shell.config)?;
        #[cfg(debug_assertions)]
        if let Some(hook) = shell.hook.as_mut() {
            hook.trace_started(
                &mut shell.app,
                crate::ShellTraceStartup { restart: restart.as_ref(), supports_window_vibrancy: supports_vibrancy },
            );
        }
        shell.definition = Some(definition.prepare(&mut shell.app, restart).map_err(|error| error.to_string())?);
        Ok(shell)
    }

    fn input_time(&self) -> Option<Duration> {
        (!self.config.manual_clock).then(|| self.started.elapsed().max(self.app.runtime().now()))
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn prefer_mapped_frames() -> bool {
    std::env::var_os("OCTARA_METAL_FRAME_STORAGE").is_none_or(|storage| storage != "ram")
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn prefer_mapped_frames() -> bool {
    std::env::var_os("OCTARA_VULKAN_FRAME_STORAGE").is_some_and(|storage| storage == "mapped")
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.stop_rendering();
    }
}

pub(crate) struct Driver {
    startup: Option<(AppDefinition, NativeAppOptions)>,
    #[cfg(target_os = "linux")]
    linux_launch: os::activation::Launch,
    shell: Option<Shell>,
}

impl Driver {
    pub(crate) fn new(definition: AppDefinition, options: NativeAppOptions) -> Self {
        Self {
            startup: Some((definition, options)),
            #[cfg(target_os = "linux")]
            linux_launch: os::activation::Launch::default(),
            shell: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_linux_launch(mut self, launch: os::activation::Launch) -> Self {
        self.linux_launch = launch;
        self
    }
}

impl ShellDriver for Driver {
    fn start(&mut self, host: &mut dyn OsHost, sender: PlatformSender) -> Result<(), String> {
        let (definition, options) = self.startup.take().ok_or("Native host started twice")?;
        let shell = Shell::new(definition, host, sender, options)?;
        #[cfg(target_os = "linux")]
        let shell = {
            let mut shell = shell;
            shell.linux_launch = std::mem::take(&mut self.linux_launch);
            if let Some(instance) = &shell.linux_launch.instance {
                instance.attach(shell.sender.clone());
            }
            shell
        };
        self.shell = Some(shell);
        Ok(())
    }

    fn event(&mut self, host: &mut dyn OsHost, event: PlatformEvent) -> Result<bool, String> {
        self.shell.as_mut().ok_or("Native host sent an event before startup")?.platform_event(host, event)
    }

    fn idle(&mut self, host: &mut dyn OsHost) -> Result<LoopState, String> {
        self.shell.as_mut().ok_or("Native host entered idle before startup")?.idle(host)
    }

    fn shutdown(&mut self, _: &mut dyn OsHost) -> Result<(), String> {
        self.shell.take().map_or(Ok(()), |mut shell| shell.shutdown())
    }
}

fn read_restart(config: &ShellConfig) -> Result<Option<RestartState>, String> {
    let Some(path) = &config.restart_state else { return Ok(None) };
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map(Some).map_err(|error| error.to_string())
}

pub(crate) fn native_frame_backend() -> octara_core::model::telemetry::FrameBackend {
    use octara_core::model::telemetry::FrameBackend;
    if cfg!(any(target_os = "macos", target_os = "ios")) { FrameBackend::NativeMetal } else { FrameBackend::NativeVulkan }
}
