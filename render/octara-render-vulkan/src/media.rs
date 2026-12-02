//! GPU preparation and mip generation for images entering the bindless table.

use crate::{
    GpuContext, VulkanError,
    context::{Commands, Device},
    memory::{self, Buffer, Image},
};
use ash::vk;
use std::{io::Cursor, sync::Arc};

const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;

pub(crate) struct ImagePrepare {
    layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    device: Arc<Device>,
}

pub(crate) struct Upload {
    pub(crate) destination: Arc<Image>,
    pub(crate) extent: vk::Extent3D,
    pub(crate) offset: u64,
}

impl ImagePrepare {
    pub(crate) fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let mut prep = Self {
            layout: vk::DescriptorSetLayout::null(),
            pipeline_layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            device,
        };
        let raw = &prep.device.raw;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        // SAFETY: These descriptors match the image preparation shader.
        prep.layout = unsafe { raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None) }?;
        let layouts = [prep.layout];
        // SAFETY: The layout belongs to this device.
        prep.pipeline_layout = unsafe { raw.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None) }?;
        let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/media.comp.spv"));
        let code = ash::util::read_spv(&mut Cursor::new(bytes)).map_err(|_| VulkanError::Invalid("the media shader is invalid SPIR-V"))?;
        // SAFETY: The module is compiled for Vulkan 1.3 at build time.
        let module = unsafe { raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None) }?;
        let stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main");
        let create = vk::ComputePipelineCreateInfo::default().stage(stage).layout(prep.pipeline_layout);
        // SAFETY: All objects belong to this device, and the module is live for creation.
        let pipelines = unsafe { raw.create_compute_pipelines(vk::PipelineCache::null(), &[create], None) };
        unsafe { raw.destroy_shader_module(module, None) };
        prep.pipeline = match pipelines {
            Ok(pipelines) => pipelines[0],
            Err((pipelines, error)) => {
                for pipeline in pipelines {
                    unsafe { raw.destroy_pipeline(pipeline, None) };
                }
                return Err(error.into());
            }
        };
        Ok(prep)
    }

    pub(crate) fn upload(&self, context: &Arc<GpuContext>, uploads: &[Upload], bytes: &[u8]) -> Result<(), VulkanError> {
        let count = u32::try_from(uploads.len()).map_err(|_| VulkanError::Invalid("too many images in one Vulkan preparation pass"))?;
        let raw = &self.device.raw;
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(count),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_IMAGE).descriptor_count(count),
        ];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(count).pool_sizes(&sizes);
        let mut batch = UploadResources {
            device: &self.device,
            // SAFETY: These descriptors are private to this submission.
            pool: unsafe { raw.create_descriptor_pool(&create, None) }?,
            views: Vec::with_capacity(uploads.len()),
            sources: Vec::with_capacity(uploads.len()),
        };
        let layouts = vec![self.layout; uploads.len()];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(batch.pool).set_layouts(&layouts);
        // SAFETY: The new pool and layouts match the complete batch.
        let sets = unsafe { raw.allocate_descriptor_sets(&allocate) }?;
        let mut staging = Buffer::new(&self.device, bytes.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC, true)?;
        staging.write(bytes);
        let mut commands = Commands::new(&self.device)?;
        let command = commands.begin()?;

        for (upload, set) in uploads.iter().zip(sets) {
            let source = Image::new(
                &self.device,
                vk::Extent2D { width: upload.extent.width, height: upload.extent.height },
                vk::Format::R8G8B8A8_SRGB,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                COLOR,
            )?;
            let destination = &upload.destination;
            let view = memory::image_view(&self.device, destination.raw, vk::Format::R16G16B16A16_SFLOAT, COLOR)?;
            batch.views.push(view);
            let inputs =
                [vk::DescriptorImageInfo::default().image_view(source.view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let outputs = [vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::GENERAL)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&inputs),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&outputs),
            ];

            let mip_source = transfer_src();
            let mip_target = transfer_dst();
            let input =
                (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
            let computed = (vk::ImageLayout::GENERAL, vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_WRITE);
            // SAFETY: Image layout transitions match each write/read stage. All resources live through submission.
            unsafe {
                raw.update_descriptor_sets(&writes, &[]);
                transition(raw, command, source.raw, 0, empty(), mip_target);
                raw.cmd_copy_buffer_to_image(
                    command,
                    staging.raw,
                    source.raw,
                    mip_target.0,
                    &[vk::BufferImageCopy::default()
                        .buffer_offset(upload.offset)
                        .image_subresource(memory::layers(COLOR))
                        .image_extent(upload.extent)],
                );
                transition(raw, command, source.raw, 0, mip_target, input);
                transition(raw, command, destination.raw, 0, empty(), computed);
                raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline);
                raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::COMPUTE, self.pipeline_layout, 0, &[set], &[]);
                raw.cmd_dispatch(command, upload.extent.width.div_ceil(8), upload.extent.height.div_ceil(8), 1);
                let mut previous = computed;
                let mut width = upload.extent.width;
                let mut height = upload.extent.height;
                for mip in 1..destination.levels {
                    transition(raw, command, destination.raw, mip - 1, previous, mip_source);
                    transition(raw, command, destination.raw, mip, empty(), mip_target);
                    let next_width = (width / 2).max(1);
                    let next_height = (height / 2).max(1);
                    let blit = vk::ImageBlit2::default()
                        .src_subresource(memory::layers(COLOR).mip_level(mip - 1))
                        .dst_subresource(memory::layers(COLOR).mip_level(mip))
                        .src_offsets([vk::Offset3D::default(), offset(width, height)])
                        .dst_offsets([vk::Offset3D::default(), offset(next_width, next_height)]);
                    let blits = [blit];
                    let info = vk::BlitImageInfo2::default()
                        .src_image(destination.raw)
                        .src_image_layout(mip_source.0)
                        .dst_image(destination.raw)
                        .dst_image_layout(mip_target.0)
                        .regions(&blits)
                        .filter(vk::Filter::LINEAR);
                    raw.cmd_blit_image2(command, &info);
                    transition(raw, command, destination.raw, mip - 1, mip_source, sampled());
                    previous = mip_target;
                    width = next_width;
                    height = next_height;
                }
                transition(raw, command, destination.raw, destination.levels - 1, previous, sampled());
            }
            batch.sources.push(source);
        }
        commands.end()?;
        context.submit(command, None)?.wait()
    }
}

