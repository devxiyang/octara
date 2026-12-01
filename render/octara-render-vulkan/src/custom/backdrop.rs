use super::canvas::{VulkanPass, area};
use crate::{
    device::Device,
    pipeline::Pipelines,
    ring::Frame,
    texture::{Access, Texture, barrier},
};
use ash::vk;
use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintSample},
    custom::{ShaderMaterial, SpirVEntry},
    memory::{CacheBudget, MemoryPressure},
};
use octara_render::plan::{BackdropContent, BackdropInput, BackdropRegion, BackdropRequest, FrameProfile, bytemuck};
#[cfg(debug_assertions)]
use std::collections::HashSet;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

const VERTEX: &[u8] = include_bytes!("../shaders/backdrop.vert.spv");
const FORMAT: vk::Format = VulkanPass::FORMAT;
const HISTORY_ENTRIES: usize = 64;
const HISTORY_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct BackdropSource {
    pub(crate) image: vk::Image,
    pub(crate) format: vk::Format,
    pub(crate) range: vk::ImageSubresourceRange,
}

pub(crate) struct BackdropFrame<'a, 'ring> {
    pub(crate) device: &'a Arc<Device>,
    pub(crate) frame: &'a mut Frame<'ring>,
    pub(crate) pipelines: &'a Pipelines,
    pub(crate) source: BackdropSource,
    pub(crate) profile: &'a mut FrameProfile,
    pub(crate) changes: &'a mut BackdropChanges,
}

pub(crate) struct BackdropOutput {
    pub(crate) texture: Texture,
    pub(crate) outcome: PaintOutcome,
}

struct Accepted {
    mount: Weak<()>,
    texture: Texture,
    revision: Option<u64>,
}

#[derive(Default)]
pub(crate) struct BackdropChanges(Vec<Accepted>);

#[derive(Default)]
pub(crate) struct Backdrops {
    layouts: Option<Arc<Layouts>>,
    pipelines: HashMap<ShaderMaterial, Arc<Program>>,
    #[cfg(debug_assertions)]
    failed_patches: HashSet<ShaderMaterial>,
    slots: [Slot; 4],
    accepted: VecDeque<Accepted>,
}

impl Backdrops {
    pub(crate) fn begin(&mut self, slot: usize) {
        let slot = &mut self.slots[slot];
        slot.inputs_used = 0;
        slot.sets_used = 0;
    }

    pub(crate) fn accept(&mut self, changes: BackdropChanges, sample: Option<PaintSample>) {
        self.accepted.retain(|entry| entry.mount.strong_count() != 0);
        for mut entry in changes.0 {
            entry.revision = sample.map(|sample| sample.revision);
            self.accepted.retain(|old| !old.mount.ptr_eq(&entry.mount));
            self.accepted.push_back(entry);
        }
        while self.accepted.len() > HISTORY_ENTRIES
            || self.accepted.iter().map(|entry| bytes(&entry.texture)).sum::<usize>() > HISTORY_BYTES
        {
            self.accepted.pop_front();
        }
    }

    pub(crate) fn trim(&mut self, pressure: MemoryPressure) {
        self.accepted.retain(|entry| entry.mount.strong_count() != 0);
        let entries = CacheBudget::reclaimable(16).limit(pressure);
        for slot in &mut self.slots {
            slot.inputs.truncate(entries);
        }
        if pressure == MemoryPressure::Critical {
            self.pipelines.clear();
            #[cfg(debug_assertions)]
            self.failed_patches.clear();
        }
    }

