//! Keeps the planner's pass storage and temporary stacks on the encode owner.

use super::{AtlasValidator, plan_frame_into};
use crate::plan::*;

/// Device-independent planner storage reused between recordings.
#[derive(Default)]
pub struct PlannerScratch {
    pub(super) frame: FramePlan,
    pub(super) spare_passes: Vec<Pass>,
    pub(super) open: Vec<usize>,
    pub(super) projections: Vec<(usize, ClipState, usize)>,
    pub(super) text: projective::TextLayers,
    pub(super) native: NativeTransitions,
}

impl PlannerScratch {
    /// Rebuilds the plan in the same storage, retaining scale-specific chunk geometry.
    pub fn plan(
        &mut self,
        list: &FrameScene,
        target: TargetInfo,
        sample: Option<PaintSample>,
        glyphs: &mut GlyphCache,
        cache: &mut ChunkPlanCache,
    ) -> &mut FramePlan {
        cache.begin_frame();
        plan_frame_into(self, list, target, sample, glyphs, (Some(cache), None), true);
        &mut self.frame
    }

    /// Plans the frame while keeping packed primitive spans with live atlas bindings.
    pub fn prepare(
        &mut self,
        list: &FrameScene,
        target: TargetInfo,
        sample: Option<PaintSample>,
        glyphs: &mut GlyphCache,
        cache: &mut ChunkPlanCache,
        mut validate: impl FnMut(&[atlas::AtlasHandle]) -> bool,
    ) -> &mut FramePlan {
        cache.begin_frame();
        cache.begin_schedule();
        let validate: &mut AtlasValidator<'_> = &mut validate;
        plan_frame_into(self, list, target, sample, glyphs, (Some(cache), Some(validate)), true);
        &mut self.frame
    }

    /// Moves the current plan to an encoder that records it in several steps.
    pub fn take_plan(&mut self) -> FramePlan {
        std::mem::take(&mut self.frame)
    }

    /// Returns the encoder's storage and releases frame-specific inputs.
    pub fn recycle_plan(&mut self, plan: FramePlan) {
        self.frame = plan;
        self.clear();
    }

    /// Releases the current plan's inputs while keeping allocated storage.
    pub fn clear(&mut self) {
        self.reset(None);
    }

    pub(super) fn reset(&mut self, cache: Option<&ChunkPlanCache>) {
        let FramePlan { passes, requests, clips, resources, spatial, bounds, resolve_output, backdrop_inputs } = &mut self.frame;
        while let Some(mut pass) = passes.pop() {
            pass.paints.clear();
            pass.batches.clear();
            pass.primitives.clear();
            pass.retained.clear();
            pass.transition = None;
            self.spare_passes.push(pass);
        }
        requests.custom_passes.clear();
        requests.backdrops.clear();
        requests.skipped_transitions.clear();
        requests.receipts.clear();
        clips.clear();
        resources.samples.clear();
        resources.hints.reset(cache);
        resources.materials.clear();
        resources.external_textures.clear();
        spatial.clear();
        bounds.clear();
        *resolve_output = false;
        backdrop_inputs.clear();
        self.open.clear();
        self.projections.clear();
    }

    pub(super) fn push_pass(&mut self, pass: Pass) {
        push_pass(&mut self.frame.passes, &mut self.spare_passes, pass);
    }
}

pub(super) fn push_pass(passes: &mut Vec<Pass>, spare_passes: &mut Vec<Pass>, mut pass: Pass) {
    if let Some(spare) = spare_passes.pop() {
        pass.paints = spare.paints;
        pass.batches = spare.batches;
        pass.primitives = spare.primitives;
        pass.retained = spare.retained;
    }
    passes.push(pass);
}

#[derive(Default)]
pub(super) struct NativeTransitions {
    pub(super) blocked: FxHashSet<usize>,
    layers: Vec<Option<(usize, usize)>>,
}

impl NativeTransitions {
    pub(super) fn scan(&mut self, list: &FrameScene, scale: f32) {
        self.blocked.clear();
        self.layers.clear();
        let mut native_count = 0;
        for (index, placed) in list.placed_items_at(scale).enumerate() {
            match placed.item {
                Item::PushLayer { .. } | Item::PushTransform { .. } => self.layers.push(None),
                Item::PushTransition(_) => self.layers.push(Some((index, native_count))),
                Item::PopLayer => {
                    if let Some(Some((start, natives))) = self.layers.pop()
                        && natives != native_count
                    {
                        self.blocked.insert(start);
                    }
                }
                Item::Native { .. } => native_count += 1,
                _ => {}
            }
        }
    }
}
