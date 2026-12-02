//! Device and surface lifecycle used by the native host.

use crate::{DeviceGeneration, DrawnFrame, FrameParameters, GpuError};
use octara_model::capture::Picture;
use octara_model::memory::MemoryPressure;
use octara_render::{
    GpuScene, OutputColor,
    abi::{GpuFrameFeedback, WorldSpatial},
    curves::{GlyphBatch, GlyphBatchRequest},
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Creates a device and its compatible native surface sessions.
pub trait GpuBackend {
    type Device: GpuDevice;
    type Surface: SurfaceSession<Device = Self::Device> + Clone;

    /// Open a session on a native window.
    ///
    /// # Safety
    ///
    /// Both handles must remain valid while referenced by the surface and its drawables.
    unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self::Surface, String>;

    fn create_device(&self, compatible_surface: &Self::Surface, generation: Arc<DeviceGeneration>) -> Result<Self::Device, String>;
}

pub type DeviceDrawnFrame<D> = DrawnFrame<<D as GpuDevice>::Drawable>;

pub trait GpuDevice: Sized {
    type Drawable: DrawableTarget;

    fn generation(&self) -> &Arc<DeviceGeneration>;
    fn set_memory_pressure(&self, _pressure: MemoryPressure) {}
    fn install_glyph_batch(&self, _batch: GlyphBatch) -> Result<(), GpuError> {
        Err(GpuError::Encode("the backend did not register an outline batch installer".into()))
    }
    fn frame_capabilities(&self) -> octara_model::telemetry::FrameCapabilities;
    fn draw(&self, target: Self::Drawable, scene: &GpuScene, parameters: FrameParameters) -> Result<DeviceDrawnFrame<Self>, GpuError>;
    fn capture(&self, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError>;

    /// Retire commands before releasing native surfaces.
    fn shutdown(self);
}

/// A scoped borrow of the latest completed world geometry on the owning thread.
pub type SpatialReader = Box<dyn Fn(&mut dyn FnMut(u64, &[WorldSpatial]))>;

pub trait SurfaceSession {
    type Device: GpuDevice;

    fn missing_glyphs(&self, _device: &Self::Device, _scene: &GpuScene) -> Result<Option<GlyphBatchRequest>, GpuError> {
        Ok(None)
    }

    /// Configure the current physical extent. `None` means the native surface is still resizing.
    fn configure(&self, device: &Self::Device, size: [u32; 2], transparent: bool) -> Result<Option<OutputColor>, String>;

    fn set_window_active(&self, _active: bool) {}
    fn set_surface_memory_pressure(&self, _pressure: MemoryPressure) {}

    fn spatial_reader(&self) -> SpatialReader;

    fn with_completed_spatial<R>(&self, read: impl FnOnce(u64, &[WorldSpatial], GpuFrameFeedback) -> R) -> Option<R>;

    /// Observe completion of commands submitted from this surface, without waiting on the GPU.
    fn poll_completion(&self) {}

    fn acquire(&self, color: OutputColor) -> DrawableAcquisition<<Self::Device as GpuDevice>::Drawable>;

    fn acquire_with_transaction(
        &self,
        color: OutputColor,
        _transactional: bool,
    ) -> DrawableAcquisition<<Self::Device as GpuDevice>::Drawable> {
        self.acquire(color)
    }
}

/// A drawable stays on the window thread from acquisition through command submission.
pub trait DrawableTarget: 'static {
    /// Complete any remaining presentation work on the host.
    fn present(self) -> Result<DrawablePresent, String>;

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

pub enum DrawableAcquisition<T: DrawableTarget> {
    Ready(T),
    WaitingForClock,
    Retry,
    RetryAfter(Duration),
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