    pub(crate) fn record(
        &mut self,
        ctx: BackdropFrame<'_, '_>,
        request: &BackdropRequest,
        input: BackdropInput,
    ) -> Result<BackdropOutput, PaintFallback> {
        let BackdropContent::Shader { paint, material, mount, .. } = &request.content else {
            return Err(PaintFallback::UnsupportedProgram);
        };
        let region = match input {
            BackdropInput::Prefix(region) => region,
            BackdropInput::Unavailable => return Err(PaintFallback::BackdropUnavailable),
            BackdropInput::Accepted => {
                let entry = self.accepted.iter().find(|entry| entry.mount.ptr_eq(mount)).ok_or(PaintFallback::HistoryUnavailable)?;
                ctx.frame.retain(entry.texture.clone());
                ctx.profile.retained_backdrops += 1;
                return Ok(BackdropOutput { texture: entry.texture.clone(), outcome: PaintOutcome::Retained { revision: entry.revision } });
            }
        };
        let program = material.prepare_patch(|shader| self.program(ctx.device, ctx.pipelines, shader))?;
        let command = ctx.frame.command();
        let slot = &mut self.slots[ctx.frame.slot()];
        let (input, reused) = slot.input(ctx.device, &ctx.source, region.size)?;
        let set = slot.set(ctx.device, &program.layouts)?;
        let flags = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
        let output = Texture::new(ctx.device, paint.size, FORMAT, flags, vk::ImageAspectFlags::COLOR)
            .map_err(|_| PaintFallback::PreparationFailed)?;
        ctx.frame.retain(input.clone());
        ctx.frame.retain(output.clone());
        ctx.frame.retain(program.clone());
        ctx.frame.retain(slot.pool.as_ref().expect("allocated descriptor pool").clone());

        let [width, height] = paint.size.map(|axis| axis as f32);
        let [x, y] = region.offset.map(|axis| axis as f32);
        let time = if material.uses_time() { paint.sampled_at.map_or(0.0, |sample| sample.as_secs_f32()) } else { 0.0 };
        let parameters = [paint.input.params, [width, height, x, y], [time, 0.0, 0.0, 0.0]];
        // SAFETY: Both textures are exclusively assigned to this recording. The parent
        // rendering instance has ended. All fallible preparation finished before touching it.
        unsafe {
            copy_prefix(ctx.device, command, &ctx.source, region, &input);
            record(ctx.device, command, &program, set, &input, &output, bytemuck::bytes_of(&parameters));
        }
        ctx.changes.0.push(Accepted { mount: mount.clone(), texture: output.clone(), revision: None });
        ctx.profile.backdrop_copy_pixels += u64::from(region.size[0]) * u64::from(region.size[1]);
        ctx.profile.backdrop_reuses += u32::from(reused);
        ctx.profile.backdrop_allocations += u32::from(!reused);
        ctx.profile.canvas_pixels += u64::from(paint.size[0]) * u64::from(paint.size[1]);
        Ok(BackdropOutput { texture: output, outcome: PaintOutcome::Rendered })
    }

    fn program(&mut self, device: &Arc<Device>, pipelines: &Pipelines, shader: &ShaderMaterial) -> Result<Arc<Program>, PaintFallback> {
        if let Some(program) = self.pipelines.get(shader) {
            return Ok(program.clone());
        }
        #[cfg(debug_assertions)]
        if self.failed_patches.contains(shader) {
            return Err(PaintFallback::PreparationFailed);
        }
        let Some((words, SpirVEntry::Backdrop)) = shader.spirv_source() else { return Err(PaintFallback::UnsupportedProgram) };
        let layouts = match &self.layouts {
            Some(layouts) => layouts.clone(),
            None => {
                let layouts = Arc::new(Layouts::new(device).map_err(|_| PaintFallback::PreparationFailed)?);
                self.layouts = Some(layouts.clone());
                layouts
            }
        };
        let pipeline = pipelines.fullscreen(layouts.pipeline, FORMAT, (c"vs_backdrop", VERTEX), (c"octara_backdrop_fragment", words));
        #[cfg(debug_assertions)]
        if pipeline.is_err() && shader.is_live_patch() {
            self.failed_patches.insert(shader.retain());
        }
        let pipeline = pipeline.map_err(|_| PaintFallback::PreparationFailed)?;
        let program = Arc::new(Program { layouts, pipeline });
        self.pipelines.insert(shader.retain(), program.clone());
        Ok(program)
    }
}

