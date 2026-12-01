//! Portable backdrop shaders read the painter prefix in an independent command buffer.

use super::{
    CustomPassPaint, FrameMeasurement, GpuPassKind, ShaderMaterial, TimestampFrame, checked_async, fullscreen_pipeline, working_view,
};
use crate::gpu::encode::color_pass;
use crate::plan::BackdropRegion;
use octara_model::capture::PaintFallback;
use octara_model::identity::NodeId;
use rustc_hash::FxHashMap;
use std::collections::{VecDeque, hash_map::Entry};
use wgpu::util::DeviceExt;

pub(in super::super) struct BackdropCopy<'a> {
    source: &'a wgpu::Texture,
    format: wgpu::TextureFormat,
    origin: wgpu::Origin3d,
    size: [u32; 2],
    offset: [i32; 2],
}

impl<'a> BackdropCopy<'a> {
    pub(in super::super) fn new(source: &'a wgpu::Texture, region: BackdropRegion) -> Self {
        Self {
            source,
            format: source.format(),
            origin: wgpu::Origin3d { x: region.origin[0], y: region.origin[1], z: 0 },
            size: region.size,
            offset: region.offset,
        }
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder, destination: &wgpu::Texture) {
        let [width, height] = self.size;
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { origin: self.origin, ..self.source.as_image_copy() },
            destination.as_image_copy(),
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
    }
}

/// Backdrop inputs are copied and consumed in one ordered command buffer. The borrowed input
/// cannot be used by later commands, so these exact-size descriptors can share a texture.
#[derive(Default)]
struct BackdropInputs {
    textures: VecDeque<wgpu::TextureView>,
    bytes: u64,
}

impl BackdropInputs {
    const CACHE_BYTES: u64 = 32 * 1024 * 1024;
    const CACHE_ENTRIES: usize = 8;

