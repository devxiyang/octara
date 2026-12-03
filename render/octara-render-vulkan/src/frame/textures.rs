use crate::{VulkanError, context::Device};
use ash::vk;
use std::sync::Arc;

pub(super) struct Textures {
    device: Arc<Device>,
    pub(super) layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
}

impl Textures {
    pub(super) fn new(device: Arc<Device>, count: u32) -> Result<Self, VulkanError> {
        let mut result = Self {
            device,
            layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            sampler: vk::Sampler::null(),
        };
        let raw = &result.device.raw;
        let stages = vk::ShaderStageFlags::FRAGMENT;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(stages),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(count)
                .stage_flags(stages),
        ];
        let flags = [vk::DescriptorBindingFlags::empty(), vk::DescriptorBindingFlags::PARTIALLY_BOUND];
        let mut flags = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let layout = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings).push_next(&mut flags);
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(1),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(count),
        ];
        // SAFETY: The selected profile checked descriptor indexing and capacity.
        unsafe {
            result.layout = raw.create_descriptor_set_layout(&layout, None)?;
            result.pool = raw.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)?;
            let layouts = [result.layout];
            result.set = raw
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(result.pool).set_layouts(&layouts))?[0];
            result.sampler = raw.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                    .max_lod(vk::LOD_CLAMP_NONE)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let sampler = [vk::DescriptorImageInfo::default().sampler(result.sampler)];
            raw.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(result.set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&sampler)],
                &[],
            );
        }
        Ok(result)
    }

    pub(super) fn update(&self, sampled: &[(u32, vk::ImageView)]) {
        let infos: Vec<_> = sampled
            .iter()
            .map(|&(_, view)| vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL))
            .collect();
        let writes: Vec<_> = sampled
            .iter()
            .zip(&infos)
            .map(|(&(slot, _), info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(1)
                    .dst_array_element(slot)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(std::slice::from_ref(info))
            })
            .collect();
        // SAFETY: The previous slot has retired and all view leases outlive this frame.
        unsafe { self.device.raw.update_descriptor_sets(&writes, &[]) };
    }

    pub(super) fn bind(&self, command: vk::CommandBuffer, layout: vk::PipelineLayout) {
        // SAFETY: The set belongs to the layout used by the frame fragment shader.
        unsafe { self.device.raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[self.set], &[]) };
    }
}

impl Drop for Textures {
    fn drop(&mut self) {
        // SAFETY: The slot has retired and no pending command still reads the descriptor set.
        unsafe {
            self.device.raw.destroy_descriptor_pool(self.pool, None);
            self.device.raw.destroy_sampler(self.sampler, None);
            self.device.raw.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
