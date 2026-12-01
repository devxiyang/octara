//! Graph lowering for the scene's isolated color attachments.

use super::*;
use crate::plan::Draw;

#[derive(Default)]
pub struct SceneGraph {
    arena: Option<FrameBump>,
}

/// Normal scene passes are generated parent first. This iterator enumerates
/// children before their parent while retaining the draw order within each pass.
impl SceneGraph {
    pub fn compile<'d, D>(
        &mut self,
        extent: &[[u32; 2]],
        max_reads: usize,
        draws: impl FnMut(usize) -> D,
        side_effect: impl FnMut(usize) -> bool,
    ) -> CompiledGraph<'_>
    where
        D: Iterator<Item = &'d Draw>,
    {
        self.compile_with_optimizations(extent, max_reads, draws, side_effect, RenderOptFlags::ALL)
    }

    pub fn compile_with_optimizations<'d, D>(
        &mut self,
        extent: &[[u32; 2]],
        max_reads: usize,
        mut draws: impl FnMut(usize) -> D,
        mut side_effect: impl FnMut(usize) -> bool,
        optimizations: RenderOptFlags,
    ) -> CompiledGraph<'_>
    where
        D: Iterator<Item = &'d Draw>,
    {
        let passes = extent.len();
        let capacity = Capacity { passes: passes + 1, resources: passes, uses: 2 * passes + max_reads };
        let arena = self.arena.get_or_insert_with(FrameBump::new);
        // One version handle per logical attachment is itself scratch.
        capacity.reset_with_extra(arena, passes * (size_of::<Version>() + size_of::<bool>()) + align_of::<Version>());
        let mut graph = FrameGraph::new(arena, capacity);
        let mut images = scratch(arena, passes);
        let mut effects = filled(arena, passes, false);
        for (index, &[width, height]) in extent.iter().enumerate() {
            let image = if index == 0 {
                graph.import(Access::ColorAttachment)
            } else {
                graph.transient(Transient {
                    kind: ResourceKind::Texture,
                    class: u64::from(width) << 32 | u64::from(height),
                    bytes: u64::from(width) * u64::from(height) * 8,
                })
            };
            push(&mut images, image);
        }
        for index in (0..passes).rev() {
            let side_effect = side_effect(index);
            effects[index] = side_effect;
            if extent[index].contains(&0) && index != 0 && !side_effect {
                continue;
            }
            let mut pass = graph.pass(index, side_effect);
            for draw in draws(index) {
                if let Draw::Layer(child) = *draw
                    && (!extent[child].contains(&0) || images[child].writer.is_some())
                {
                    pass.read(images[child], Access::FragmentSample);
                }
            }
            images[index] = pass.write(images[index], Access::ColorAttachment);
        }
        if passes != 0 {
            let mut resolve = graph.pass(passes, true);
            resolve.read(images[0], Access::FragmentSample);
            // Effectful layers may publish retained resources without a parent
            // sampling them. Keep those writes live for the frame's consumers.
            for (index, &effect) in effects.iter().enumerate().skip(1) {
                if effect {
                    resolve.read(images[index], Access::FragmentSample);
                }
            }
        }
        graph.compile_with_optimizations(&[], optimizations)
    }
}

impl CompiledGraph<'_> {
    /// Return the physical texture slot for the scene's logical pass output.
    pub fn scene_slot(&self, pass: usize) -> Option<usize> {
        self.lifetime(Resource(pass)).and_then(|lifetime| lifetime.slot)
    }
}
