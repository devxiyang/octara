use super::*;

const CAPTURE_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

pub fn capture(context: Arc<GpuContext>, scene: &GpuScene, width: u32, height: u32, scale: f32) -> Result<Readback, VulkanError> {
    capture_frame(context, scene, width, height, FrameParameters { scale_factor: scale, ..FrameParameters::default() })
}

pub fn capture_frame(
    context: Arc<GpuContext>,
    scene: &GpuScene,
    width: u32,
    height: u32,
    parameters: FrameParameters,
) -> Result<Readback, VulkanError> {
    let max = context.device.limits.max_image_dimension2_d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(VulkanError::Invalid("the Vulkan capture extent is outside the device limit"));
    }
    let bytes = octara_render::pixels::count(width, height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(VulkanError::Invalid("the Vulkan capture byte size overflows"))?;
    let extent = vk::Extent2D { width, height };
    let image = Image::new(
        &context.device,
        extent,
        CAPTURE_FORMAT,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        vk::ImageAspectFlags::COLOR,
    )?;
    let buffer = Buffer::new(&context.device, bytes as u64, vk::BufferUsageFlags::TRANSFER_DST, true)?;
    let mut window = WindowGpuState::new(context.clone())?;
    if let Some(request) = window.missing_glyphs(scene) {
        context.install_glyph_batch(request.prepare())?;
    }
    window.update_scene(scene)?;
    let result = window.encode(
        Target { image: image.raw, view: image.view, extent, format: CAPTURE_FORMAT, acquire: None, copy: Some(&buffer) },
        parameters,
    )?;
    result.completion.wait()?;
    // SAFETY: The timeline confirms completion of the image-to-buffer copy.
    let mut rgba = unsafe { buffer.read::<u8>(bytes) }.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha != 255 {
            for component in &mut pixel[..3] {
                let value = f32::from(*component) / 255.0;
                let linear = if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) };
                let straight = (linear * 255.0 / f32::from(alpha)).min(1.0);
                let srgb = if straight <= 0.0031308 { straight * 12.92 } else { 1.055 * straight.powf(1.0 / 2.4) - 0.055 };
                *component = (srgb * 255.0).round() as u8;
            }
        }
    }
    let (_, spatial, feedback) = window.completed_spatial().ok_or(VulkanError::Invalid("the Vulkan capture has no completed feedback"))?;
    let prefix_offsets = (0..scene.prefix_lists.len()).filter_map(|i| window.completed_prefix_offsets(i).map(<[f32]>::to_vec)).collect();
    // SAFETY: Completion above covers the paragraph writes as well as the pixel copy.
    let paragraph_heights = unsafe { window.scene.paragraph_heights() };
    Ok(Readback { width, height, rgba, feedback, world_spatial: spatial.to_vec(), prefix_offsets, paragraph_heights })
}
