use crate::protocol::{Capture, SoftwareCapture};
use octara::{App, AppError, runtime::WindowRuntime};
use octara_core::model::{capture::CaptureSource, identity::WindowId};
use std::time::Duration;

/// The presentation observations and capture sources supplied by an inspection host.
pub trait InspectHost {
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

    /// Report whether this Web host can install live WGSL material edits.
    fn supports_wgsl_patching(&self) -> bool {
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

    /// Capture at the application's current clock tick. Offscreen hosts may sample a fresh frame.
    fn capture_window(&mut self, app: &mut App, id: WindowId, source: CaptureSource) -> Result<Capture, String> {
        let sampled_at = app.runtime().now();
        self.capture_at(app, id, source, sampled_at)
    }

    /// Capture a specified sample time of the current committed revision.
    fn capture_at(&mut self, app: &mut App, id: WindowId, source: CaptureSource, sampled_at: Duration) -> Result<Capture, String> {
        let window = app.runtime().window(id).ok_or("the capture window is closed")?;
        self.capture(window, source, sampled_at)
    }

    /// Sample the committed window and render the supported software features.
    fn capture_software(&mut self, _app: &mut App, _id: WindowId) -> Result<SoftwareCapture, String> {
        Err("the host does not offer software capture".into())
    }

    fn capture(&mut self, _window: &WindowRuntime, _source: CaptureSource, _now: Duration) -> Result<Capture, String> {
        Err("the host does not offer this capture source".into())
    }
}

impl InspectHost for () {}
