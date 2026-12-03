use crate::model::diagnostics::Diagnostic;
use crate::model::identity::WindowId;
use crate::model::telemetry::{CpuTimer, FrameTelemetry};
use crate::runtime::{AppRuntime, WindowRuntime};
use std::time::Duration;

#[derive(Clone, Copy, Default)]
pub(crate) struct FrameCycleTimings {
    react: Option<Duration>,
    commit: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct WindowFrameTimings {
    ingress: Option<Duration>,
    project: Option<Duration>,
}

impl AppRuntime {
    pub fn report_native_view_mount_error(&mut self, error: &crate::model::module::ModuleError) {
        self.report_diagnostic(Diagnostic::new(&crate::model::diagnostics::codes::NATIVE_VIEW_MOUNT_FAILED, error.to_string()));
    }

    /// Attach a diagnostic produced while the host was preparing or presenting a frame.
    pub fn report_diagnostic(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        self.diagnostics.append(&mut self.world.take_diagnostics());
        std::mem::take(&mut self.diagnostics)
    }

    /// Collect telemetry for subsequent frames in current and newly opened windows.
    pub fn enable_frame_telemetry(&mut self) {
        if self.frame_telemetry_enabled {
            return;
        }
        self.frame_telemetry_enabled = true;
        for window in self.windows.values_mut() {
            window.enable_frame_telemetry();
        }
    }

    pub fn frame_telemetry_enabled(&self) -> bool {
        self.frame_telemetry_enabled
    }

    pub(crate) fn begin_frame_telemetry(&mut self) {
        if self.frame_telemetry_enabled {
            self.frame_cycle = FrameCycleTimings::default();
            for window in self.windows.values_mut() {
                window.frame_timings = WindowFrameTimings::default();
            }
        }
    }

    pub(crate) fn record_frame_ingress(&mut self, window: WindowId, elapsed: Option<Duration>) {
        if let Some(elapsed) = elapsed
            && let Some(window) = self.windows.get_mut(&window)
        {
            add_time(&mut window.frame_timings.ingress, elapsed);
        }
    }

    pub(crate) fn record_frame_react(&mut self, elapsed: Option<Duration>) {
        if let Some(elapsed) = elapsed {
            add_time(&mut self.frame_cycle.react, elapsed);
        }
    }

    pub(crate) fn record_frame_commit(&mut self, started: CpuTimer) {
        if let Some(elapsed) = started.elapsed() {
            add_time(&mut self.frame_cycle.commit, elapsed);
        }
    }
}

impl WindowRuntime {
    pub fn frame_telemetry(&self) -> Option<&FrameTelemetry> {
        self.frame_telemetry.as_ref()
    }

    pub(crate) fn enable_frame_telemetry(&mut self) {
        self.engine.enable_frame_telemetry();
        self.frame_telemetry = Some(FrameTelemetry::new(self.engine.frame_capabilities()));
    }

    pub(crate) fn record_frame_project(&mut self, started: CpuTimer) {
        if let Some(elapsed) = started.elapsed() {
            add_time(&mut self.frame_timings.project, elapsed);
        }
    }

    pub(crate) fn publish_frame_telemetry(&mut self, timings: FrameCycleTimings, publish: CpuTimer, rounds: usize) {
        if let (Some(telemetry), Some(revision)) = (&self.frame_telemetry, self.last_commit.as_ref().and_then(|commit| commit.frame)) {
            let elapsed = publish.elapsed();
            let (mut stages, mut work) = self.engine.projection_telemetry();
            stages.ingress = self.frame_timings.ingress.take();
            stages.react = timings.react;
            stages.commit = timings.commit;
            stages.project = self.frame_timings.project.take();
            stages.publish = elapsed;
            work.cycle_rounds = Some(rounds);
            work.virtual_slots = Some(self.tree.virtual_slot_residency());
            telemetry.record_projection(revision, self.observation_rev, stages, work);
        }
    }
}

fn add_time(total: &mut Option<Duration>, elapsed: Duration) {
    *total = Some(total.unwrap_or_default().saturating_add(elapsed));
}