impl Drop for ImagePrepare {
    fn drop(&mut self) {
        // SAFETY: Calls retire before dropping the preparation context.
        unsafe {
            self.device.raw.destroy_pipeline(self.pipeline, None);
            self.device.raw.destroy_pipeline_layout(self.pipeline_layout, None);
            self.device.raw.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}

struct UploadResources<'a> {
    device: &'a Device,
    pool: vk::DescriptorPool,
    views: Vec<vk::ImageView>,
    sources: Vec<Image>,
}

impl Drop for UploadResources<'_> {
    fn drop(&mut self) {
        // SAFETY: The upload command has retired before its temporary resources are reclaimed.
        unsafe {
            self.device.raw.destroy_descriptor_pool(self.pool, None);
            for &view in &self.views {
                self.device.raw.destroy_image_view(view, None);
            }
        }
    }
}

type Access = (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2);

fn empty() -> Access {
    (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
}

fn transfer_src() -> Access {
    (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::BLIT, vk::AccessFlags2::TRANSFER_READ)
}

fn transfer_dst() -> Access {
    (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::ALL_TRANSFER, vk::AccessFlags2::TRANSFER_WRITE)
}

fn sampled() -> Access {
    (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ)
}

fn offset(width: u32, height: u32) -> vk::Offset3D {
    vk::Offset3D { x: width as i32, y: height as i32, z: 1 }
}

unsafe fn transition(raw: &ash::Device, command: vk::CommandBuffer, image: vk::Image, mip: u32, source: Access, target: Access) {
    let barrier = memory::image_barrier(image, COLOR, source, target).subresource_range(memory::range(COLOR).base_mip_level(mip));
    // SAFETY: The caller owns command encoding and the identified subresource.
    unsafe { raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&[barrier])) };
}