fn bytes(texture: &Texture) -> usize {
    let [width, height] = texture.size();
    width as usize * height as usize * 8
}

struct Layouts {
    device: Arc<Device>,
    descriptors: vk::DescriptorSetLayout,
    pipeline: vk::PipelineLayout,
}

impl Layouts {
    fn new(device: &Arc<Device>) -> Result<Self, vk::Result> {
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_count(1)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        // SAFETY: The descriptor and push range match the AOT shader's interfaces.
        let descriptors =
            unsafe { device.raw().create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding), None)? };
        let mut result = Self { device: device.clone(), descriptors, pipeline: vk::PipelineLayout::null() };
        let sets = [descriptors];
        let push = [vk::PushConstantRange::default().offset(0).size(48).stage_flags(vk::ShaderStageFlags::VERTEX)];
        let create = vk::PipelineLayoutCreateInfo::default().set_layouts(&sets).push_constant_ranges(&push);
        // SAFETY: The binding layout is owned by result and the push range is within the core minimum.
        result.pipeline = unsafe { device.raw().create_pipeline_layout(&create, None)? };
        Ok(result)
    }
}

impl Drop for Layouts {
    fn drop(&mut self) {
        // SAFETY: Programs and queued frames hold their own layout owners.
        unsafe {
            self.device.raw().destroy_pipeline_layout(self.pipeline, None);
            self.device.raw().destroy_descriptor_set_layout(self.descriptors, None);
        }
    }
}

struct Program {
    layouts: Arc<Layouts>,
    pipeline: vk::Pipeline,
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: Every frame recorded with this pipeline retains its program.
        unsafe { self.layouts.device.raw().destroy_pipeline(self.pipeline, None) };
    }
}

#[derive(Default)]
struct Slot {
    inputs: Vec<Texture>,
    inputs_used: usize,
    pool: Option<Arc<DescriptorPool>>,
    sets_used: usize,
}

impl Slot {
    fn input(&mut self, device: &Arc<Device>, source: &BackdropSource, size: [u32; 2]) -> Result<(Texture, bool), PaintFallback> {
        let index = self.inputs_used;
        if let Some(texture) = self.inputs.get(index).filter(|texture| texture.size() == size && texture.format() == source.format) {
            self.inputs_used += 1;
            return Ok((texture.clone(), true));
        }
        let flags = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED;
        let texture =
            Texture::new(device, size, source.format, flags, vk::ImageAspectFlags::COLOR).map_err(|_| PaintFallback::PreparationFailed)?;
        if index < self.inputs.len() {
            self.inputs[index] = texture.clone();
        } else {
            self.inputs.push(texture.clone());
        }
        self.inputs_used += 1;
        Ok((texture, false))
    }

    fn set(&mut self, device: &Arc<Device>, layouts: &Layouts) -> Result<vk::DescriptorSet, PaintFallback> {
        if self.pool.as_ref().is_none_or(|pool| self.sets_used >= pool.sets.len()) {
            let count = self.pool.as_ref().map_or(8, |pool| pool.sets.len() as u32 * 2);
            self.pool =
                Some(Arc::new(DescriptorPool::new(device, layouts.descriptors, count).map_err(|_| PaintFallback::PreparationFailed)?));
            self.sets_used = 0;
        }
        let set = self.pool.as_ref().expect("descriptor pool").sets[self.sets_used];
        self.sets_used += 1;
        Ok(set)
    }
}

struct DescriptorPool {
    device: Arc<Device>,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
}

impl DescriptorPool {
    fn new(device: &Arc<Device>, layout: vk::DescriptorSetLayout, count: u32) -> Result<Self, vk::Result> {
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: count }];
        let create = vk::DescriptorPoolCreateInfo::default().pool_sizes(&sizes).max_sets(count);
        // SAFETY: The pool holds one sampled-image descriptor per set.
        let pool = unsafe { device.raw().create_descriptor_pool(&create, None)? };
        let mut result = Self { device: device.clone(), pool, sets: Vec::new() };
        let layouts = vec![layout; count as usize];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: This pool has enough sets of the declared layout.
        result.sets = unsafe { device.raw().allocate_descriptor_sets(&allocate)? };
        Ok(result)
    }
}

