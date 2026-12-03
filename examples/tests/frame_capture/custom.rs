use super::visual::check_pixel;
use octara_core::model::{
    capture::Picture,
    custom::{CustomPass, CustomPassMode},
    paint::{PaintInput, PaintMount},
};
use octara_inspect::driver::PaintedCapture;
use octara_render::frame::pack_half4;
use octara_render::frame::{
    assets::{AssetResolver, CpuAssetResolver},
    *,
};

pub(super) fn render_custom(provider: &mut PaintedCapture, pass: CustomPass) -> Result<Picture, String> {
    let mut resolver = CpuAssetResolver::default();
    let mut writer = RamFrameWriter::new([40.0, 28.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let quad = |bounds, color| DrawItem::new(bounds, CLIP_ROOT, transform, packed_rgba(color), DrawPayload::Quad(QuadDraw::default()));
    writer.push_draw(quad([0.0, 0.0, 40.0, 28.0], [255, 0, 0, 255])).unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let binding = CustomPassBinding {
        program: pass.into(),
        input: PaintInput::from([0.0, 1.0, 0.0, 1.0]),
        mount: PaintMount::default(),
        rect: [9.0, 4.0, 31.0, 23.0],
        transform_id: transform,
        clip_chain_id: CLIP_ROOT,
    };
    let pass_id = resolver.resolve_custom_pass(binding).unwrap().expect("the fixture must record the authored pass");
    writer.push_pass_op(PassOp::CustomPass { pass_id }).unwrap();
    writer.push_draw(quad([19.0, 7.0, 25.0, 16.0], [0, 0, 255, 255])).unwrap();
    writer.push_pass_op(PassOp::DrawSpan(1..2)).unwrap();
    let frame = writer.finish().unwrap();
    provider.render(frame.view(), &resolver.finish())
}

pub(super) fn unsupported_custom_pass(provider: &mut PaintedCapture) {
    let result = render_custom(provider, CustomPass::new(CustomPassMode::Volatile));
    assert!(result.is_err(), "an authored pass with no backend binding cannot capture successfully");
    let mut writer = RamFrameWriter::new([8.0; 2], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 8.0, 8.0],
            CLIP_ROOT,
            transform,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Quad(QuadDraw::default()),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let image = super::visual::render(provider, writer, &Default::default());
    check_pixel(&image, 4, 4, [255; 4], 0);
}

#[cfg(target_os = "macos")]
pub(super) fn metal_compute_and_graphics(provider: &mut PaintedCapture) {
    use objc2_foundation::NSString;
    use objc2_metal::*;
    use octara_core::model::custom::CustomComputePass;
    use octara_render_metal::{MetalCustomPass, MetalCustomPassContext, MetalError};

    const SHADERS: &str = r#"
        #include <metal_stdlib>
        using namespace metal;

        kernel void initialize(texture2d<half, access::write> target [[texture(0)]],
                               uint2 pixel [[thread_position_in_grid]]) {
            if (pixel.x < target.get_width() && pixel.y < target.get_height()) {
                target.write(half4(0, 1, 0, 1), pixel);
            }
        }

        vertex float4 canvas_vertex(uint id [[vertex_id]]) {
            const float2 points[] = {float2(-1, -1), float2(3, -1), float2(-1, 3)};
            return float4(points[id], 0, 1);
        }

        fragment half4 canvas_fragment(float4 position [[position]]) {
            if (position.x >= 11.0) {
                discard_fragment();
            }
            return half4(1, 1, 0, 1);
        }
    "#;

    let backend = MetalCustomPass::new(|ctx: &mut MetalCustomPassContext<'_>| {
        assert_eq!(ctx.extent_px, [22, 19]);
        assert_eq!(ctx.binding.input.params, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(ctx.target.pixelFormat(), MTLPixelFormat::RGBA16Float);
        let library =
            ctx.device.newLibraryWithSource_options_error(&NSString::from_str(SHADERS), None).map_err(|error| error.to_string())?;
        let function = |name: &str| {
            library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| MetalError::from(format!("missing fixture shader {name}")))
        };
        let initialize = function("initialize")?;
        let compute = ctx.device.newComputePipelineStateWithFunction_error(&initialize).map_err(|error| error.to_string())?;
        let vertex = function("canvas_vertex")?;
        let fragment = function("canvas_fragment")?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // Attachment zero exists in the pipeline descriptor and matches the scoped canvas.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(ctx.target.pixelFormat());
        let graphics = ctx.device.newRenderPipelineStateWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;

        let target = ctx.target;
        let [width, height] = ctx.extent_px.map(|dimension| dimension as usize);
        ctx.compute(|encoder| {
            encoder.set_pipeline(&compute);
            encoder.set_texture(0, target);
            encoder.dispatch([width, height, 1], [4, 4, 1]);
            Ok(())
        })?;
        ctx.graphics(|encoder| {
            encoder.set_pipeline(&graphics);
            encoder.draw(3, 1);
            Ok(())
        })
    });
    let pass = CustomPass::new(CustomPassMode::Volatile).with_compute(CustomComputePass::new([6, 5, 1]).unwrap()).with_backend(backend);
    let picture = render_custom(provider, pass).unwrap();
    check_pixel(&picture, 4, 10, [255, 0, 0, 255], 0);
    check_pixel(&picture, 12, 10, [255, 255, 0, 255], 0);
    check_pixel(&picture, 28, 10, [0, 255, 0, 255], 0);
    check_pixel(&picture, 21, 10, [0, 0, 255, 255], 0);
}

fn packed_rgba([r, g, b, a]: [u8; 4]) -> octara_render::frame::PackedColor {
    octara_render::frame::pack_color(octara_core::model::theme::Color::from_rgba8(r, g, b, a))
}
