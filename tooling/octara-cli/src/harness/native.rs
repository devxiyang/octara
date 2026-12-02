// Compiled in the generated runner against the app's native host and inspection protocol.

use octara::{
    CaptureSource, WindowRuntime,
    prelude::{App, AppDefinition, WindowId},
};
use octara_host_native::{ShellError, ShellFrames, ShellHook, run_app_with_hook};
use octara_inspect::{
    AgentRequest, InspectHost, Inspector,
    driver::{NativePublication, PaintedCapture},
    protocol::{BuildIdentity, Capture},
    transport::unix::UnixTransport,
};
use std::{process::ExitCode, time::Duration};

pub fn run(startup: fn() -> AppDefinition, _entry: &str) -> ExitCode {
    let result = (|| {
        let socket = std::env::var_os("OCTARA_INSPECT").ok_or("OCTARA_INSPECT was not set")?;
        let digest = std::env::var("OCTARA_INSPECT_BUILD")?;
        let inspector = Inspector::default();
        #[cfg(all(debug_assertions, feature = "dev-restart"))]
        let inspector = inspector.with_repro_app(_entry);
        let bridge = Bridge {
            transport: UnixTransport::bind(&socket)?,
            inspector,
            painted: PaintedCapture::new(|scene, width, height, scale, time_s| {
                octara_gpu::capture(scene, width, height, scale, time_s).map_err(|error| error.to_string())
            }),
            build: BuildIdentity { digest, pid: std::process::id() },
            #[cfg(feature = "dev-restart")]
            shutdown: false,
        };
        run_app_with_hook(startup(), bridge)?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

struct Bridge {
    transport: UnixTransport,
    inspector: Inspector,
    painted: PaintedCapture,
    build: BuildIdentity,
    #[cfg(feature = "dev-restart")]
    shutdown: bool,
}

impl ShellHook for Bridge {
    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn trace_started(&mut self, app: &mut App, startup: octara_host_native::ShellTraceStartup<'_>) {
        self.inspector.start_native_repro(app, startup);
    }

    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn trace_mounted(&mut self, app: &mut App) {
        self.inspector.mount_native_repro(app);
    }

    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn trace_enabled(&self) -> bool {
        self.inspector.is_recording_repro()
    }

    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn before_trace(&mut self, app: &App, event: octara_host_native::ShellTraceEvent<'_>) {
        self.inspector.record_repro_host_event(app, event);
    }

    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn after_trace(&mut self, app: &App, _event: octara_host_native::ShellTraceEvent<'_>, receipt: Option<&octara::CycleReceipt>) {
        if let Some(&receipt) = receipt {
            self.inspector.record_repro_cycle(app, receipt);
        }
    }

    fn tick(&mut self, app: &mut App, frames: &ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
        let mut host = NativeObservation {
            frames,
            painted: &mut self.painted,
            #[cfg(feature = "dev-restart")]
            shutdown: &mut self.shutdown,
        };
        let inspector = &mut self.inspector;
        #[cfg(all(debug_assertions, feature = "dev-restart"))]
        inspector.check_repro_triggers(app, &mut host);
        let build = &self.build;
        self.transport
            .pump(&mut |request: AgentRequest| {
                let mut receipt = inspector.execute(app, &mut host, request);
                receipt.build = Some(build.clone());
                receipt
            })
            .map_err(|error| ShellError(error.to_string()))?;
        Ok(Some(Duration::from_millis(20)))
    }

    #[cfg(feature = "dev-restart")]
    fn shutdown_requested(&self) -> bool {
        self.shutdown && !self.transport.connections().any(|(_, writing)| writing)
    }
}

struct NativeObservation<'a> {
    frames: &'a ShellFrames<'a>,
    painted: &'a mut PaintedCapture,
    #[cfg(feature = "dev-restart")]
    shutdown: &'a mut bool,
}

impl InspectHost for NativeObservation<'_> {
    #[cfg(all(debug_assertions, feature = "dev-restart"))]
    fn supports_devtools(&self) -> bool {
        true
    }

    #[cfg(feature = "dev-restart")]
    fn supports_restart_state(&self) -> bool {
        true
    }

    #[cfg(feature = "dev-restart")]
    fn request_shutdown(&mut self) -> bool {
        *self.shutdown = true;
        true
    }

    fn presented_frame(&self, window: WindowId) -> Option<u64> {
        self.frames.presented(window).map(|frame| frame.stamp.native_rev)
    }

    fn publication(&self, window: WindowId) -> Option<NativePublication> {
        self.frames.publication(window).cloned()
    }

    fn supports_capture(&self, source: CaptureSource) -> bool {
        self.painted.supports_capture(source)
    }

    fn capture(&mut self, window: &WindowRuntime, source: CaptureSource, now: Duration) -> Result<Capture, String> {
        let publication = self.frames.publication(window.id()).ok_or("the window has no native publication")?;
        self.painted.capture(publication, source, now)
    }
}
