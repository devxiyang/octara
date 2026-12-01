//! Painter-prefix filtering with a reusable Dual-Kawase pyramid per frame slice.

mod pipeline;

use crate::{
    Device, Texture,
    pipeline::Pipelines,
    ring::Frame,
    texture::{Access, barrier},
    vk,
};
use octara_kernel::ScanRect;
use octara_model::{backdrop::BackdropFilter, memory::MemoryPressure};
use octara_render::RenderOptFlags;
use octara_render::graph::{self, FilterGraph, FilterPlan};
use octara_render::plan::{FrameProfile, bytemuck, color};
use pipeline::{FORMAT, Program};
use std::sync::Arc;

pub(crate) struct Input<'a> {
    pub source: &'a Texture,
    pub origin: [i32; 2],
    pub rect: [f32; 4],
    pub filter: BackdropFilter,
    pub scale: f32,
}

#[derive(Default)]
pub(crate) struct Blur {
    program: Option<Arc<Program>>,
    cached: [Vec<Arc<Pyramid>>; 4],
    used: usize,
    graph: FilterGraph,
    optimizations: RenderOptFlags,
    pub(crate) defer_work: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[bytemuck(crate = "bytemuck")]
struct Parameters {
    source: [f32; 4],
    grid: [f32; 4],
    bounds: [f32; 4],
    tint: [f32; 4],
    tone: [f32; 4],
    rim: [f32; 4],
    world: [f32; 4],
}

const _: () = assert!(size_of::<Parameters>() == 112 && size_of::<Parameters>() <= 128);

struct Stage {
    extent: [u32; 2],
    parameters: Parameters,
}

impl Blur {
    pub(crate) fn with_optimizations(optimizations: RenderOptFlags) -> Self {
        Self { optimizations, ..Self::default() }
    }

    pub(crate) fn begin(&mut self, _slot: usize) {
        self.used = 0;
    }

    pub(crate) fn trim_memory(&mut self, pressure: MemoryPressure) {
        for slot in &mut self.cached {
            match pressure {
                MemoryPressure::Normal => {}
                MemoryPressure::Warning => slot.truncate(1),
                MemoryPressure::Critical => slot.clear(),
            }
        }
    }

