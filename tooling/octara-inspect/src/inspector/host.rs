use crate::protocol::Capture;
use octara::{App, AppError, runtime::WindowRuntime};
use octara_model::{capture::CaptureSource, identity::WindowId};
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use octara_pipeline::NativePublication;
use std::time::Duration;

/// The presentation observations and capture sources supplied by an inspection host.
pub trait InspectHost {
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    fn publication(&self, _window: WindowId) -> Option<NativePublication> {
        None
    }

    fn presented_frame(&self, _window: WindowId) -> Option<u64> {
        None
    }

    fn set_picking(&mut self, _window: WindowId, _enabled: bool) {}

    fn supports_restart_state(&self) -> bool {
        false
    }

    fn supports_devtools(&self) -> bool {
        false
    }

    fn request_shutdown(&mut self) -> bool {
        false
    }

    fn advance_clock(&mut self, app: &mut App, elapsed: Duration) -> Result<(), AppError> {
        app.advance_to(app.runtime().now().saturating_add(elapsed))?;
        self.synchronize(app)
    }

    fn synchronize(&mut self, _app: &mut App) -> Result<(), AppError> {
        Ok(())
    }

    fn supports_capture(&self, _source: CaptureSource) -> bool {
        false
    }

    fn capture(&mut self, _window: &WindowRuntime, _source: CaptureSource, _now: Duration) -> Result<Capture, String> {
        Err("the host does not offer this capture source".into())
    }
}

impl InspectHost for () {}
