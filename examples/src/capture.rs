//! Offscreen readback of direct frames from the native pipeline.

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
use octara_render::pixels::dimensions;

/// Reuse one direct offscreen session across inspection requests.
pub fn provider() -> octara_inspect::driver::CaptureProvider {
    let mut session = None;
    octara_inspect::driver::CaptureProvider::new(move |frame, assets| {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            if session.is_none() {
                let context = octara_render_metal::GpuContext::system_default_frame().map_err(|error| error.to_string())?;
                session = Some(octara_render_metal::MetalFrameSession::new(context).map_err(|error| error.to_string())?);
            }
            session.as_mut().unwrap().capture(frame, assets).map_err(|error| error.to_string())
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            if session.is_none() {
                let context = octara_render_vulkan::GpuContext::headless_frame().map_err(|error| error.to_string())?;
                session = Some(octara_render_vulkan::VulkanFrameCapture::new(context).map_err(|error| error.to_string())?);
            }
            let [width, height] = frame.header.viewport_px;
            let (width, height) = dimensions((width, height), 1.0)?;
            session.as_mut().unwrap().capture(frame, assets, width, height, [0.0; 4]).map_err(|error| error.to_string())
        }
    })
}
