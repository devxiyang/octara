//! Headless execution using the same cycles, geometry, and hit testing as the native host.

mod capture;
mod native;

pub use capture::PaintedCapture;

use crate::{
    InspectHost, Inspector,
    protocol::{AgentReceipt, AgentRequest, Capture},
};
use native::{NativeHost, with_sampled_frame};
use octara::{
    App, AppDefinition,
    module::HostLifecycleEvent,
    runtime::{
        HostCommand, Input,
        cycle::{AppError, CycleReceipt},
    },
};
use octara_core::model::{
    ask::{PrintOutcome, ServiceError, ServiceId, ServiceOutcome},
    capture::CaptureSource,
    identity::WindowId,
    input::HostReply,
};
use octara_pipeline::{NativeEngine, NativeEngineConfig, SampledFrame};
use octara_render::frame::{FrameView, assets::FrameAssets};
use std::time::Duration;

pub struct HeadlessDriver {
    host: HeadlessHost,
    app: App,
    inspector: Inspector,
}

impl Default for HeadlessDriver {
    fn default() -> Self {
        Self::new(NativeEngineConfig::default())
    }
}

impl HeadlessDriver {
    pub fn new(config: NativeEngineConfig) -> Self {
        let host = HeadlessHost::default();
        let app = App::new(NativeHost::engine_factory(config));
        Self { app, inspector: Inspector::default(), host }
    }

    pub fn with_namespace(namespace: [u64; 2], config: NativeEngineConfig) -> Self {
        let host = HeadlessHost::default();
        let app = App::with_namespace(namespace, NativeHost::engine_factory(config));
        Self { app, inspector: Inspector::default(), host }
    }

    /// Install the application's audit rules, payload codec, or trace recorder before launch.
    pub fn with_inspector(mut self, inspector: Inspector) -> Self {
        self.inspector = inspector;
        self.inspector.attach_module_trace(&mut self.app);
        self
    }

    /// Use a persistent offscreen provider for painted capture of direct frames.
    pub fn with_capture(mut self, capture: PaintedCapture) -> Self {
        self.host.capture = Some(capture);
        self
    }

    /// Retain direct frame records in RAM for draw order and asset assertions.
    pub fn with_ram_frames(mut self) -> Self {
        self.host.native.keep_ram_frames();
        self
    }

    /// Borrow the most recent direct RAM frame and its resolved CPU assets.
    pub fn ram_frame(&self, window: WindowId) -> Option<(FrameView<'_>, &FrameAssets)> {
        self.app.runtime().window(window)?;
        self.host.native.ram_frame(window)
    }

