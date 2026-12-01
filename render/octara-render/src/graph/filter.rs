//! Shared graph declarations for the native painter-prefix filter chain.

use super::*;

#[derive(Default)]
pub struct FilterGraph {
    arena: Option<FrameBump>,
}

pub struct FilterPlan<'a> {
    pub graph: CompiledGraph<'a>,
    prefix: Resource,
    first_target: usize,
    stages: usize,
}

impl FilterGraph {
    /// Each stage reads the previous result, then writes a discardable attachment.
    /// The final pass samples the result and resumes writing the painter prefix.
    pub fn compile(&mut self, sizes: impl ExactSizeIterator<Item = [u32; 2]>, bytes_per_pixel: u64) -> FilterPlan<'_> {
        self.compile_with_optimizations(sizes, bytes_per_pixel, false, RenderOptFlags::ALL)
    }

    /// Fold the final filter into the pass that composites onto the painter
    /// prefix. At least one preceding stage must supply a separate input image.
    pub fn compile_fused_tail(&mut self, sizes: impl ExactSizeIterator<Item = [u32; 2]>, bytes_per_pixel: u64) -> FilterPlan<'_> {
        self.compile_with_optimizations(sizes, bytes_per_pixel, true, RenderOptFlags::ALL)
    }

    pub fn compile_with_optimizations(
        &mut self,
        sizes: impl ExactSizeIterator<Item = [u32; 2]>,
        bytes_per_pixel: u64,
        fuse_tail: bool,
        optimizations: RenderOptFlags,
    ) -> FilterPlan<'_> {
        let fuse_tail = fuse_tail && optimizations.contains(RenderOptFlags::SHADER_PASS_FUSION);
        let omitted = usize::from(fuse_tail);
        assert!(sizes.len() > omitted);
        let stages = sizes.len() - omitted;
        let capacity = Capacity { passes: stages + 1, resources: stages + 1, uses: 2 * (stages + 1) };
        let arena = self.arena.get_or_insert_with(FrameBump::new);
        capacity.reset(arena);
        let mut graph = FrameGraph::new(arena, capacity);
        let prefix = graph.import(Access::ColorAttachment);
        let mut input = prefix;
        for (stage, [width, height]) in sizes.take(stages).enumerate() {
            let target = graph.transient(Transient {
                kind: ResourceKind::Texture,
                class: u64::from(width) << 32 | u64::from(height),
                bytes: u64::from(width) * u64::from(height) * bytes_per_pixel,
            });
            let mut pass = graph.pass(stage, false);
            pass.read(input, Access::FragmentSample);
            input = pass.write(target, Access::ColorAttachment);
        }
        let mut resume = graph.pass(stages, false);
        resume.read(input, Access::FragmentSample);
        resume.read(prefix, Access::ColorAttachment);
        let output = resume.write(prefix, Access::ColorAttachment);
        FilterPlan {
            graph: graph.compile_with_optimizations(&[output], optimizations),
            prefix: prefix.resource(),
            first_target: prefix.resource().index() + 1,
            stages,
        }
    }
}

impl FilterPlan<'_> {
    pub fn slot(&self, resource: Resource) -> Option<usize> {
        self.graph.lifetime(resource).and_then(|life| life.slot)
    }

    pub fn target_slot(&self, stage: usize) -> usize {
        assert!(stage < self.stages);
        self.slot(Resource(self.first_target + stage)).expect("live filter target")
    }

    pub fn input_slot(&self, stage: usize) -> Option<usize> {
        stage.checked_sub(1).map(|stage| self.target_slot(stage))
    }

    pub fn prefix(&self) -> Resource {
        self.prefix
    }
}

impl AliasSlot {
    pub fn filter_extent(&self) -> [u32; 2] {
        [(self.allocation.class >> 32) as u32, self.allocation.class as u32]
    }
}
