//! Metal lowering of the root, isolated layers, and painter-prefix effects into one frame graph.

use crate::backdrop::{BackdropFrame, Blur};
use crate::prepare::PreparedFrame;
use crate::target::SurfaceTransfer;
use octara_render::{
    RenderOptFlags,
    graph::{Access, Capacity, FrameGraph, Resource, ResourceKind, Transient, Version},
    plan::{Draw, Raster},
};

#[derive(Default)]
pub(crate) struct Arena {
    bump: Option<octara_kernel::FrameBump>,
    work: Work,
    schedule: Schedule,
}

#[derive(Default)]
pub(crate) struct Schedule {
    pub(crate) paint_order: Vec<usize>,
    pub(super) layers: Vec<Option<usize>>,
    pub(super) crossfades: Vec<Option<usize>>,
    pub(super) blur: Vec<Option<BlurSlots>>,
    pub(crate) transfer: SurfaceTransfer,
}

pub(crate) type BlurSlots = [Option<usize>; crate::backdrop::MAX_STAGES];

#[derive(Clone, Copy)]
enum Step {
    Paint(usize),
    Resolve,
    Blit,
    Other,
}

#[derive(Clone, Copy)]
enum TextureClass {
    Color,
    Filter,
}

fn transient(graph: &mut FrameGraph<'_>, [width, height]: [u32; 2], class: TextureClass) -> Version {
    graph.transient(Transient {
        kind: ResourceKind::Texture,
        class: ((class as u64) << 63) | (u64::from(width) << 32) | u64::from(height),
        bytes: u64::from(width) * u64::from(height) * 8,
    })
}

#[derive(Default)]
struct Work {
    steps: Vec<Step>,
    layers: Vec<Option<Resource>>,
    outputs: Vec<Option<Version>>,
    crossfades: Vec<Option<Resource>>,
    blur: Vec<Option<[Option<Resource>; crate::backdrop::MAX_STAGES]>>,
}

struct Lowering<'a, 'w> {
    graph: FrameGraph<'a>,
    work: &'w mut Work,
}

impl Lowering<'_, '_> {
    fn push(&mut self, step: Step) -> usize {
        let label = self.work.steps.len();
        self.work.steps.push(step);
        label
    }

    fn layer(&mut self, frame: &PreparedFrame, backdrops: &BackdropFrame, index: usize, image: Option<Version>, load: bool) {
        let prepared = &frame.passes[index];
        let transition = prepared.transition.as_ref();
        let retained = transition.is_some_and(|transition| transition.retain);
        let crossfade = transition.and_then(|transition| transition.composite.as_ref());
        let mut color = image;
        if !prepared.bounds.is_empty() {
            let mut target = image.unwrap_or_else(|| {
                if prepared.cache.is_some() || retained && crossfade.is_none() {
                    self.graph.import(Access::ColorAttachment)
                } else {
                    let layer = transient(&mut self.graph, prepared.bounds.size, TextureClass::Color);
                    self.work.layers[index] = Some(layer.resource());
                    layer
                }
            });
            let segments = prepared.segments.iter().map(Some).chain(prepared.segments.is_empty().then_some(None));
            for (segment_index, segment) in segments.enumerate() {
                let step = if segment_index == 0 { Step::Paint(index) } else { Step::Other };
                let label = self.push(step);
                let effect =
                    segment.and_then(|segment| frame.segment_batches(segment, false).next_back()).and_then(|batch| match batch.draw {
                        Draw::Backdrop(id) => Some(id),
                        _ => None,
                    });
                let side_effect = (retained && crossfade.is_none()) || effect.is_some_and(|id| backdrops.shader_copies[id]);
                let mut pass = self.graph.pass(label, side_effect);
                if segment_index > 0 || load {
                    pass.read(target, Access::ColorAttachment);
                }
                if let Some(segment) = segment {
                    for batch in frame.segment_batches(segment, false) {
                        if let Draw::Layer(child) = batch.draw
                            && let Some(output) = self.work.outputs[child]
                        {
                            pass.read(output, Access::FragmentSample);
                        }
                    }
                }
                target = pass.write(target, Access::ColorAttachment);
                if let Some(id) = effect {
                    if let Some(blur) = backdrops.work[id] {
                        target = self.filter(id, blur, target);
                    } else if backdrops.shader_copies[id] {
                        target = self.shader(target);
                    }
                }
            }
            color = Some(target);
        }
        if let Some(crossfade) = crossfade {
            let old = self.graph.import(Access::FragmentSample);
            let output = if retained {
                self.graph.import(Access::ColorAttachment)
            } else {
                let out = transient(&mut self.graph, crossfade.bounds.size, TextureClass::Color);
                self.work.crossfades[index] = Some(out.resource());
                out
            };
            // An empty incoming layer can still display its outgoing pixels.
            let label = self.push(if color.is_none() { Step::Paint(index) } else { Step::Other });
            let mut pass = self.graph.pass(label, retained);
            pass.read(old, Access::FragmentSample);
            if let Some(color) = color {
                pass.read(color, Access::FragmentSample);
            }
            color = Some(pass.write(output, Access::ColorAttachment));
        }
        self.work.outputs[index] = color;
    }

