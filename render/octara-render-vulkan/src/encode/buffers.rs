//! Ring slices and reusable Vulkan descriptor sets for the planner's POD buffers.

use crate::{
    device::Device,
    pipeline::{DrawKind, Pipelines},
    ring::{BufferSlice, Frame},
};
use ash::vk;
use octara_render::plan::{ClipNode, CompositorSlot, Instances, bytemuck};
use std::{collections::HashMap, sync::Arc};

const DESCRIPTOR_BATCH: u32 = 64;

pub(super) fn alignment(device: &Device) -> usize {
    let limits = device.properties().limits;
    limits.min_storage_buffer_offset_alignment.max(limits.min_uniform_buffer_offset_alignment).max(128) as usize
}

#[derive(Clone, Copy)]
pub(super) struct Buffers {
    draws: BufferSlice,
    quads: BufferSlice,
    shadows: BufferSlice,
    images: BufferSlice,
    glyphs: BufferSlice,
    glyph_draws: BufferSlice,
    glyph_clips: BufferSlice,
    materials: BufferSlice,
    gradients: BufferSlice,
    headers: BufferSlice,
    clips: BufferSlice,
    spatial: BufferSlice,
    empty: BufferSlice,
}

pub(super) fn payload_slices<'a>(instances: &'a Instances, clips: &'a [ClipNode]) -> [&'a [u8]; 11] {
    [
        bytemuck::cast_slice(&instances.draws),
        bytemuck::cast_slice(&instances.quads),
        bytemuck::cast_slice(&instances.shadows),
        bytemuck::cast_slice(&instances.images),
        bytemuck::cast_slice(&instances.glyphs),
        bytemuck::cast_slice(&instances.glyph_draws),
        bytemuck::cast_slice(&instances.glyph_clips),
        bytemuck::cast_slice(&instances.materials),
        bytemuck::cast_slice(&instances.gradients),
        bytemuck::cast_slice(&instances.chunk_headers),
        bytemuck::cast_slice(clips),
    ]
}

pub(super) fn payload_reservation(slices: [&[u8]; 11], alignment: usize) -> usize {
    slices.iter().map(|bytes| bytes.len().next_multiple_of(alignment)).sum()
}

pub(super) fn reserved(instances: &Instances, clips: &[ClipNode], spatial: &[CompositorSlot], alignment: usize) -> usize {
    alignment + payload_reservation(payload_slices(instances, clips), alignment) + size_of_val(spatial).next_multiple_of(alignment)
}

pub(super) fn pack_payload(
    device: &Device,
    payload: [&[u8]; 11],
    mut write: impl FnMut(&[u8]) -> Result<BufferSlice, String>,
) -> Result<([Option<BufferSlice>; 11], u64), String> {
    let limit = device.properties().limits.max_storage_buffer_range as usize;
    let mut slices = [None; 11];
    let mut uploaded = 0;
    for (dest, bytes) in slices.iter_mut().zip(payload) {
        if bytes.len() > limit {
            return Err("Vulkan geometry storage exceeds the device binding limit".into());
        }
        if !bytes.is_empty() {
            *dest = Some(write(bytes)?);
            uploaded += bytes.len() as u64;
        }
    }
    Ok((slices, uploaded))
}

impl Buffers {
    pub(super) fn draws(self) -> BufferSlice {
        self.draws
    }

    pub(super) fn with_draws(self, draws: BufferSlice) -> Self {
        Self { draws, ..self }
    }

    pub(super) fn header_address(&self) -> vk::DeviceAddress {
        self.headers.address
    }

    fn from_payload(slices: [Option<BufferSlice>; 11], spatial: BufferSlice, empty: BufferSlice) -> Self {
        let [draws, quads, shadows, images, glyphs, glyph_draws, glyph_clips, materials, gradients, headers, clips] =
            slices.map(|slice| slice.unwrap_or(empty));
        Self { draws, quads, shadows, images, glyphs, glyph_draws, glyph_clips, materials, gradients, headers, clips, spatial, empty }
    }

    pub(super) fn with_payload(self, slices: [Option<BufferSlice>; 11]) -> Self {
        Self::from_payload(slices, self.spatial, self.empty)
    }

