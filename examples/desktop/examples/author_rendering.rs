//! Run on macOS with `cargo run -p octara-examples-desktop --example author_rendering`.

#[cfg(all(target_os = "macos", not(feature = "wgpu")))]
mod metal {
    use objc2::runtime::ProtocolObject;
    use objc2_metal::*;
    use octara::prelude::*;
    use octara::{PaintFallback, ShaderArtifact};
    use octara_host_native::ShellError;
    use octara_render_metal::{MetalPassEncoder, MetalTextureFence, external_texture_from_metal_with_fence};
    use octara_shader_macros::octara_shader;
    use std::num::NonZeroU64;

    const COLOR_RAMP: ShaderArtifact = octara_shader!(
        material,
        r#"
        fn material(input: MaterialInput) -> vec4f {
            return mix(input.params, vec4f(0.08, 0.38, 0.76, 1.0), input.uv.x);
        }
        "#
    );

    pub fn run() -> Result<(), ShellError> {
        let external = texture().map_err(ShellError)?;
        let pass = CustomPass::new(CustomPassMode::Retained).with_backend(MetalPassEncoder::new(|pass| {
            clear(pass.command_buffer, pass.target, pass.input.params.map(f64::from)).map_err(|_| PaintFallback::EncodingFailed)
        }));
        let options = octara_examples::window_options("Octara — Author Rendering", 600.0, 360.0);
        octara_host_native::run(options, move |_| {
            let art = canvas(|_, canvas| {
                canvas.fill(&Path::circle(point(65.0, 46.0), 32.0), rgb(0x58a6ff));
                canvas.stroke(&Path::circle(point(65.0, 46.0), 20.0), &Stroke::new(3.0), Color::WHITE);
            });
            let material = el().paint(ShaderMaterial::new(COLOR_RAMP), PaintInput::from([0.09, 0.52, 0.32, 1.0]));
            let custom = el().paint(pass, PaintInput::from([0.48, 0.13, 0.72, 1.0]));
            let image = image_source(ImageSource::External(external)).object_fit(ObjectFit::Cover);
            col()
                .p(20)
                .gap(16)
                .child(text("Author Rendering").text_size(24))
                .child(row().gap(12).child(tile("Vector canvas", art)).child(tile("AOT material", material)))
                .child(row().gap(12).child(tile("Native custom pass", custom)).child(tile("Fenced texture", image)))
        })
    }

    fn tile(label: &'static str, content: El) -> El {
        col().gap(6).child(text(label)).child(content.w(130).h(92).rounded(12).bg(rgb(0x202d3e)))
    }

    fn texture() -> Result<ExternalTextureHandle, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("A Metal device is required")?;
        let queue = device.newCommandQueue().ok_or("Could not create the producer queue")?;
        let command = queue.commandBuffer().ok_or("Could not create the producer command buffer")?;
        // The texture is a single level of renderable RGBA pixels.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, 96, 64, false)
        };
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let storage = device.newTextureWithDescriptor(&desc).ok_or("Could not create the external texture")?;
        let ready = MetalTextureFence::new(device.newSharedEvent().ok_or("Could not create the texture event")?, NonZeroU64::MIN);
        clear(&command, &storage, [0.75, 0.22, 0.06, 1.0])?;
        ready.encode_signal(&command);
        command.commit();
        external_texture_from_metal_with_fence(storage, ready)
    }

    fn clear(
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        [red, green, blue, alpha]: [f64; 4],
    ) -> Result<(), String> {
        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        // Metal render-pass descriptors always contain color slot zero.
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(target));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        color.setClearColor(MTLClearColor { red, green, blue, alpha });
        let encoder = command.renderCommandEncoderWithDescriptor(&pass).ok_or("Could not open the target for drawing")?;
        encoder.endEncoding();
        Ok(())
    }
}

#[cfg(all(target_os = "macos", not(feature = "wgpu")))]
fn main() -> Result<(), octara_host_native::ShellError> {
    metal::run()
}

#[cfg(not(all(target_os = "macos", not(feature = "wgpu"))))]
fn main() {
    eprintln!("This example uses the native Metal renderer on macOS.");
}
