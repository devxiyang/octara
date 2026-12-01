//! Spatial coverage, scratch reuse and Dual-Kawase passes for native backdrops.

use crate::pipeline::{Pipeline, Pipelines};
use crate::prepare::PreparedFrame;
use crate::target::{Command, Device, Texture, WORKING_FORMAT, color_pass, fragment_bytes, fullscreen, texture};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_model::{backdrop::BackdropFilter, geometry::Rect};
use octara_render::plan::{BackdropRequest, ClipNode, CompositorSlot, DamageRect, Draw, FrameProfile, PassBounds, Raster, color};
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
pub(crate) struct Options {
    pub(crate) defer_work: bool,
    pub(crate) reference: bool,
    pub(crate) uncached: bool,
}

impl crate::MetalRenderer {
    /// Keeps the materialized blur stage available for exact pixel comparisons.
    #[doc(hidden)]
    pub fn use_reference_backdrops(&mut self) {
        self.resources.backdrop_options.reference = true;
    }
}

pub(crate) struct Glass {
    pub(crate) target: usize,
    pub(crate) radius: f32,
    pub(crate) params: [[f32; 4]; 3],
    rect: Rect,
    clip: Rect,
    spatial: usize,
    clips: Vec<ClipNode>,
}

impl Glass {
    pub(crate) fn new(request: &BackdropRequest, filter: BackdropFilter, clips: &[ClipNode], scale: f32) -> Self {
        let paint = request.fallback;
        let as_rect = |[x, y, w, h]: [f32; 4]| Rect::new(x, y, w, h);
        let mut ancestors = Vec::new();
        let mut head = paint.clip_head;
        while head != 0 {
            let node = clips[head as usize - 1];
            ancestors.push(node);
            head = node.parent();
        }
        let finite = |value: f32, default| if value.is_finite() { value } else { default };
        let amount = |value| finite(value, 0.0).clamp(0.0, 1.0);
        let mut tint = filter.tint.convert::<color::LinearSrgb>().components.map(|value| finite(value, 0.0));
        tint[3] = amount(tint[3]);
        let radius = filter.device_radius(scale);
        Self {
            target: request.target,
            radius,
            params: [
                tint,
                [
                    finite(filter.saturation, 1.0).max(0.0),
                    finite(filter.contrast, 1.0).max(0.0),
                    finite(filter.vibrancy, 0.0),
                    amount(filter.grain),
                ],
                [amount(filter.highlight), amount(filter.chromatic), filter.blend_mode as u8 as f32, radius],
            ],
            rect: as_rect(paint.rect),
            clip: as_rect(paint.clip),
            spatial: paint.spatial as usize,
            clips: ancestors,
        }
    }

    fn visible(&self, target: Rect, slots: &[CompositorSlot]) -> Rect {
        let mut rect = self.rect;
        if let Some(slot) = slots.get(self.spatial) {
            let offset = slot.translation();
            rect.x += offset.x;
            rect.y += offset.y;
        }
        let mut rect = inflate(rect, 0.5).intersect(&inflate(self.clip, 0.5)).intersect(&target);
        for node in &self.clips {
            rect = rect.intersect(&inflate(node.translated_bounds(slots), 0.5));
        }
        rect
    }
}

#[derive(Default)]
pub(crate) struct BackdropFrame {
    pub(crate) work: Vec<Option<Blur>>,
    pub(crate) shader_copies: Vec<bool>,
    pub(crate) replay: Option<DamageRect>,
    scopes: Vec<Option<Rect>>,
}