    pub(super) fn upload(
        device: &Device,
        frame: &mut Frame<'_>,
        instances: &Instances,
        clips: &[ClipNode],
        spatial: &[CompositorSlot],
    ) -> Result<(Self, u64), String> {
        let alignment = alignment(device);
        let empty = frame.write(&[0; 128], alignment)?;
        if size_of_val(spatial) > device.properties().limits.max_storage_buffer_range as usize {
            return Err("Vulkan compositor storage exceeds the device binding limit".into());
        }
        let (slices, uploaded) = pack_payload(device, payload_slices(instances, clips), |bytes| frame.write(bytes, alignment))?;
        let controls = frame.write(bytemuck::cast_slice(spatial), alignment)?;
        Ok((Self::from_payload(slices, controls, empty), uploaded + size_of_val(spatial) as u64))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Geometry {
    Quad,
    Shadow,
    Image,
    Glyph,
    Material,
}

impl From<DrawKind> for Geometry {
    fn from(kind: DrawKind) -> Self {
        match kind {
            DrawKind::Quad | DrawKind::QuadCore | DrawKind::Cutout | DrawKind::MeshQuad => Self::Quad,
            DrawKind::Shadow | DrawKind::MeshShadow => Self::Shadow,
            DrawKind::Image
            | DrawKind::ImageCore
            | DrawKind::IndexedImage
            | DrawKind::IndexedImageCore
            | DrawKind::ProjectedLayer
            | DrawKind::MeshImage
            | DrawKind::IndexedMeshImage => Self::Image,
            DrawKind::Glyph | DrawKind::IndexedGlyph => Self::Glyph,
            DrawKind::Material => Self::Material,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Images {
    pub(super) atlas: vk::ImageView,
    pub(super) layer: vk::ImageView,
    pub(super) sampler: vk::Sampler,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct BindingKey {
    geometry: Geometry,
    draws: vk::DeviceAddress,
    globals: vk::DeviceAddress,
    projection: vk::DeviceAddress,
    atlas: vk::ImageView,
    layer: vk::ImageView,
}

#[derive(Default)]
struct Sets {
    pools: Vec<vk::DescriptorPool>,
    sets: Vec<vk::DescriptorSet>,
    used: usize,
}

impl Sets {
    fn take(&mut self, device: &Device, layout: vk::DescriptorSetLayout, resolve: bool) -> Result<vk::DescriptorSet, String> {
        if self.used == self.sets.len() {
            let counts = if resolve {
                vec![vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: DESCRIPTOR_BATCH }]
            } else {
                vec![
                    vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: 2 * DESCRIPTOR_BATCH },
                    vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLER, descriptor_count: DESCRIPTOR_BATCH },
                    vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 2 * DESCRIPTOR_BATCH },
                    vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 6 * DESCRIPTOR_BATCH },
                ]
            };
            let create = vk::DescriptorPoolCreateInfo::default().max_sets(DESCRIPTOR_BATCH).pool_sizes(&counts);
            // SAFETY: Counts correspond to the exact descriptor set layouts of Pipelines.
            let pool = device.check("create Vulkan descriptor pool", unsafe { device.raw().create_descriptor_pool(&create, None) })?;
            let layouts = [layout; DESCRIPTOR_BATCH as usize];
            let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
            // SAFETY: The pool stays owned by this slot until all its sets are idle.
            match device.check("allocate Vulkan descriptor sets", unsafe { device.raw().allocate_descriptor_sets(&allocate) }) {
                Ok(sets) => {
                    self.pools.push(pool);
                    self.sets.extend(sets);
                }
                Err(error) => {
                    // SAFETY: No successful allocation escaped this new pool.
                    unsafe { device.raw().destroy_descriptor_pool(pool, None) };
                    return Err(error);
                }
            }
        }
        let set = self.sets[self.used];
        self.used += 1;
        Ok(set)
    }
}

#[derive(Default)]
struct Slot {
    draw: Sets,
    resolve: Sets,
    cached: HashMap<BindingKey, vk::DescriptorSet>,
}

pub(super) struct Descriptors {
    slots: [Slot; 4],
    device: Arc<Device>,
}

impl Descriptors {
    pub(super) fn new(device: Arc<Device>) -> Self {
        Self { slots: std::array::from_fn(|_| Slot::default()), device }
    }

    pub(super) fn begin(&mut self, slot: usize) {
        let state = &mut self.slots[slot];
        state.draw.used = 0;
        state.resolve.used = 0;
        state.cached.clear();
    }