    fn filter(&mut self, id: usize, blur: Blur, target: Version) -> Version {
        let mut previous = target;
        let mut resources = [None; crate::backdrop::MAX_STAGES];
        for (index, extent) in blur.stage_extents().enumerate() {
            let image = transient(&mut self.graph, extent, TextureClass::Filter);
            resources[index] = Some(image.resource());
            let label = self.push(Step::Other);
            let mut pass = self.graph.pass(label, false);
            pass.read(previous, Access::FragmentSample);
            previous = pass.write(image, Access::ColorAttachment);
        }
        self.work.blur[id] = Some(resources);
        self.resume(target, previous)
    }

    fn shader(&mut self, target: Version) -> Version {
        let sample = self.graph.import(Access::Undefined);
        let label = self.push(Step::Other);
        let mut pass = self.graph.pass(label, true);
        pass.read(target, Access::TransferRead);
        let sample = pass.write(sample, Access::TransferWrite);
        self.resume(target, sample)
    }

    fn resume(&mut self, target: Version, sample: Version) -> Version {
        let label = self.push(Step::Other);
        let mut pass = self.graph.pass(label, false);
        pass.read(sample, Access::FragmentSample);
        pass.read(target, Access::ColorAttachment);
        pass.write(target, Access::ColorAttachment)
    }

    fn finish(
        mut self,
        opts: RenderOptFlags,
        mut root: Version,
        backing: Version,
        transfer: SurfaceTransfer,
        replay: bool,
        schedule: &mut Schedule,
    ) {
        if replay {
            let label = self.push(Step::Other);
            let mut pass = self.graph.pass(label, false);
            pass.read(root, Access::TransferRead);
            pass.read(backing, Access::TransferWrite);
            root = pass.write(backing, Access::TransferWrite);
        }
        if transfer.resolve {
            let output = self.graph.import(Access::Undefined);
            let label = self.push(Step::Resolve);
            let mut pass = self.graph.pass(label, false);
            pass.read(root, Access::FragmentSample);
            root = pass.write(output, Access::ColorAttachment);
        }
        if transfer.blit {
            let output = self.graph.import(Access::Undefined);
            let label = self.push(Step::Blit);
            let mut pass = self.graph.pass(label, false);
            pass.read(root, Access::TransferRead);
            root = pass.write(output, Access::TransferWrite);
        }
        let label = self.push(Step::Other);
        self.graph.pass(label, true).read(root, Access::Present);
        let compiled = self.graph.compile_with_optimizations(&[], opts);
        let slot = |resource: Resource| compiled.lifetime(resource).and_then(|lifetime| lifetime.slot);
        schedule.paint_order.clear();
        schedule.transfer = SurfaceTransfer::default();
        for pass in compiled.passes() {
            match self.work.steps[pass.label] {
                Step::Paint(index) => schedule.paint_order.push(index),
                Step::Resolve => schedule.transfer.resolve = true,
                Step::Blit => schedule.transfer.blit = true,
                Step::Other => {}
            }
        }
        schedule.layers.clear();
        schedule.layers.extend(self.work.layers.iter().map(|resource| resource.and_then(slot)));
        schedule.crossfades.clear();
        schedule.crossfades.extend(self.work.crossfades.iter().map(|resource| resource.and_then(slot)));
        schedule.blur.clear();
        schedule.blur.extend(self.work.blur.iter().map(|resources| resources.map(|resources| resources.map(|value| value.and_then(slot)))));
    }
}

impl Arena {
    pub(crate) fn compile(
        &mut self,
        frame: &PreparedFrame,
        backdrops: &BackdropFrame,
        raster: &Raster,
        transfer: SurfaceTransfer,
        opts: RenderOptFlags,
    ) -> &Schedule {
        let layers = frame.passes.len();
        let paint = frame.passes.iter().map(|pass| pass.segments.len().max(1)).sum::<usize>();
        let stages = backdrops.work.iter().flatten().map(|blur| blur.stage_extents().len()).sum::<usize>();
        let prefix = stages + 2 * backdrops.work.len() + 2 * backdrops.shader_copies.len();
        let capacity = Capacity {
            passes: paint + prefix + layers + 4,
            resources: 3 * layers + stages + backdrops.shader_copies.len() + 4,
            uses: 3 * (paint + prefix + layers + 4) + frame.batches.len(),
        };
        let arena = self.bump.get_or_insert_with(octara_kernel::FrameBump::new);
        capacity.reset(arena);
        self.work.steps.clear();
        self.work.steps.reserve(capacity.passes);
        reset(&mut self.work.layers, layers);
        reset(&mut self.work.outputs, layers);
        reset(&mut self.work.crossfades, layers);
        reset(&mut self.work.blur, backdrops.work.len());
        let mut lowering = Lowering { graph: FrameGraph::new(arena, capacity), work: &mut self.work };
        let backing = lowering.graph.import(Access::ColorAttachment);
        let replay = backdrops.replay.is_some();
        let root = if replay { lowering.graph.import(Access::Undefined) } else { backing };
        if !matches!(raster, Raster::Reuse) {
            for index in (0..layers).rev() {
                lowering.layer(frame, backdrops, index, (index == 0).then_some(root), index == 0 && matches!(raster, Raster::Damage(_)));
            }
        }
        let painted = lowering.work.outputs[0].unwrap_or(root);
        lowering.finish(opts, painted, backing, transfer, replay, &mut self.schedule);
        &self.schedule
    }
}

fn reset<T>(slots: &mut Vec<Option<T>>, count: usize) {
    slots.clear();
    slots.resize_with(count, || None);
}
