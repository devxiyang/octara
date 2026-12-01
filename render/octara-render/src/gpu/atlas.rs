use super::custom::with_error_scopes_async;
use crate::glyphs::GlyphCache;
use crate::plan::atlas::{AtlasAllocator, AtlasArray, AtlasError, AtlasFamily, AtlasHandle, AtlasLimits, SampleBinding};
use crate::plan::{ArrayId, DrawSample};
use rustc_hash::FxHashMap;

/// A scene or an extension could not be recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    TextureSize { width: u32, height: u32, limit: u32 },
    TextureBudget { bytes: u64, limit: u64 },
    TextureAllocation(String),
    InstanceBufferSize { bytes: u64, limit: u64 },
    ExternalTexture(&'static str),
    SurfaceRenderer(String),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TextureSize { width, height, limit } => write!(f, "texture {width}×{height} exceeds the GPU dimension limit of {limit}"),
            Self::TextureBudget { bytes, limit } => write!(f, "scene textures need {bytes} bytes, exceeding the {limit}-byte frame budget"),
            Self::TextureAllocation(message) => write!(f, "cannot allocate scene texture: {message}"),
            Self::InstanceBufferSize { bytes, limit } => {
                write!(f, "render instances need {bytes} bytes, exceeding the GPU storage buffer limit of {limit}")
            }
            Self::ExternalTexture(message) => write!(f, "cannot use external texture: {message}"),
            Self::SurfaceRenderer(message) => write!(f, "cannot record surface: {message}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<AtlasError> for RecordError {
    fn from(error: AtlasError) -> Self {
        match error {
            AtlasError::TextureSize { width, height, limit } => Self::TextureSize { width, height, limit },
            AtlasError::TextureBudget { bytes, limit } => Self::TextureBudget { bytes, limit },
            AtlasError::UploadSource => Self::TextureAllocation(error.to_string()),
        }
    }
}

#[derive(Default)]
pub(super) struct SceneTextures {
    pub(super) atlases: Atlases,
    pub(super) glyphs: GlyphCache,
    pub(super) chunks: crate::plan::ChunkPlanCache,
    pub(super) draw_scheduler: crate::plan::DrawScheduler,
}

impl SceneTextures {
    pub(super) fn finish_frame(&mut self) {
        self.atlases.allocator.finish_frame_realtime();
        self.retire_arrays();
    }

    pub(super) fn trim_memory(&mut self, trim: &mut octara_model::memory::CacheTrim<'_>) {
        self.chunks.trim_memory(trim);
        self.atlases.allocator.trim_memory(trim);
        self.retire_arrays();
    }

    fn retire_arrays(&mut self) {
        for array in self.atlases.allocator.retired_arrays() {
            self.atlases.views.remove(&array);
        }
    }
}

#[derive(Default)]
pub(super) struct Atlases {
    pub(super) allocator: AtlasAllocator,
    views: FxHashMap<ArrayId, wgpu::TextureView>,
}

impl Atlases {
    pub(super) async fn prepare_with_handles(
        &mut self,
        device: &wgpu::Device,
        samples: &[DrawSample],
        hints: &[Option<AtlasHandle>],
    ) -> Result<(Vec<SampleBinding>, Vec<Option<AtlasHandle>>), RecordError> {
        let limits = device.limits();
        let limits = AtlasLimits { max_dimension: limits.max_texture_dimension_2d, max_layers: limits.max_texture_array_layers };
        let prepared = self.allocator.prepare_samples_with_handles(limits, samples, hints)?;
        for &array in self.allocator.new_arrays() {
            self.views.insert(array.id, create_array(device, array).await?);
        }
        Ok(prepared)
    }

    pub(super) fn view(&self, array: ArrayId) -> &wgpu::TextureView {
        &self.views[&array]
    }

    /// Queue all writes immediately before their frame's submission.
    pub(super) fn queue_uploads(&self, queue: &wgpu::Queue) {
        for upload in self.allocator.uploads() {
            let [x, y] = upload.origin;
            let [width, height] = upload.size;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: self.view(upload.array).texture(),
                    mip_level: u32::from(upload.level),
                    origin: wgpu::Origin3d { x, y, z: u32::from(upload.layer) },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.pixels[upload.offset..],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(upload.stride), rows_per_image: Some(height) },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
        }
    }
}

async fn create_array(device: &wgpu::Device, array: AtlasArray) -> Result<wgpu::TextureView, RecordError> {
    let format = match array.family {
        AtlasFamily::Mask => wgpu::TextureFormat::R8Unorm,
        AtlasFamily::GlyphOutline => wgpu::TextureFormat::Rgba8Unorm,
        AtlasFamily::Glyph | AtlasFamily::Image => wgpu::TextureFormat::Rgba8UnormSrgb,
    };
    let [width, height] = array.size;
    let (view, error) = with_error_scopes_async(device, || {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("octara scene texture array"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: array.layers },
                mip_level_count: u32::from(array.max_lod) + 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
    })
    .await;
    if let Some(error) = error {
        return Err(RecordError::TextureAllocation(error.to_string()));
    }
    Ok(view)
}