impl BackdropFrame {
    pub(crate) fn rebuild(&mut self, frame: &PreparedFrame, raster: &Raster, slots: &[CompositorSlot], options: Options) {
        self.work.clear();
        self.work.resize(frame.glass.len(), None);
        self.shader_copies.clear();
        self.shader_copies.resize(frame.shader_backdrops.len(), false);
        self.replay = None;
        if matches!(raster, Raster::Reuse)
            || (!frame.glass.iter().flatten().any(|glass| glass.radius > 0.0)
                && !frame.shader_backdrops.iter().flatten().any(|shader| shader.prefix_region().is_some()))
        {
            return;
        }
        let region = match raster {
            Raster::Damage(region) => Some(region),
            _ => None,
        };
        let damage = region.map(|region| region.bounds());
        self.scopes.clear();
        if let Some(rect) = damage {
            self.scopes.resize(frame.passes.len(), Some(rect.rect()));
        }
        for (target, pass) in frame.passes.iter().enumerate() {
            let bounds = pass.bounds;
            let [x, y, w, h] = bounds.rect();
            let target_rect = Rect::new(x, y, w, h);
            let mut required = self.scopes.get(target).copied().flatten();
            let mut reads_prefix = false;
            // A projected source and a transition's retained image can be sampled in
            // their entirety, independently of the final destination scissor.
            if pass.transform.is_some() || pass.transition.is_some() {
                required = None;
            }
            // Each reader can expand the area needed from earlier draws. The retained
            // root holds final pixels, so it cannot supply the halo for a painter prefix.
            for segment in pass.segments.iter().rev() {
                let Some(batch) = frame.segment_batches(segment, false).next_back() else { continue };
                let Draw::Backdrop(index) = batch.draw else { continue };
                if let Some(crop) = frame.shader_backdrops[index].as_ref().and_then(|shader| shader.prefix_region()) {
                    // Layers already rasterize in full. At the root only replay inputs
                    // needed by visible fragments, including reads from earlier effects.
                    if target != 0 || required.is_none_or(|rect| batch.visible_ranges(rect, slots, |_| {}) != 0) {
                        self.shader_copies[index] = true;
                        reads_prefix = true;
                        if target != 0 {
                            required = None;
                        } else if let Some(rect) = &mut required {
                            let [cx, cy] = crop.origin.map(|n| n as f32);
                            let [cw, ch] = crop.size.map(|n| n as f32);
                            *rect = union(*rect, Rect::new(x + cx, y + cy, cw, ch));
                        }
                    }
                    continue;
                }
                let Some(glass) = frame.glass[index].as_ref().filter(|glass| glass.radius > 0.0) else { continue };
                let visible = glass.visible(target_rect, slots);
                if visible.is_empty() || (!options.uncached && required.is_some_and(|region| region.intersect(&visible).is_empty())) {
                    continue;
                }
                let local = Rect::new(visible.x - x, visible.y - y, visible.w, visible.h);
                let crop = DamageRect::from_rect(inflate(local, glass.radius.ceil()), bounds.size);
                // The chromatic fringe filters the final blur level one pixel farther out.
                let fringe = f32::from(u8::from(glass.radius >= 2.0 && glass.params[2][1] > 0.0));
                let output = DamageRect::from_rect(inflate(local, fringe), bounds.size);
                self.work[index] = Some(Blur::new(crop, output, glass.radius - fringe, options, fringe == 0.0));
                reads_prefix = true;
                if let Some(region) = &mut required {
                    let local = crop.rect();
                    *region = union(*region, Rect::new(local.x + x, local.y + y, local.w, local.h));
                }
            }
            if target == 0
                && let Some(rect) = required
            {
                let area = DamageRect::from_rect(rect, bounds.size);
                let disjoint_damage = reads_prefix && region.is_some_and(|region| region.rectangles().len() > 1);
                self.replay = (Some(area) != damage || disjoint_damage).then_some(area);
            }
            if !self.scopes.is_empty() {
                for segment in &pass.segments {
                    for batch in frame.segment_batches(segment, false) {
                        if let Draw::Layer(child) = batch.draw {
                            self.scopes[child] = required;
                        }
                    }
                }
            }
        }
    }
}

const REACH: [f32; 4] = [0.0, 4.0, 12.0, 28.0];
// Radius is bounded to 256 device pixels. The widest filter uses six
// pyramid stages and fourteen additional passes at the coarsest level.
pub(crate) const MAX_STAGES: usize = 20;

#[derive(Clone, Copy)]
pub(crate) struct Blur {
    crop: [u32; 4],
    output: [u32; 4],
    levels: usize,
    radius: f32,
    defer_work: bool,
    fuse_tail: bool,
}

impl Blur {
    fn new(crop: DamageRect, output: DamageRect, radius: f32, options: Options, point_sampled: bool) -> Self {
        // The regular tents reach 4, 12, or 28 pixels across all alignments.
        // A narrower first-level tent reaches two pixels. Smaller radii filter
        // at pixel resolution so the reconstruction cannot enlarge their halo.
        let levels = [2.0, REACH[2], REACH[3]].into_iter().take_while(|&reach| radius >= reach).count();
        let fuse_tail = levels > 0 && point_sampled && !options.reference;
        Self { crop: crop.pixels_rect(), output: output.pixels_rect(), levels, radius, defer_work: options.defer_work, fuse_tail }
    }

    fn size(self, level: usize) -> [u32; 2] {
        if level == 0 { [self.output[2], self.output[3]] } else { [self.crop[2], self.crop[3]].map(|size| size.div_ceil(1 << level)) }
    }

    fn extra_passes(self) -> usize {
        if self.levels == 0 { 0 } else { ((self.radius - self.reach()) / self.extra_reach()).floor() as usize }
    }