    pub(crate) fn record(
        &mut self,
        device: &Arc<Device>,
        pipelines: &Pipelines,
        frame: &mut Frame<'_>,
        input: Input<'_>,
        profile: &mut FrameProfile,
    ) -> Result<Texture, String> {
        let stages = stages(&input, self.defer_work).ok_or("Vulkan backdrop has no visible pixels")?;
        if self.program.is_none() {
            self.program = Some(Arc::new(Program::new(device, pipelines, size_of::<Parameters>() as u32)?));
        }
        let program = self.program.as_ref().expect("backdrop filter program");
        let plan = self.graph.compile_with_optimizations(stages.iter().map(|stage| stage.extent), 8, false, self.optimizations);
        let slot = &mut self.cached[frame.slot()];
        let same = slot.get(self.used).is_some_and(|pyramid| {
            pyramid.sets.len() == stages.len()
                && pyramid.textures.iter().map(Texture::size).eq(plan.graph.slots().iter().map(|slot| slot.filter_extent()))
        });
        let allocations = plan.graph.slots().len() as u32;
        if same {
            profile.backdrop_reuses += allocations;
        } else {
            let new = Arc::new(Pyramid::new(device, program, &plan, stages.len())?);
            if self.used == slot.len() {
                slot.push(new);
            } else {
                slot[self.used] = new;
            }
            profile.backdrop_allocations += allocations;
        }
        let pyramid = &slot[self.used];
        self.used += 1;
        let command = frame.command();
        for pass in plan.graph.passes() {
            for edge in plan.graph.barriers(pass) {
                let texture = plan.slot(edge.resource).map_or(input.source, |slot| &pyramid.textures[slot]);
                // A new graph instance can discard initial slot contents. A recycled
                // slot within this instance keeps its last physical layout and access.
                // SAFETY: All dispatches use the corresponding declared graphics access.
                unsafe { barrier(device, command, texture.image(), texture.range(), graph_access(edge.before), graph_access(edge.after)) };
            }
            let Some(stage) = stages.get(pass.label) else { continue };
            let source = plan.input_slot(pass.label).map_or(input.source, |slot| &pyramid.textures[slot]);
            let target = &pyramid.textures[plan.target_slot(pass.label)];
            let set = pyramid.sets[pass.label];
            program.update(set, source);
            render_stage(device, command, program, target, set, stage);
            profile.render_passes += 1;
            profile.backdrop_filter_passes += 1;
            profile.backdrop_filter_pixels += u64::from(stage.extent[0]) * u64::from(stage.extent[1]);
        }
        frame.retain(input.source.retain());
        frame.retain(pyramid.clone());
        Ok(pyramid.textures[plan.target_slot(stages.len() - 1)].clone())
    }
}

fn graph_access(access: graph::Access) -> Access {
    match access {
        graph::Access::Undefined => Access::UNDEFINED,
        graph::Access::ColorAttachment => Access::COLOR_ATTACHMENT,
        graph::Access::FragmentSample => Access::FRAGMENT_READ,
        _ => unreachable!("filter graph access"),
    }
}

fn render_stage(device: &Device, command: vk::CommandBuffer, program: &Program, target: &Texture, set: vk::DescriptorSet, stage: &Stage) {
    let [width, height] = stage.extent;
    let rect = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } };
    let attachments = [vk::RenderingAttachmentInfo::default()
        .image_view(target.view())
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::DONT_CARE)
        .store_op(vk::AttachmentStoreOp::STORE)];
    let rendering = vk::RenderingInfo::default().render_area(rect).layer_count(1).color_attachments(&attachments);
    let viewport = [vk::Viewport { width: width as f32, height: height as f32, max_depth: 1.0, ..Default::default() }];
    let raw = device.raw();
    // SAFETY: The graph transitioned the source and destination before rendering.
    unsafe {
        raw.cmd_begin_rendering(command, &rendering);
        raw.cmd_set_viewport(command, 0, &viewport);
        raw.cmd_set_scissor(command, 0, &[rect]);
        raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, program.pipeline);
        raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, program.layout, 0, &[set], &[]);
        raw.cmd_push_constants(command, program.layout, vk::ShaderStageFlags::FRAGMENT, 0, bytemuck::bytes_of(&stage.parameters));
        raw.cmd_draw(command, 3, 1, 0, 0);
        raw.cmd_end_rendering(command);
    }
}

struct Pyramid {
    device: Arc<Device>,
    _program: Arc<Program>,
    textures: Vec<Texture>,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
}

impl Pyramid {
    fn new(device: &Arc<Device>, program: &Arc<Program>, plan: &FilterPlan<'_>, stage_count: usize) -> Result<Self, String> {
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        let textures = plan
            .graph
            .slots()
            .iter()
            .map(|slot| Texture::new(device, slot.filter_extent(), FORMAT, usage, vk::ImageAspectFlags::COLOR))
            .collect::<Result<Vec<_>, _>>()?;
        let count = stage_count as u32;
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: count }];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(count).pool_sizes(&sizes);
        // SAFETY: This nonempty pool is sized to the pyramid and owned by its frame slot.
        let pool = device.check("create blur descriptor pool", unsafe { device.raw().create_descriptor_pool(&create, None) })?;
        let mut pyramid = Self { device: device.clone(), _program: program.clone(), textures, pool, sets: Vec::new() };
        let layouts = vec![program.set; stage_count];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: The pool has a matching combined sampler descriptor for each layout.
        pyramid.sets = device.check("allocate blur descriptors", unsafe { device.raw().allocate_descriptor_sets(&allocate) })?;
        Ok(pyramid)
    }
}

impl Drop for Pyramid {
    fn drop(&mut self) {
        // SAFETY: Resource retention in the frame ring outlives all uses of these sets.
        unsafe { self.device.raw().destroy_descriptor_pool(self.pool, None) };
    }
}

