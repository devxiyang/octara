//! Device and surface lifecycle used by the native host.

use crate::{CapturePixels, DeviceGeneration, DrawWork, DrawnFrame, GpuError, GpuTask};
use octara_model::capture::PaintSample;
use octara_model::memory::MemoryPressure;
use octara_model::paint::FrameScene;
use octara_render::{OutputColor, RenderOptFlags};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::Arc;
use std::time::Instant;

/// Platform presentation support for the selected adapter, or for the backend before device selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BackendCapabilities {
    pub metal: bool,
}

/// Configuration for a native GPU worker.
pub struct DeviceOptions {
    pub profile: bool,
    pub thread_setup: fn(),
    pub optimizations: RenderOptFlags,
}

impl DeviceOptions {
    pub fn new(profile: bool, thread_setup: fn()) -> Self {
        Self { profile, thread_setup, optimizations: RenderOptFlags::ALL }
    }
}

/// Creates a device and its compatible native surface sessions.
pub trait GpuBackend {
    type Device: GpuDevice;
    type Surface: SurfaceSession<Device = Self::Device> + Clone;
    type RendererFactory;

    fn capabilities(&self) -> BackendCapabilities;

    /// Open a session on a native window.
    ///
    /// # Safety
    ///
    /// Both handles must be valid and remain valid until every clone of the surface and
    /// every drawable acquired from it have been released.
    unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self::Surface, String>;

    fn create_device(
        &self,
        compatible_surface: &Self::Surface,
        generation: Arc<DeviceGeneration>,
        profile: bool,
        surface_renderer: Option<&Self::RendererFactory>,
        thread_setup: fn(),
    ) -> Result<Self::Device, String>;

    /// Apply the selected passes on native backends that provide optimization controls.
    fn create_device_with_options(
        &self,
        compatible_surface: &Self::Surface,
        generation: Arc<DeviceGeneration>,
        surface_renderer: Option<&Self::RendererFactory>,
        options: DeviceOptions,
    ) -> Result<Self::Device, String> {
        self.create_device(compatible_surface, generation, options.profile, surface_renderer, options.thread_setup)
    }
}

pub type DeviceDrawnFrame<D> = DrawnFrame<Box<<D as GpuDevice>::Drawable>, <D as GpuDevice>::Presentation>;

pub trait GpuDevice: Sized {
    type Drawable: DrawableTarget + ?Sized;
    type SurfaceLease: Send + 'static;
    type Presentation: Send + 'static;

    fn capabilities(&self) -> BackendCapabilities;
    fn generation(&self) -> &Arc<DeviceGeneration>;
    /// Reclaim optional resources on the device owner at its next command boundary.
    fn set_memory_pressure(&self, pressure: MemoryPressure);
    /// Telemetry supported by the selected native renderer and device features.
    fn frame_capabilities(&self) -> octara_model::telemetry::FrameCapabilities;
    fn draw(&self, work: DrawWork<Box<Self::Drawable>>) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError>;
    /// Draws a window whose host consumes frame progress without author-paint receipts.
    fn draw_window(&self, work: DrawWork<Box<Self::Drawable>>) -> Result<GpuTask<DeviceDrawnFrame<Self>>, GpuError> {
        self.draw(work)
    }
    fn drain_surfaces(&self) -> Result<GpuTask<Self::SurfaceLease>, GpuError>;
    /// Make an accepted frame's retained output available to subsequent draws.
    fn accept_presentation(&self, presentation: Self::Presentation) -> Result<(), GpuError>;
    fn capture(&self, list: Arc<FrameScene>, scale: f32, sample: Option<PaintSample>) -> Result<GpuTask<CapturePixels>, GpuError>;

    /// Wait for the worker to release its drawables before the host drops the native windows.
    fn shutdown(self);
}

pub trait SurfaceSession {
    type Device: GpuDevice;

    /// Whether the surface can change its drawable configuration while submitted work finishes.
    fn supports_configure_without_drain(&self) -> bool {
        false
    }

    /// Reconfigure in place if the backend manages drawable allocation independently of the queue.
    fn configure_without_drain(&self, _device: &Self::Device, _size: [u32; 2], _transparent: bool) -> Option<Result<OutputColor, String>> {
        None
    }

    /// Configure the surface using the lease returned by the device's drain operation.
    fn configure(
        &self,
        device: &Self::Device,
        lease: &<Self::Device as GpuDevice>::SurfaceLease,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<OutputColor, String>;

    fn acquire(&self, color: OutputColor) -> DrawableAcquisition<<Self::Device as GpuDevice>::Drawable>;

    fn acquire_with_transaction(
        &self,
        color: OutputColor,
        _transactional: bool,
    ) -> DrawableAcquisition<<Self::Device as GpuDevice>::Drawable> {
        self.acquire(color)
    }
}

/// A drawable travels to the worker for rendering and returns to the host for frame acceptance.
pub trait DrawableTarget: Send + 'static {
    /// Complete any remaining presentation work on the host.
    fn present(self: Box<Self>) -> Result<DrawablePresent, String>;

    fn report_stages(&mut self, _tick_at: Option<Instant>, _cpu_done_at: Instant, _report: MetalFrameReport) {}

    fn suboptimal(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawablePresent {
    /// The native presenter accepted the drawable.
    Presented,
    /// The presenter rejected the drawable because the surface configuration expired.
    Reconfigure,
}

/// CPU and hardware timestamps for a frame. Hardware times use the platform media clock.
#[derive(Clone, Copy, Debug)]
pub struct MetalFrameTimestamps {
    pub tick_at: Option<Instant>,
    pub cpu_done_at: Instant,
    pub encode_done_at: Instant,
    pub clock_at: Instant,
    pub clock_media_s: f64,
    pub gpu_start_s: f64,
    pub gpu_end_s: f64,
    /// Actual display time, when the drawable reports one.
    pub presented_at_s: Option<f64>,
    /// The presented handler reported that the drawable did not reach the display.
    pub presentation_cancelled: bool,
}

impl MetalFrameTimestamps {
    pub fn display_delay(self) -> Option<std::time::Duration> {
        let presented = self.presented_at_s?;
        (self.gpu_end_s > 0.0).then_some(())?;
        std::time::Duration::try_from_secs_f64(presented - self.gpu_end_s).ok()
    }
}

/// Report CPU, GPU, and display timestamps once rendering and presentation have finished.
pub type MetalFrameReport = Box<dyn FnOnce(MetalFrameTimestamps) + Send>;

pub enum DrawableAcquisition<T: DrawableTarget + ?Sized> {
    Ready(Box<T>),
    WaitingForClock,
    Retry,
    Reconfigure,
    Lost,
    Suspended,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn metal_display_delay_requires_real_ordered_hardware_timestamps() {
        let now = Instant::now();
        let mut times = MetalFrameTimestamps {
            tick_at: None,
            cpu_done_at: now,
            encode_done_at: now,
            clock_at: now,
            clock_media_s: 1.0,
            gpu_start_s: 1.0,
            gpu_end_s: 1.125,
            presented_at_s: Some(1.25),
            presentation_cancelled: false,
        };
        assert_eq!(times.display_delay(), Some(Duration::from_millis(125)));
        times.presented_at_s = None;
        assert_eq!(times.display_delay(), None);
        times.presented_at_s = Some(1.0);
        assert_eq!(times.display_delay(), None);
        times.presented_at_s = Some(1.25);
        times.gpu_end_s = 0.0;
        assert_eq!(times.display_delay(), None);
    }
}