    fn reach(self) -> f32 {
        if self.levels == 1 && self.radius < 4.0 { 2.0 } else { REACH[self.levels] }
    }

    fn extra_reach(self) -> f32 {
        (2 << self.levels) as f32
    }

    pub(crate) fn sampling(self) -> [f32; 4] {
        self.output.map(|n| n as f32)
    }

    pub(crate) fn stage_extents(self) -> impl ExactSizeIterator<Item = [u32; 2]> {
        let stages = self.stages();
        let count = stages.len() - usize::from(self.fuse_tail);
        stages.take(count).map(|(_, stage)| stage.size.map(|axis| axis.next_multiple_of(64)))
    }

    fn stages(self) -> impl ExactSizeIterator<Item = (Pipeline, Stage)> {
        let [x, y, w, h] = self.crop;
        let output_offset = [self.output[0] - x, self.output[1] - y];
        let mut origin = [x, y];
        let mut input_size = [w, h];
        let full_extra = self.extra_passes();
        let extra_passes = if self.defer_work { full_extra.min(4) } else { full_extra };
        let coarse_tap = 2.0 * full_extra as f32 / extra_passes.max(1) as f32;
        let count = if self.levels == 0 { 1 } else { self.levels * 2 + extra_passes };
        (0..count).map(move |index| {
            let (pipeline, size, offset, factor, tap) = if self.levels == 0 {
                (Pipeline::GlassDown, self.size(0), output_offset, 1.0, self.radius)
            } else if index < self.levels {
                let level = index + 1;
                let excess = self.radius - self.reach() - full_extra as f32 * self.extra_reach();
                let tap = if level == 1 { 0.5 + excess } else { 0.5 };
                (Pipeline::GlassDown, self.size(level), [0; 2], 2.0, tap)
            } else if index < self.levels + extra_passes {
                (Pipeline::GlassDown, input_size, [0; 2], 1.0, coarse_tap)
            } else {
                let level = count - index - 1;
                let tap = if self.levels == 1 && self.radius < 4.0 { 0.125 } else { 0.5 };
                let offset = if level == 0 { output_offset } else { [0; 2] };
                (Pipeline::GlassUp, self.size(level), offset, 0.5, tap)
            };
            let stage = Stage { origin, input_size, size, offset, factor, tap };
            origin = [0; 2];
            input_size = size;
            (pipeline, stage)
        })
    }
}

#[derive(Clone, Copy)]
struct Stage {
    origin: [u32; 2],
    input_size: [u32; 2],
    size: [u32; 2],
    offset: [u32; 2],
    factor: f32,
    tap: f32,
}

impl Stage {
    fn sampling(self) -> [[f32; 4]; 2] {
        let [x, y] = self.origin.map(|v| v as f32);
        let [w, h] = self.input_size.map(|v| v as f32);
        let [dx, dy] = self.offset.map(|v| v as f32);
        [[x, y, w, h], [self.factor, self.tap, dx, dy]]
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        self,
        command: &Command,
        pipelines: &Pipelines,
        pipeline: Pipeline,
        source: &ProtocolObject<dyn MTLTexture>,
        target: &ProtocolObject<dyn MTLTexture>,
        sync: StageSync<'_>,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let [width, height] = self.size.map(|v| v as usize);
        let encoder = color_pass(command, target, None, MTLLoadAction::DontCare, [0.0; 4])?;
        sync.wait(&encoder);
        encoder.setScissorRect(MTLScissorRect { x: 0, y: 0, width, height });
        encoder.setRenderPipelineState(pipelines.state(pipeline, WORKING_FORMAT, MTLPixelFormat::Invalid));
        fragment_bytes(&encoder, &self.sampling(), 0);
        // All targets are distinct from their source and have a tracked hazard mode.
        unsafe { encoder.setFragmentTexture_atIndex(Some(source), 0) };
        fullscreen(&encoder);
        sync.update(&encoder);
        encoder.endEncoding();
        profile.render_passes += 1;
        profile.backdrop_filter_passes += 1;
        profile.backdrop_filter_pixels += (width * height) as u64;
        Ok(())
    }
}

type Fence = ProtocolObject<dyn MTLFence>;
type Heap = Retained<ProtocolObject<dyn MTLHeap>>;

struct StageSync<'a> {
    fence: &'a Fence,
    wait: bool,
    update: bool,
}

