//! Per-ring-slot snapshots of the shared sampled texture index space.

use super::buffers::sampled;
use crate::{atlas::Atlases, device::Device};
use ash::vk;
use std::sync::Arc;

const SLICES: usize = 4;

pub(super) struct Table {
    device: Arc<Device>,
    pool: vk::DescriptorPool,
    sets: [vk::DescriptorSet; SLICES],
    images: Vec<vk::DescriptorImageInfo>,
}

impl Table {
    pub(super) fn new(device: &Arc<Device>, layout: vk::DescriptorSetLayout) -> Result<Self, String> {
        let count = device.capabilities().bindless_textures;
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: SLICES as u32 * count }];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(SLICES as u32).pool_sizes(&sizes);
        // SAFETY: The pool is sized for one complete table per upload slice.
        let pool = device.check("create Vulkan texture table pool", unsafe { device.raw().create_descriptor_pool(&create, None) })?;
        let mut table = Self {
            device: device.clone(),
            pool,
            sets: Default::default(),
            images: vec![vk::DescriptorImageInfo::default(); count as usize],
        };
        let layouts = [layout; SLICES];
        let info = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: The layouts match the pool's descriptor counts.
        let sets = device.check("allocate Vulkan texture tables", unsafe { device.raw().allocate_descriptor_sets(&info) })?;
        table.sets.copy_from_slice(&sets);
        Ok(table)
    }

    pub(super) fn snapshot(&mut self, slot: usize, atlas: &Atlases) {
        let empty = sampled(atlas.empty_array().view());
        self.images.fill(empty);
        for (image, array) in self.images.iter_mut().zip(atlas.indices().slots()) {
            if let Some(texture) = array.and_then(|array| atlas.sampled_texture(array)) {
                *image = sampled(texture.view());
            }
        }
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.sets[slot])
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&self.images);
        // SAFETY: The upload ring waited for this slot, and it has no readers yet.
        unsafe { self.device.raw().update_descriptor_sets(&[write], &[]) };
    }

    pub(super) fn set(&self, slot: usize) -> vk::DescriptorSet {
        self.sets[slot]
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: The owning renderer drops the submission ring before this table.
        unsafe { self.device.raw().destroy_descriptor_pool(self.pool, None) };
    }
}