    pub(super) fn draw(
        &mut self,
        slot: usize,
        kind: DrawKind,
        inputs: DrawInputs,
        pipelines: &Pipelines,
    ) -> Result<vk::DescriptorSet, String> {
        let DrawInputs { buffers, globals, projection, images } = inputs;
        let geometry = Geometry::from(kind);
        let projection = projection.unwrap_or(buffers.empty);
        let key = BindingKey {
            geometry,
            draws: if matches!(geometry, Geometry::Glyph) { buffers.glyph_draws.address } else { buffers.draws.address },
            globals: globals.address,
            projection: projection.address,
            atlas: images.atlas,
            layer: images.layer,
        };
        let state = &mut self.slots[slot];
        if let Some(&set) = state.cached.get(&key) {
            return Ok(set);
        }

        let set = state.draw.take(&self.device, pipelines.draw_set_layout(), false)?;
        let (payload, draws, extra) = match geometry {
            Geometry::Quad => (buffers.quads, buffers.draws, buffers.gradients),
            Geometry::Shadow => (buffers.shadows, buffers.draws, buffers.empty),
            Geometry::Image => (buffers.images, buffers.draws, buffers.gradients),
            Geometry::Glyph => (buffers.glyphs, buffers.glyph_draws, buffers.glyph_clips),
            Geometry::Material => (buffers.materials, buffers.draws, buffers.empty),
        };
        let data = [globals, payload, buffers.clips, draws, extra, buffers.spatial, projection, buffers.headers].map(buffer_info);
        let views = [sampled(images.atlas), vk::DescriptorImageInfo::default().sampler(images.sampler), sampled(images.layer)];
        let writes = [
            buffer_write(set, 0, vk::DescriptorType::UNIFORM_BUFFER, &data[0]),
            image_write(set, 1, vk::DescriptorType::SAMPLED_IMAGE, &views[0]),
            buffer_write(set, 2, vk::DescriptorType::STORAGE_BUFFER, &data[1]),
            image_write(set, 3, vk::DescriptorType::SAMPLER, &views[1]),
            image_write(set, 4, vk::DescriptorType::SAMPLED_IMAGE, &views[2]),
            buffer_write(set, 5, vk::DescriptorType::STORAGE_BUFFER, &data[2]),
            buffer_write(set, 6, vk::DescriptorType::STORAGE_BUFFER, &data[3]),
            buffer_write(set, 7, vk::DescriptorType::STORAGE_BUFFER, &data[4]),
            buffer_write(set, 8, vk::DescriptorType::STORAGE_BUFFER, &data[5]),
            buffer_write(set, 9, vk::DescriptorType::UNIFORM_BUFFER, &data[6]),
            buffer_write(set, 10, vk::DescriptorType::STORAGE_BUFFER, &data[7]),
        ];
        // SAFETY: The ring waited for this slot before beginning. This set has
        // yet to be bound in the current command buffer.
        unsafe { self.device.raw().update_descriptor_sets(&writes, &[]) };
        state.cached.insert(key, set);
        Ok(set)
    }

    pub(super) fn resolve(&mut self, slot: usize, source: vk::ImageView, pipelines: &Pipelines) -> Result<vk::DescriptorSet, String> {
        let set = self.slots[slot].resolve.take(&self.device, pipelines.resolve_set_layout(), true)?;
        let info = sampled(source);
        let write = image_write(set, 0, vk::DescriptorType::SAMPLED_IMAGE, &info);
        // SAFETY: This slot is idle and the set has yet to be bound.
        unsafe { self.device.raw().update_descriptor_sets(&[write], &[]) };
        Ok(set)
    }
}

impl Drop for Descriptors {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            for pool in slot.draw.pools.drain(..).chain(slot.resolve.pools.drain(..)) {
                // SAFETY: The owner drops the frame ring and waits for the queue first.
                unsafe { self.device.raw().destroy_descriptor_pool(pool, None) };
            }
        }
    }
}

pub(super) struct DrawInputs {
    pub(super) buffers: Buffers,
    pub(super) globals: BufferSlice,
    pub(super) projection: Option<BufferSlice>,
    pub(super) images: Images,
}

fn buffer_info(slice: BufferSlice) -> vk::DescriptorBufferInfo {
    vk::DescriptorBufferInfo::default().buffer(slice.buffer).offset(slice.offset).range(slice.size)
}

pub(super) fn sampled(view: vk::ImageView) -> vk::DescriptorImageInfo {
    vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
}

fn buffer_write(
    set: vk::DescriptorSet,
    binding: u32,
    kind: vk::DescriptorType,
    data: &vk::DescriptorBufferInfo,
) -> vk::WriteDescriptorSet<'_> {
    vk::WriteDescriptorSet::default().dst_set(set).dst_binding(binding).descriptor_type(kind).buffer_info(std::slice::from_ref(data))
}

fn image_write(
    set: vk::DescriptorSet,
    binding: u32,
    kind: vk::DescriptorType,
    data: &vk::DescriptorImageInfo,
) -> vk::WriteDescriptorSet<'_> {
    vk::WriteDescriptorSet::default().dst_set(set).dst_binding(binding).descriptor_type(kind).image_info(std::slice::from_ref(data))
}