impl StageSync<'_> {
    fn wait(&self, encoder: &crate::target::Encoder) {
        if self.wait {
            // SAFETY: A preceding encoder in this command buffer updates this fence.
            encoder.waitForFence_beforeStages(self.fence, MTLRenderStages::Fragment);
        }
    }

    fn update(&self, encoder: &crate::target::Encoder) {
        if self.update {
            // SAFETY: The graph gives the next encoder a dependency on these writes.
            encoder.updateFence_afterStages(self.fence, MTLRenderStages::Fragment);
        }
    }
}

struct Scratch {
    heap: Heap,
    texture: Texture,
    used: bool,
}

impl Scratch {
    fn new(device: &Device, [width, height]: [u32; 2]) -> Result<Self, String> {
        // SAFETY: Graph targets are nonempty and within the source attachment's extent,
        // rounded to the allocation granularity.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                WORKING_FORMAT,
                width as usize,
                height as usize,
                false,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let requirements = device.heapTextureSizeAndAlignWithDescriptor(&descriptor);
        let heap_descriptor = MTLHeapDescriptor::new();
        heap_descriptor.setStorageMode(MTLStorageMode::Private);
        heap_descriptor.setHazardTrackingMode(MTLHazardTrackingMode::Tracked);
        heap_descriptor.setSize(requirements.size.next_multiple_of(requirements.align));
        let heap = device.newHeapWithDescriptor(&heap_descriptor).ok_or("Could not allocate backdrop scratch heap")?;
        let texture = heap.newTextureWithDescriptor(&descriptor).ok_or("Could not allocate backdrop scratch slot")?;
        Ok(Self { heap, texture, used: true })
    }
}

#[derive(Default)]
pub(crate) struct BlurTargets {
    slots: HashMap<usize, Scratch>,
    replay: Option<Texture>,
    fence: Option<Retained<Fence>>,
    allocations_changed: bool,
}

#[derive(Default)]
pub(crate) struct PreparedBlurTargets {
    chains: Vec<Option<BlurChain>>,
    replay: Option<Texture>,
    fence: Option<Retained<Fence>>,
}

struct BlurChain {
    targets: [Option<Texture>; MAX_STAGES],
    wait: [bool; MAX_STAGES],
    update: [bool; MAX_STAGES],
    output: usize,
    composite_wait: bool,
    fused_tail: Option<Stage>,
}

impl BlurTargets {
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        frame: &BackdropFrame,
        bounds: PassBounds,
        format: MTLPixelFormat,
        slots: &[Option<crate::encode::graph::BlurSlots>],
    ) -> Result<PreparedBlurTargets, String> {
        let mut chains = Vec::with_capacity(frame.work.len());
        for slot in self.slots.values_mut() {
            slot.used = false;
        }
        for (blur, slots) in frame.work.iter().zip(slots) {
            let Some((blur, slots)) = blur.zip(*slots).filter(|(_, slots)| slots[0].is_some()) else {
                chains.push(None);
                continue;
            };
            if self.fence.is_none() {
                self.fence = Some(device.newFence().ok_or("Could not allocate backdrop graph fence")?);
            }
            let sizes = blur.stage_extents();
            let output = sizes.len() - 1;
            let mut chain = BlurChain {
                targets: std::array::from_fn(|_| None),
                wait: [false; MAX_STAGES],
                update: [false; MAX_STAGES],
                output,
                composite_wait: true,
                fused_tail: blur.fuse_tail.then(|| blur.stages().last().expect("final upsample").1),
            };
            for (stage, (extent, slot)) in sizes.zip(slots).enumerate() {
                let slot = slot.expect("live blur stage");
                let scratch = match self.slots.entry(slot) {
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        let scratch = entry.get_mut();
                        if [scratch.texture.width(), scratch.texture.height()] != extent.map(|axis| axis as usize) {
                            *scratch = Scratch::new(device, extent)?;
                            self.allocations_changed = true;
                        }
                        entry.into_mut()
                    }
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        self.allocations_changed = true;
                        entry.insert(Scratch::new(device, extent)?)
                    }
                };
                scratch.used = true;
                chain.targets[stage] = Some(scratch.texture.clone());
                // The producer chain orders earlier uses of aliased slots. Metal
                // tracks reads of the painter prefix and uses between chains.
                chain.wait[stage] = stage > 0;
                chain.update[stage] = true;
            }
            chains.push(Some(chain));
        }
        let previous = self.slots.len();
        self.slots.retain(|_, slot| slot.used);
        self.allocations_changed |= self.slots.len() != previous;
        if self.replay.as_ref().is_some_and(|texture| {
            texture.width() != bounds.size[0] as usize || texture.height() != bounds.size[1] as usize || texture.pixelFormat() != format
        }) {
            self.replay = None;
            self.allocations_changed = true;
        }
        if frame.replay.is_some() && self.replay.is_none() {
            self.replay = Some(texture(device, bounds.size, format, MTLStorageMode::Private, true)?);
            self.allocations_changed = true;
        }
        Ok(PreparedBlurTargets { chains, replay: frame.replay.and(self.replay.clone()), fence: self.fence.clone() })
    }

    pub(crate) fn allocations(&self) -> impl Iterator<Item = &crate::residency::Allocation> {
        self.slots
            .values()
            .map(|slot| ProtocolObject::from_ref(&*slot.heap))
            .chain(self.replay.iter().map(|texture| ProtocolObject::from_ref(&**texture)))
    }

    pub(crate) fn clear(&mut self) {
        let changed = self.allocations_changed || !self.slots.is_empty() || self.replay.is_some();
        *self = Self::default();
        self.allocations_changed = changed;
    }

    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed)
    }
}

