//! Optional local inspection for the example binaries, including iOS fixtures.

use octara::prelude::*;
use octara_host_native::ShellError;

pub fn run<V: IntoView>(options: WindowOptions, root: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Result<(), ShellError> {
    run_app(AppDefinition::new().window(WindowDefinition::new(options, root)))
}

pub fn run_app(app: AppDefinition) -> Result<(), ShellError> {
    run_named_app(app, None)
}

pub fn run_named_app(app: AppDefinition, _entry: Option<&str>) -> Result<(), ShellError> {
    let app = app.with_module(octara_webview::module()).with_module(octara_video::module()).with_module(octara_picker::module());
    #[cfg(unix)]
    if let Some(path) = std::env::var_os("OCTARA_INSPECT") {
        return unix::run(app, &path, _entry);
    }
    octara_host_native::run_app(app)
}

#[cfg(unix)]
mod unix {
    use super::*;
    use octara::{CaptureSource, WindowRuntime};
    use octara_host_native::{ShellFrames, ShellHook, run_app_with_hook};
    use octara_inspect::{
        AgentRequest, InspectHost, Inspector,
        driver::{NativePublication, PaintedCapture},
        protocol::{BuildIdentity, Capture},
        transport::unix::UnixTransport,
    };
    use std::time::Duration;

    pub(super) fn run(app: AppDefinition, path: &std::ffi::OsStr, _entry: Option<&str>) -> Result<(), ShellError> {
        let transport = UnixTransport::bind(path).map_err(|error| ShellError(error.to_string()))?;
        let build = std::env::var("OCTARA_INSPECT_BUILD").ok().map(|digest| BuildIdentity { digest, pid: std::process::id() });
        #[cfg(all(debug_assertions, feature = "devtools"))]
        let app = octara_devtools::DevtoolsExt::with_devtools(app, std::path::PathBuf::from(path));
        let inspector = Inspector::default();
        #[cfg(debug_assertions)]
        let inspector = if let Some(entry) = _entry { inspector.with_repro_app(entry) } else { inspector };
        let paint = PaintedCapture::new(|scene, width, height, scale, time_s| {
            octara_gpu::capture(scene, width, height, scale, time_s).map_err(|error| error.to_string())
        });
        run_app_with_hook(app, Bridge { transport, build, inspector, paint })
    }

    struct Bridge {
        transport: UnixTransport,
        build: Option<BuildIdentity>,
        inspector: Inspector,
        paint: PaintedCapture,
    }

    impl ShellHook for Bridge {
        #[cfg(debug_assertions)]
        fn trace_started(&mut self, app: &mut App, startup: octara_host_native::ShellTraceStartup<'_>) {
            self.inspector.start_native_repro(app, startup);
        }

        #[cfg(debug_assertions)]
        fn trace_mounted(&mut self, app: &mut App) {
            self.inspector.mount_native_repro(app);
        }

        #[cfg(debug_assertions)]
        fn trace_enabled(&self) -> bool {
            self.inspector.is_recording_repro()
        }

        #[cfg(debug_assertions)]
        fn before_trace(&mut self, app: &App, event: octara_host_native::ShellTraceEvent<'_>) {
            self.inspector.record_repro_host_event(app, event);
        }

        #[cfg(debug_assertions)]
        fn after_trace(&mut self, app: &App, _event: octara_host_native::ShellTraceEvent<'_>, receipt: Option<&octara::CycleReceipt>) {
            if let Some(&receipt) = receipt {
                self.inspector.record_repro_cycle(app, receipt);
            }
        }

        fn timer_slack_ms(&self) -> u64 {
            7
        }

        fn tick(&mut self, app: &mut App, frames: &ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
            let mut host = Observation { frames, paint: &mut self.paint };
            #[cfg(debug_assertions)]
            self.inspector.check_repro_triggers(app, &mut host);
            self.inspector.sample_live_events(app, &host);
            self.transport
                .pump(&mut |request: AgentRequest| {
                    let mut receipt = self.inspector.execute(app, &mut host, request);
                    receipt.build.clone_from(&self.build);
                    receipt
                })
                .map_err(|error| ShellError(error.to_string()))?;
            Ok(Some(Duration::from_millis(20)))
        }
    }

    struct Observation<'a> {
        frames: &'a ShellFrames<'a>,
        paint: &'a mut PaintedCapture,
    }

    impl InspectHost for Observation<'_> {
        fn supports_devtools(&self) -> bool {
            cfg!(debug_assertions)
        }

        fn presented_frame(&self, window: WindowId) -> Option<u64> {
            self.frames.presented(window).map(|frame| frame.stamp.native_rev)
        }

        fn publication(&self, window: WindowId) -> Option<NativePublication> {
            self.frames.publication(window).cloned()
        }

        fn supports_capture(&self, source: CaptureSource) -> bool {
            self.paint.supports_capture(source)
        }

        fn capture(&mut self, window: &WindowRuntime, source: CaptureSource, now: Duration) -> Result<Capture, String> {
            let publication = self.frames.publication(window.id()).ok_or("the window has no native publication")?;
            self.paint.capture(publication, source, now)
        }
    }
}