    /// Query the committed window's CPU geometry at the current virtual clock time.
    pub fn with_sampled_frame<R>(&mut self, window: WindowId, read: impl FnOnce(&SampledFrame<'_>) -> R) -> Result<R, AppError> {
        with_sampled_frame(&mut self.app, window, read)
    }

    /// The window's current native scene and frame metadata.
    pub fn native_engine(&self, window: WindowId) -> Option<&NativeEngine> {
        self.app.runtime().window(window)?.host_engine()
    }

    pub fn launch(&mut self, definition: AppDefinition) -> Result<Vec<WindowId>, AppError> {
        let windows = definition.launch(&mut self.app, None)?;
        self.sync_native_views()?;
        Ok(windows)
    }

    pub fn app(&self) -> &App {
        &self.app
    }

    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    pub fn execute(&mut self, request: AgentRequest) -> AgentReceipt {
        self.inspector.execute(&mut self.app, &mut self.host, request)
    }

    pub fn exchange(&mut self, payload: &[u8]) -> Vec<u8> {
        self.inspector.exchange(&mut self.app, &mut self.host, payload)
    }

    pub fn dispatch(&mut self, window: WindowId, input: Input) -> Result<CycleReceipt, AppError> {
        self.inspector.record_input(&self.app, window, &input);
        let receipt = self.app.dispatch(window, input)?;
        self.sync_native_views()?;
        #[cfg(debug_assertions)]
        self.finish_repro_cycle(receipt);
        Ok(receipt)
    }

    pub fn advance_to(&mut self, time: Duration) -> Result<CycleReceipt, AppError> {
        #[cfg(debug_assertions)]
        self.inspector.record_repro_entry(crate::replay::clock_entry(&self.app, time, crate::replay::ClockMode::Settle));
        let receipt = self.app.advance_to(time)?;
        self.sync_native_views()?;
        #[cfg(debug_assertions)]
        self.finish_repro_cycle(receipt);
        Ok(receipt)
    }

    /// Drive the same lifecycle stream an actual host supplies.
    pub fn dispatch_lifecycle(&mut self, event: HostLifecycleEvent) -> Result<CycleReceipt, AppError> {
        #[cfg(debug_assertions)]
        self.inspector.record_repro_entry(crate::replay::lifecycle_entry(&self.app, &event));
        let receipt = self.app.runtime_mut().dispatch_lifecycle(event)?;
        self.sync_native_views()?;
        #[cfg(debug_assertions)]
        self.finish_repro_cycle(receipt);
        Ok(receipt)
    }

    #[cfg(debug_assertions)]
    fn finish_repro_cycle(&mut self, receipt: CycleReceipt) {
        self.inspector.record_repro_cycle(&self.app, receipt);
        self.inspector.check_repro_triggers(&mut self.app, &mut self.host);
    }

    /// Synchronize registered native views after using the application directly through `app_mut`.
    pub fn sync_native_views(&mut self) -> Result<(), AppError> {
        self.host.synchronize(&mut self.app)?;
        self.inspector.sample_live_events(&self.app, &self.host);
        Ok(())
    }

    pub fn replay(&mut self, recording: &crate::replay::Replay) -> Result<Vec<crate::replay::Step>, crate::replay::ReplayError> {
        recording.play(&mut self.app, &mut self.inspector, &mut self.host)
    }

    pub(crate) fn replay_repro_range(
        &mut self,
        recording: &crate::replay::Replay,
        range: std::ops::Range<usize>,
        cycles: &mut Vec<crate::repro::CycleRecord>,
    ) -> Result<(), crate::replay::ReplayError> {
        recording.play_range(&mut self.app, &mut self.inspector, &mut self.host, range, |at, step| {
            let receipt = match step {
                crate::replay::Step::Input(receipt) => Some(receipt),
                crate::replay::Step::Agent(receipt) => receipt.cycle,
                _ => None,
            };
            if let Some(receipt) = receipt {
                cycles.push(crate::repro::CycleRecord::new(at, receipt));
            }
        })
    }

    pub fn repro_reference(&mut self) -> Result<crate::repro::Reference, crate::repro::ReproError> {
        self.host.synchronize(&mut self.app)?;
        crate::repro::Reference::capture(&mut self.app, &mut self.host)
    }

    pub fn take_host_commands(&mut self) -> Vec<HostCommand> {
        self.app.runtime_mut().take_host_commands()
    }

    /// Complete the print request observed in [Self::take_host_commands] without a platform dialog.
    pub fn complete_print(
        &mut self,
        window: WindowId,
        id: ServiceId,
        result: Result<PrintOutcome, ServiceError>,
    ) -> Result<CycleReceipt, AppError> {
        let outcome = result.map_or_else(ServiceOutcome::Error, ServiceOutcome::Print);
        self.dispatch(window, Input::Host(HostReply::ServiceReply { id, outcome }))
    }
}

#[derive(Default)]
struct HeadlessHost {
    native: NativeHost,
    capture: Option<PaintedCapture>,
}

impl InspectHost for HeadlessHost {
    fn supports_devtools(&self) -> bool {
        cfg!(debug_assertions)
    }

    fn synchronize(&mut self, app: &mut App) -> Result<(), AppError> {
        self.native.sync(app)
    }

    fn supports_capture(&self, source: CaptureSource) -> bool {
        self.capture.is_some() && source == CaptureSource::Painted
    }

    #[cfg(feature = "software")]
    fn capture_software(&mut self, app: &mut App, window: WindowId) -> Result<crate::protocol::SoftwareCapture, String> {
        capture::capture_software(app, window)
    }

    fn capture_at(&mut self, app: &mut App, window: WindowId, source: CaptureSource, sampled_at: Duration) -> Result<Capture, String> {
        self.capture.as_mut().ok_or("the headless driver has no GPU readback provider")?.capture_at(app, window, source, sampled_at)
    }
}
