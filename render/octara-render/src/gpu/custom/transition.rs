use super::{FrameMeasurement, GpuPassKind, TimestampFrame, checked_async, fullscreen_pipeline, working_view};
use crate::plan::PassBounds;
use octara_model::capture::PaintFallback;
use wgpu::util::DeviceExt;

pub(in super::super) struct Transition<'a> {
    pub old: TransitionImage<'a>,
    pub new: TransitionImage<'a>,
    pub progress: f32,
}

pub(in super::super) struct TransitionImage<'a> {
    pub view: &'a wgpu::TextureView,
    pub bounds: PassBounds,
    pub scale: f32,
}

#[derive(Default)]
pub(in super::super) struct Transitions {
    crossfade: Option<wgpu::RenderPipeline>,
}

impl Transitions {
    pub(in super::super) async fn encode(
        &mut self,
        device: &wgpu::Device,
        bounds: PassBounds,
        scale: f32,
        images: Transition<'_>,
        mut measurement: Option<&mut FrameMeasurement>,
    ) -> Result<(wgpu::TextureView, wgpu::CommandBuffer), PaintFallback> {
        if self.crossfade.is_none() {
            self.crossfade = Some(checked_async(device, || create_pipeline(device)).await.map_err(|error| {
                eprintln!("Octara crossfade: {error}");
                PaintFallback::PreparationFailed
            })?);
        }
        let pipeline = self.crossfade.as_ref().expect("validated crossfade pipeline");
        let mut timestamps = measurement.as_mut().and_then(|measurement| measurement.timestamps.as_mut());
        let checkpoint = timestamps.as_deref().map(TimestampFrame::checkpoint);
        let output = checked_async(device, || {
            let view = working_view(device, None, bounds.size);
            let [x, y] = bounds.origin;
            let params = |image: &TransitionImage<'_>| {
                let [x, y] = image.bounds.origin;
                [x as f32, y as f32, image.scale, 0.0]
            };
            let [old_w, old_h] = images.old.bounds.size;
            let [new_w, new_h] = images.new.bounds.size;
            let uniforms = [
                [x as f32, y as f32, scale, images.progress],
                params(&images.old),
                params(&images.new),
                [old_w as f32, old_h as f32, new_w as f32, new_h as f32],
            ];
            let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("octara crossfade parameters"),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("octara crossfade textures"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(images.old.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(images.new.view) },
                ],
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("octara crossfade") });
            let writes = timestamps.as_deref_mut().and_then(|timestamps| timestamps.pass(GpuPassKind::Transition));
            let mut pass = crate::gpu::encode::color_pass(&mut encoder, &view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), writes);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            (view, encoder.finish())
        })
        .await;
        match output {
            Ok(output) => {
                if let Some(measurement) = measurement {
                    let [width, height] = bounds.size;
                    measurement.profile.canvas_pixels += u64::from(width) * u64::from(height);
                }
                Ok(output)
            }
            Err(error) => {
                if let Some((timestamps, checkpoint)) = timestamps.zip(checkpoint) {
                    timestamps.discard_since(checkpoint);
                }
                eprintln!("Octara crossfade: {error}");
                Err(PaintFallback::EncodingFailed)
            }
        }
    }
}

fn create_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    fullscreen_pipeline(device, "octara crossfade", include_str!("transition.wgsl"), None, "fs")
}