impl PreparedBlurTargets {
    pub(crate) fn replay(&self) -> Option<&ProtocolObject<dyn MTLTexture>> {
        self.replay.as_deref()
    }

    pub(crate) fn fused(&self, index: usize) -> bool {
        self.chains[index].as_ref().is_some_and(|chain| chain.fused_tail.is_some())
    }

    pub(crate) fn bind_output(&self, index: usize, encoder: &crate::target::Encoder, blur: Blur) {
        let chain = self.chain(index);
        let texture = chain.targets[chain.output].as_deref().expect("graph output");
        fragment_bytes(encoder, &blur.sampling(), 12);
        if let Some(stage) = chain.fused_tail {
            fragment_bytes(encoder, &stage.sampling(), 13);
        }
        // SAFETY: The graph output is retained and synchronized before sampling.
        unsafe { encoder.setFragmentTexture_atIndex(Some(texture), 0) };
    }

    pub(crate) fn wait_for_output(&self, index: usize, encoder: &crate::target::Encoder) {
        let sync = StageSync { fence: self.fence(), wait: self.chain(index).composite_wait, update: false };
        sync.wait(encoder);
    }

    pub(crate) fn encode<'a>(
        &'a self,
        index: usize,
        blur: Blur,
        command: &Command,
        pipelines: &Pipelines,
        mut source: &'a ProtocolObject<dyn MTLTexture>,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let chain = self.chain(index);
        for (index, (pipeline, stage)) in blur.stages().take(chain.output + 1).enumerate() {
            let target = chain.targets[index].as_deref().expect("graph target");
            let sync = StageSync { fence: self.fence(), wait: chain.wait[index], update: chain.update[index] };
            stage.encode(command, pipelines, pipeline, source, target, sync, profile)?;
            source = target;
        }
        Ok(())
    }

    fn chain(&self, index: usize) -> &BlurChain {
        self.chains[index].as_ref().expect("prepared backdrop graph")
    }

    fn fence(&self) -> &Fence {
        self.fence.as_deref().expect("prepared backdrop fence")
    }
}

pub(crate) fn copy_replay(
    command: &Command,
    source: &ProtocolObject<dyn MTLTexture>,
    target: &ProtocolObject<dyn MTLTexture>,
    rect: DamageRect,
    profile: &mut FrameProfile,
) -> Result<(), String> {
    let [x, y, width, height] = rect.pixels_rect();
    copy_region(command, source, target, [x, y], [width, height], [x, y], profile)
}

pub(crate) fn copy_region(
    command: &Command,
    source: &ProtocolObject<dyn MTLTexture>,
    target: &ProtocolObject<dyn MTLTexture>,
    source_origin: [u32; 2],
    size: [u32; 2],
    target_origin: [u32; 2],
    profile: &mut FrameProfile,
) -> Result<(), String> {
    let origin = |[x, y]: [u32; 2]| MTLOrigin { x: x as usize, y: y as usize, z: 0 };
    let [width, height] = size.map(|n| n as usize);
    let size = MTLSize { width, height, depth: 1 };
    let encoder = command.blitCommandEncoder().ok_or("Could not begin the Metal backdrop copy")?;
    // The two textures have matching formats and the planned copy fits both extents.
    unsafe {
        encoder
            .copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                source,
                0,
                0,
                origin(source_origin),
                size,
                target,
                0,
                0,
                origin(target_origin),
            );
    }
    encoder.endEncoding();
    profile.backdrop_copy_pixels += (width * height) as u64;
    Ok(())
}

fn inflate(rect: Rect, padding: f32) -> Rect {
    Rect::new(rect.x - padding, rect.y - padding, rect.w + 2.0 * padding, rect.h + 2.0 * padding)
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}
