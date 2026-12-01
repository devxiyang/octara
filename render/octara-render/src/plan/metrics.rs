use super::atlas::{AtlasAllocator, AtlasLimits, SampleBinding};
use super::batch::{Draw, rect};
use super::instances::{Globals, Instances, payload_bytes};
use super::schedule::DrawScheduler;
use super::{FramePlan, TargetInfo, plan_frame_cached};
use crate::glyphs::GlyphCache;
use octara_model::paint::FrameScene;

/// Structural work of a text frame on the device-free planner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextFrameMetrics {
    pub draw_calls: usize,
    pub uploaded_bytes: u64,
}

/// Runs the GPU frame scheduler without a device for text, geometry, and opacity layers.
/// Glyphs are retained across samples under the GPU atlas budget.
pub struct TextFramePlanner {
    target: TargetInfo,
    glyphs: GlyphCache,
    atlas: AtlasAllocator,
    scheduler: DrawScheduler,
}

impl TextFramePlanner {
    pub fn new(target: TargetInfo) -> Self {
        Self { target, glyphs: GlyphCache::default(), atlas: AtlasAllocator::default(), scheduler: DrawScheduler::default() }
    }

    /// Counts scheduled draws and logical buffer and texel uploads using the default GPU
    /// uniform alignment. Returns `None` for images, paths, custom effects, or atlas overflow.
    pub fn measure(&mut self, list: &FrameScene) -> Option<TextFrameMetrics> {
        let FramePlan { passes, requests, clips, resources, bounds, resolve_output, .. } =
            plan_frame_cached(list, self.target, None, &mut self.glyphs);
        if !resources.materials.is_empty()
            || !resources.external_textures.is_empty()
            || !requests.receipts.is_empty()
            || passes.iter().any(|pass| pass.projection.is_some())
        {
            return None;
        }

        let limits = AtlasLimits { max_dimension: self.target.max_texture_dimension.max(1), max_layers: 2 };
        let (bindings, texel_bytes) = self.atlas.measure_glyphs(limits, &resources.samples)?;
        if bindings.iter().any(|binding| !matches!(binding, SampleBinding::Glyph(_))) {
            return None;
        }

        let mut instances = Instances::default();
        let mut batches = Vec::new();
        let mut segments = Vec::new();
        for (pass, bound) in passes.iter().zip(&bounds).rev() {
            self.scheduler.schedule_bound_into(
                pass,
                rect(bound.rect()),
                &clips,
                &mut instances,
                &mut batches,
                None,
                &mut segments,
                |paint, draw, emit| {
                    let Draw::Sample(index) = *draw else { return false };
                    bindings[index].for_each_draw(&resources.samples[index], paint, emit);
                    true
                },
            );
        }
        let alignment = 256; // WebGPU's default uniform buffer offset alignment.
        let globals = size_of::<Globals>();
        let uniforms = (passes.len() - 1) * globals.next_multiple_of(alignment) + globals;
        let draw_calls = batches.len() + usize::from(resolve_output);
        let uploaded_bytes = texel_bytes + payload_bytes(&instances, uniforms, &clips.into_nodes());
        Some(TextFrameMetrics { draw_calls, uploaded_bytes })
    }
}
