// Compiled into both inspection runners. Initialize the GPU only for painted capture.
fn capture_provider() -> octara_inspect::driver::CaptureProvider {
    let mut capture = None;
    octara_inspect::driver::CaptureProvider::new(move |view, assets| {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            if capture.is_none() {
                let context = octara_render_metal::GpuContext::system_default_frame().map_err(|error| error.to_string())?;
                capture = Some(octara_render_metal::MetalFrameSession::new(context).map_err(|error| error.to_string())?);
            }
            capture.as_mut().unwrap().capture(view, assets).map_err(|error| error.to_string())
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            if capture.is_none() {
                let context = octara_render_vulkan::GpuContext::headless_frame().map_err(|error| error.to_string())?;
                capture = Some(octara_render_vulkan::VulkanFrameCapture::new(context).map_err(|error| error.to_string())?);
            }
            let [width, height] = view.header.viewport_px.map(|axis| (axis.ceil() as u32).max(1));
            capture.as_mut().unwrap().capture(view, assets, width, height, [0.0; 4]).map_err(|error| error.to_string())
        }
    })
}