impl Drop for DescriptorPool {
    fn drop(&mut self) {
        // SAFETY: Queued frames retain this pool through execution.
        unsafe { self.device.raw().destroy_descriptor_pool(self.pool, None) };
    }
}

unsafe fn copy_prefix(device: &Device, command: vk::CommandBuffer, source: &BackdropSource, region: BackdropRegion, target: &Texture) {
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
    let copy = [vk::ImageCopy2::default()
        .src_subresource(layers)
        .src_offset(vk::Offset3D { x: region.origin[0] as i32, y: region.origin[1] as i32, z: 0 })
        .dst_subresource(layers)
        .extent(vk::Extent3D { width: region.size[0], height: region.size[1], depth: 1 })];
    let info = vk::CopyImageInfo2::default()
        .src_image(source.image)
        .src_image_layout(Access::TRANSFER_SRC.layout)
        .dst_image(target.image())
        .dst_image_layout(Access::TRANSFER_DST.layout)
        .regions(&copy);
    // SAFETY: The planner clipped source coordinates to the parent. The target matches the crop.
    unsafe {
        barrier(device, command, source.image, source.range, Access::COLOR_ATTACHMENT, Access::TRANSFER_SRC);
        barrier(device, command, target.image(), target.range(), Access::UNDEFINED, Access::TRANSFER_DST);
        device.raw().cmd_copy_image2(command, &info);
        barrier(device, command, source.image, source.range, Access::TRANSFER_SRC, Access::COLOR_ATTACHMENT);
        barrier(device, command, target.image(), target.range(), Access::TRANSFER_DST, Access::FRAGMENT_READ);
    }
}

unsafe fn record(
    device: &Device,
    command: vk::CommandBuffer,
    program: &Program,
    set: vk::DescriptorSet,
    input: &Texture,
    output: &Texture,
    parameters: &[u8],
) {
    let raw = device.raw();
    let image = [vk::DescriptorImageInfo::default().image_view(input.view()).image_layout(Access::FRAGMENT_READ.layout)];
    let writes = [vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
        .image_info(&image)];
    let out = [vk::RenderingAttachmentInfo::default()
        .image_view(output.view())
        .image_layout(Access::COLOR_ATTACHMENT.layout)
        .load_op(vk::AttachmentLoadOp::DONT_CARE)
        .store_op(vk::AttachmentStoreOp::STORE)];
    let scissor = area(output.size());
    let rendering = vk::RenderingInfo::default().render_area(scissor).layer_count(1).color_attachments(&out);
    let [width, height] = output.size();
    let viewport = vk::Viewport { width: width as f32, height: height as f32, min_depth: 0.0, max_depth: 1.0, ..vk::Viewport::default() };
    let layout = program.layouts.pipeline;
    // SAFETY: The program expects this descriptor layout and 48 bytes of vertex parameters.
    unsafe {
        raw.update_descriptor_sets(&writes, &[]);
        barrier(device, command, output.image(), output.range(), Access::UNDEFINED, Access::COLOR_ATTACHMENT);
        raw.cmd_begin_rendering(command, &rendering);
        raw.cmd_set_viewport(command, 0, &[viewport]);
        raw.cmd_set_scissor(command, 0, &[scissor]);
        raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, program.pipeline);
        raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
        raw.cmd_push_constants(command, layout, vk::ShaderStageFlags::VERTEX, 0, parameters);
        raw.cmd_draw(command, 3, 1, 0, 0);
        raw.cmd_end_rendering(command);
        barrier(device, command, output.image(), output.range(), Access::COLOR_ATTACHMENT, Access::FRAGMENT_READ);
    }
}