    fn view(&mut self, device: &wgpu::Device, copy: &BackdropCopy<'_>) -> (wgpu::TextureView, bool) {
        let [width, height] = copy.size;
        if let Some(index) = self.textures.iter().position(|view| {
            let texture = view.texture();
            texture.width() == width && texture.height() == height && texture.format() == copy.format
        }) {
            let view = self.textures.remove(index).expect("the cached backdrop index");
            self.textures.push_back(view.clone());
            return (view, true);
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("octara backdrop sample"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: copy.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        (texture.create_view(&Default::default()), false)
    }

    fn bytes(view: &wgpu::TextureView) -> Option<u64> {
        let texture = view.texture();
        let format = texture.format();
        let (bw, bh) = format.block_dimensions();
        let bpp = format.block_copy_size(Some(wgpu::TextureAspect::All))?;
        Some(u64::from(texture.width().div_ceil(bw)) * u64::from(texture.height().div_ceil(bh)) * u64::from(bpp))
    }

    fn retain_view(&mut self, view: wgpu::TextureView) {
        let Some(bytes) = Self::bytes(&view).filter(|&bytes| bytes <= Self::CACHE_BYTES) else { return };
        while self.textures.len() == Self::CACHE_ENTRIES || self.bytes + bytes > Self::CACHE_BYTES {
            let old = self.textures.pop_front().expect("oldest cached backdrop");
            self.bytes -= Self::bytes(&old).expect("cached backdrop byte size");
        }
        self.bytes += bytes;
        self.textures.push_back(view);
    }
}

#[derive(Default)]
pub(in super::super) struct Backdrops {
    inputs: BackdropInputs,
    pipelines: FxHashMap<ShaderMaterial, Option<wgpu::RenderPipeline>>,
}

impl Backdrops {
    async fn prepare(&mut self, device: &wgpu::Device, material: &ShaderMaterial, node: NodeId) -> Result<(), PaintFallback> {
        let source = material.wgsl_source().ok_or(PaintFallback::UnsupportedProgram)?;
        let pipeline = match self.pipelines.entry(material.retain()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                checked_async(device, || create_pipeline(device, source))
                    .await
                    .map_err(|error| eprintln!("Octara backdrop at {node:?}: {error}"))
                    .ok(),
            ),
        };
        pipeline.as_ref().map(|_| ()).ok_or(PaintFallback::PreparationFailed)
    }

    pub(in super::super) async fn encode(
        &mut self,
        device: &wgpu::Device,
        material: &ShaderMaterial,
        paint: &CustomPassPaint,
        target: Option<&wgpu::Texture>,
        copy: BackdropCopy<'_>,
        mut measurement: Option<&mut FrameMeasurement>,
    ) -> Result<(wgpu::TextureView, wgpu::CommandBuffer), PaintFallback> {
        let mut candidate = material;
        loop {
            match self.prepare(device, candidate, paint.source).await {
                Ok(()) => {
                    candidate.mark_patch_prepared();
                    break;
                }
                Err(error) => {
                    candidate.mark_patch_rejected();
                    candidate = candidate.previous_patch().ok_or(error)?;
                }
            }
        }
        let pipeline = self.pipelines[candidate].as_ref().expect("validated backdrop pipeline");
        let mut timestamps = measurement.as_mut().and_then(|measurement| measurement.timestamps.as_mut());
        let checkpoint = timestamps.as_deref().map(TimestampFrame::checkpoint);
        let output = checked_async(device, || {
            let (input, reused) = self.inputs.view(device, &copy);
            let view = working_view(device, target, paint.size);
            let [width, height] = paint.size;
            let [x, y] = copy.offset;
            let time = if material.uses_time() { paint.sampled_at.map_or(0.0, |time| time.as_secs_f32()) } else { 0.0 };
            let uniforms = [paint.input.params, [width as f32, height as f32, x as f32, y as f32], [time, 0.0, 0.0, 0.0]];
            let parameters = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("octara backdrop parameters"),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("octara backdrop input"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: parameters.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&input) },
                ],
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("octara backdrop") });
            TimestampFrame::commands(timestamps.as_deref_mut(), &mut encoder, GpuPassKind::BackdropCopy, |encoder, _| {
                copy.encode(encoder, input.texture());
            });
            TimestampFrame::commands(timestamps.as_deref_mut(), &mut encoder, GpuPassKind::Backdrop, |encoder, timestamps| {
                let writes = timestamps.and_then(|timestamps| timestamps.clear_pass(GpuPassKind::Backdrop));
                let mut pass = color_pass(encoder, &view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), writes);
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind, &[]);
                pass.draw(0..3, 0..1);
            });
            ((view, encoder.finish()), input, reused)
        })
        .await;
        match output {
            Ok((output, input, reused)) => {
                if !reused {
                    self.inputs.retain_view(input);
                }
                if let Some(measurement) = measurement {
                    let [width, height] = paint.size;
                    measurement.profile.canvas_pixels += u64::from(width) * u64::from(height);
                    let [width, height] = copy.size;
                    measurement.profile.backdrop_copy_pixels += u64::from(width) * u64::from(height);
                    measurement.profile.backdrop_allocations += u32::from(!reused);
                    measurement.profile.backdrop_reuses += u32::from(reused);
                    let peak = &mut measurement.profile.backdrop_cache_peak_bytes;
                    *peak = (*peak).max(self.inputs.bytes);
                }
                Ok(output)
            }
            Err(error) => {
                if let Some((timestamps, checkpoint)) = timestamps.zip(checkpoint) {
                    timestamps.discard_since(checkpoint);
                }
                eprintln!("Octara backdrop at {:?}: {error}", paint.source);
                Err(PaintFallback::EncodingFailed)
            }
        }
    }
}

fn create_pipeline(device: &wgpu::Device, source: &str) -> wgpu::RenderPipeline {
    let bind = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("octara backdrop"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(48),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("octara backdrop"),
        bind_group_layouts: &[Some(&bind)],
        immediate_size: 0,
    });
    let shader = format!("{source}\n{}", include_str!("backdrop.wgsl"));
    fullscreen_pipeline(device, "octara backdrop", &shader, Some(&layout), "octara_backdrop_fs")
}
