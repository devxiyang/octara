//! Device capabilities and rendering policy for the Vulkan encoder.

use super::*;

impl Encoder {
    pub(crate) fn new(device: &Arc<Device>, optimizations: RenderOptFlags) -> Result<Self, String> {
        let bindless = optimizations.contains(RenderOptFlags::BINDLESS_COMPACTION);
        let max_textures = if bindless { device.capabilities().bindless_textures } else { 0 };
        let pipelines = Pipelines::new(device.clone(), max_textures)?;
        let textures = pipelines.texture_set_layout().map(|layout| bindless::Table::new(device, layout)).transpose()?;
        Ok(Self {
            device: device.clone(),
            descriptors: Descriptors::new(device.clone()),
            textures,
            pipelines,
            compaction: bindless.then(|| crate::pipeline::compaction::Compaction::new(device)).flatten(),
            atlas: Atlases::with_texture_limit(max_textures),
            atlas_handles: Vec::new(),
            glyphs: GlyphCache::with_optimizations(optimizations),
            chunks: octara_render::plan::ChunkPlanCache::default(),
            chunk_pool: ChunkPool::default(),
            planner: PlannerScratch::default(),
            geometry: Geometry::default(),
            layer_plan: LayerPlan::default(),
            spare_layers: Vec::new(),
            draw_scheduler: DrawScheduler::with_optimizations(device.mesh.is_some(), optimizations),
            windows: HashMap::new(),
            canvases: Cache::default(),
            backdrops: Backdrops::default(),
            blur: blur::Blur::with_optimizations(optimizations),
            optimizations,
        })
    }

    pub(crate) fn forget_surface(&mut self, id: u64) {
        self.windows.remove(&id);
    }

    pub(crate) fn accept_presentation(&mut self, changes: BackdropChanges, sample: Option<PaintSample>) {
        self.backdrops.accept(changes, sample);
    }

    pub(crate) fn set_backpressure(&mut self, pressure: octara_model::frame_pacing::FrameBackpressure) {
        self.blur.defer_work = self.optimizations.contains(RenderOptFlags::ADAPTIVE_PACING) && pressure.defer_background();
    }

    pub(crate) fn trim_memory(&mut self, pressure: MemoryPressure) {
        let mut trim = CacheTrim::new(pressure, true);
        self.chunks.trim_memory(&mut trim);
        self.chunk_pool.collect(pressure == MemoryPressure::Critical);
        self.atlas.trim_memory(&mut trim);
        self.canvases.trim(pressure);
        self.backdrops.trim(pressure);
        self.blur.trim_memory(pressure);
        if pressure == MemoryPressure::Critical {
            for window in self.windows.values_mut() {
                window.trim_working();
            }
        }
    }
}