fn stages(input: &Input<'_>, defer_work: bool) -> Option<Vec<Stage>> {
    let radius = input.filter.device_radius(input.scale);
    let extent = input.source.size();
    let output = region(input.rect, input.origin, extent, 0.0)?;
    let crop = region(input.rect, input.origin, extent, radius.ceil() + 2.0)?;
    let output_size = [output[2], output[3]];
    let levels = [2.0, 12.0, 28.0].into_iter().take_while(|&threshold| radius >= threshold).count();
    let mut source_size = input.source.size();
    let mut source_bounds = crop;
    let mut result = Vec::new();
    let color = input.filter.tint.convert::<color::LinearSrgb>().components;
    let tone = [input.filter.saturation, input.filter.contrast, input.filter.vibrancy, input.filter.grain];
    let rim = [input.filter.highlight, input.filter.chromatic, input.filter.blend_mode as u8 as f32, 0.0];
    let world = [input.origin[0] as f32 + output[0] as f32, input.origin[1] as f32 + output[1] as f32, output[2] as f32, output[3] as f32];
    let mut emit = |size, offset: [u32; 2], step, tap, mode| {
        let start = [source_bounds[0] as f32 + offset[0] as f32 * step, source_bounds[1] as f32 + offset[1] as f32 * step];
        let parameters = Parameters {
            source: [start[0], start[1], step, step],
            grid: [source_size[0] as f32, source_size[1] as f32, tap, mode],
            bounds: source_bounds.map(|value| value as f32),
            tint: color,
            tone,
            rim,
            world,
        };
        result.push(Stage { extent: size, parameters });
        source_size = size;
        source_bounds = [0, 0, size[0], size[1]];
    };
    let delta = [output[0] - crop[0], output[1] - crop[1]];
    if levels == 0 {
        emit(output_size, delta, 1.0, radius, 3.0);
        return Some(result);
    }
    let reach = if levels == 1 && radius < 4.0 { 2.0 } else { [0.0, 4.0, 12.0, 28.0][levels] };
    let extra_reach = (2 << levels) as f32;
    let full_extra = ((radius - reach) / extra_reach).floor() as usize;
    let extra_passes = if defer_work { full_extra.min(4) } else { full_extra };
    let coarse_tap = full_extra as f32 / extra_passes.max(1) as f32;
    let remainder = radius - reach - full_extra as f32 * extra_reach;
    let size_at = |level| [crop[2], crop[3]].map(|size| size.div_ceil(1_u32 << level));
    for level in 1..=levels {
        emit(size_at(level), [0; 2], 2.0, 0.5 + if level == 1 { remainder } else { 0.0 }, 0.0);
    }
    for _ in 0..extra_passes {
        emit(size_at(levels), [0; 2], 1.0, coarse_tap, 0.0);
    }
    let tap = if levels == 1 && radius < 4.0 { 0.125 } else { 0.5 };
    for level in (1..levels).rev() {
        emit(size_at(level), [0; 2], 0.5, tap, 1.0);
    }
    emit(output_size, delta, 0.5, tap, 2.0);
    Some(result)
}

pub(crate) fn sampling_rect(rect: [f32; 4], origin: [i32; 2], extent: [u32; 2]) -> Option<[f32; 4]> {
    let [x, y, width, height] = region(rect, origin, extent, 0.0)?;
    Some([origin[0] as f32 + x as f32, origin[1] as f32 + y as f32, width as f32, height as f32])
}

fn region(rect: [f32; 4], origin: [i32; 2], extent: [u32; 2], halo: f32) -> Option<[u32; 4]> {
    let [x, y, width, height] = rect;
    let [origin_x, origin_y] = origin.map(|value| value as f32);
    let [width_px, height_px] = extent;
    let attachment = ScanRect::new(0, 0, width_px as i32, height_px as i32);
    let crop = ScanRect::new(
        (x - origin_x - halo).floor() as i32,
        (y - origin_y - halo).floor() as i32,
        (x + width - origin_x + halo).ceil() as i32,
        (y + height - origin_y + halo).ceil() as i32,
    )
    .intersection(attachment);
    (!crop.is_empty())
        .then(|| [crop.min[0] as u32, crop.min[1] as u32, crop.max[0].abs_diff(crop.min[0]), crop.max[1].abs_diff(crop.min[1])])
}
