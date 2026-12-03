use crate::{GpuContext, VulkanError, assets::DescriptorImages, context::Device, glyphs::WindowGlyphs, memory::Buffer};
use ash::vk;
use bytemuck::Pod;
use octara_render::{GpuScene, abi::*};
use std::sync::Arc;

mod segments;
use segments::Segments;

pub(crate) struct SceneBuffers {
    pub(crate) root: Buffer,
    pub(crate) descriptors: DescriptorImages,
    pub(crate) glyphs: WindowGlyphs,
    pub(crate) opaque: Buffer,
    pub(crate) slots: [SpatialSlot; 2],
    pub(crate) params: SceneRoot,
    pub(crate) prefixes: crate::prefix::PrefixState,
    pub(crate) cells: u32,
    pub(crate) committed_scene: Option<(u64, u64)>,
    pages: Buffer,
    pub(crate) segments: Segments,
    segment_table: Buffer,
    order: Buffer,
    spatial: Buffer,
    spatial_extras: Buffer,
    chunks: Buffer,
    tracks: Buffer,
    track_velocities: Buffer,
    track_values: Buffer,
    anchor: Buffer,
    scrollbars: Buffer,
    paragraphs: Buffer,
    spans: Buffer,
    code_grids: Buffer,
    selections: Buffer,
    backdrop_parameters: Buffer,
    premultiplied: Buffer,
    bands: Buffer,
    curves: Buffer,
    indices: Buffer,
    curve_table: Buffer,
    alpha: Buffer,
    uploaded: Vec<u64>,
    pending_uploads: Vec<(usize, u64)>,
    order_revision: u64,
}

pub(crate) struct SpatialSlot {
    pub(crate) world: Buffer,
    pub(crate) feedback: Buffer,
    pub(crate) frame: u64,
    pub(crate) epoch: u64,
    pub(crate) count: usize,
}

impl SpatialSlot {
    fn new(device: &Arc<Device>) -> Result<Self, VulkanError> {
        Ok(Self {
            world: mapped(device, size_of::<WorldSpatial>())?,
            feedback: mapped(device, size_of::<GpuFrameFeedback>())?,
            frame: 0,
            epoch: 0,
            count: 0,
        })
    }
}

impl SceneBuffers {
    pub(crate) fn new(context: &GpuContext) -> Result<Self, VulkanError> {
        let d = &context.device;
        let opaque = Buffer::new(d, 64, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::INDIRECT_BUFFER, false)?;
        let alpha = Buffer::new(d, 16, vk::BufferUsageFlags::STORAGE_BUFFER, false)?;
        let root = mapped(d, size_of::<SceneRoot>())?;
        let slots = [SpatialSlot::new(d)?, SpatialSlot::new(d)?];
        let defaults = SceneRoot {
            visible_opaque_ptr: opaque.address,
            visible_alpha_ptr: alpha.address,
            focused_spatial_id: NO_SPATIAL_NODE,
            prev_focused_spatial_id: NO_SPATIAL_NODE,
            hovered_spatial_id: NO_SPATIAL_NODE,
            ..SceneRoot::default()
        };
        Ok(Self {
            root,
            descriptors: DescriptorImages::new(context)?,
            glyphs: WindowGlyphs::new(context)?,
            opaque,
            alpha,
            slots,
            params: defaults,
            prefixes: crate::prefix::PrefixState::default(),
            cells: 0,
            committed_scene: None,
            pages: mapped(d, 0)?,
            segments: Segments::default(),
            segment_table: mapped(d, size_of::<SegmentTable>())?,
            order: mapped(d, 0)?,
            spatial: mapped(d, 0)?,
            spatial_extras: mapped(d, 0)?,
            chunks: mapped(d, 0)?,
            tracks: mapped(d, 0)?,
            track_velocities: mapped(d, 0)?,
            track_values: mapped(d, 0)?,
            anchor: mapped(d, 0)?,
            scrollbars: mapped(d, 0)?,
            paragraphs: mapped(d, 0)?,
            spans: mapped(d, 0)?,
            code_grids: mapped(d, 0)?,
            selections: mapped(d, 0)?,
            backdrop_parameters: mapped(d, 0)?,
            premultiplied: mapped(d, 0)?,
            bands: mapped(d, 0)?,
            curves: mapped(d, 0)?,
            indices: mapped(d, 0)?,
            curve_table: mapped(d, size_of::<CurveTable>())?,
            uploaded: Vec::new(),
            pending_uploads: Vec::new(),
            order_revision: 0,
        })
    }

    pub(crate) fn update(&mut self, context: &Arc<GpuContext>, scene: &GpuScene) -> Result<(), VulkanError> {
        let device = &context.device;
        if scene.spatial_nodes.iter().any(|node| node.extra_id != NO_SPATIAL_EXTRA && node.extra_id as usize >= scene.spatial_extras.len())
        {
            return Err(VulkanError::Invalid("a Vulkan spatial node references a missing extra"));
        }
        let identity = (scene.id(), scene.scene_revision());
        let new_scene = self.committed_scene.is_none_or(|previous| previous.0 != identity.0);
        let page_changes = self.committed_scene != Some(identity);
        self.glyphs.update(context, scene)?;
        if page_changes {
            self.prepare_pages(context, scene, new_scene)?;
        }
        self.params.glyph_table_ptr = self.glyphs.frame.address;
        self.params.spatial_nodes_ptr = put(device, &mut self.spatial, &scene.spatial_nodes)?;
        self.params.spatial_extras_ptr = put(device, &mut self.spatial_extras, &scene.spatial_extras)?;
        self.params.tracks_ptr =
            grow(device, &mut self.tracks, size_of::<GpuMotionTrack>() * scene.tracks.len(), true, vk::BufferUsageFlags::STORAGE_BUFFER)?.0;
        self.params.track_velocities_ptr = grow(
            device,
            &mut self.track_velocities,
            size_of::<[f32; 4]>() * scene.tracks.len(),
            true,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?
        .0;
        for (index, track) in scene.tracks.iter().enumerate() {
            self.tracks.write_at(index * size_of::<GpuMotionTrack>(), &[track.gpu_descriptor()]);
            self.track_velocities.write_at(index * size_of::<[f32; 4]>(), &[track.velocity]);
        }
        self.params.anchors_ptr = put(device, &mut self.anchor, &scene.anchors)?;
        self.params.scrollbars_ptr = put(device, &mut self.scrollbars, &scene.scrollbars)?;
        self.params.paragraphs_ptr = put(device, &mut self.paragraphs, &scene.paragraphs)?;
        self.params.word_spans_ptr = put(device, &mut self.spans, &scene.word_spans)?;
        self.params.code_grids_ptr = put(device, &mut self.code_grids, &scene.code_grids)?;
        self.params.selections_ptr = put(device, &mut self.selections, &scene.selections)?;
        self.params.backdrop_parameters_ptr = put(device, &mut self.backdrop_parameters, &scene.backdrop_parameters)?;
        self.params.track_values_ptr =
            grow(device, &mut self.track_values, size_of::<[f32; 4]>() * scene.tracks.len(), true, vk::BufferUsageFlags::STORAGE_BUFFER)?.0;
        self.params.spatial_node_count = scene.spatial_nodes.len() as u32;
        self.params.active_track_count = scene.tracks.len() as u32;
        self.params.anchor_count = scene.anchors.len() as u32;
        self.params.scrollbar_count = scene.scrollbars.len() as u32;
        self.params.dirty_paragraph_count = scene.paragraphs.len() as u32;
        self.params.code_grid_count = scene.code_grids.len() as u32;
        self.params.selection_count = scene.selections.len() as u32;
        self.params.max_spatial_depth = scene.spatial_nodes.iter().map(|node| u32::from(node.depth)).max().unwrap_or(0);
        self.params.flags = scene.flags;
        (self.params.prefix_lists_ptr, self.params.prefix_list_count) = self.prefixes.update(device, &scene.prefix_lists)?;
        self.cells = scene.code_grids.iter().map(|grid| grid.rows.saturating_mul(grid.cols)).max().unwrap_or(0);

        let bytes = size_of::<WorldSpatial>() * scene.spatial_nodes.len().max(1);
        for slot in &mut self.slots {
            if grow(device, &mut slot.world, bytes, true, vk::BufferUsageFlags::STORAGE_BUFFER)?.1 {
                slot.frame = 0;
                slot.epoch = 0;
                slot.count = 0;
            }
        }
        self.committed_scene = Some(identity);
        Ok(())
    }

    /// Call only after the capture submission has retired.
    pub(crate) unsafe fn paragraph_heights(&self) -> Vec<f32> {
        // SAFETY: The capture owner guarantees the last reflow cannot still be writing this table.
        unsafe { self.paragraphs.read::<ParagraphDesc>(self.params.dirty_paragraph_count as usize) }
            .iter()
            .map(|paragraph| paragraph.out_height_px)
            .collect()
    }

    fn prepare_pages(&mut self, context: &Arc<GpuContext>, scene: &GpuScene, new_scene: bool) -> Result<(), VulkanError> {
        let device = &context.device;
        if !scene.chunk_bounds.is_empty()
            && scene.page_order().iter().any(|id| {
                let chunk = scene.page_descs()[id.index() as usize].chunk_id;
                chunk != u32::MAX && chunk as usize >= scene.chunk_bounds.len()
            })
        {
            return Err(VulkanError::Invalid("a Vulkan page references a missing chunk bound"));
        }
        let assets = self.descriptors.prepare(context, scene, &self.glyphs.images)?;
        self.params.bindless_textures_ptr = put(device, &mut self.premultiplied, &assets.premultiplied)?;
        self.params.chunk_bounds_ptr = put(device, &mut self.chunks, &scene.chunk_bounds)?;
        if new_scene || self.order_revision != scene.order_revision() {
            self.params.page_order_ptr = put(device, &mut self.order, scene.page_order())?;
            self.order_revision = scene.order_revision();
        }
        self.params.page_order_count = scene.page_order().len() as u32;
        let layout = indirect_words(self.params.page_order_count);
        self.params.visible_opaque_ptr = grow(
            device,
            &mut self.opaque,
            (layout + 16) * 4,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::INDIRECT_BUFFER,
        )?
        .0;
        self.params.visible_alpha_ptr = grow(
            device,
            &mut self.alpha,
            self.params.page_order_count as usize * PRIMS_PER_PAGE * 4,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?
        .0;
        let table = CurveTable {
            bands_ptr: put(device, &mut self.bands, &scene.curves.bands)?,
            curves_ptr: put(device, &mut self.curves, &scene.curves.curves)?,
            indices_ptr: put(device, &mut self.indices, &scene.curves.indices)?,
            _pad: 0,
        };
        self.curve_table.write(&[table]);
        self.params.curve_bands_ptr = self.curve_table.address;

        let segment_table = self.segments.resize(device, scene.segment_count())?;
        self.segment_table.write(&[segment_table]);
        self.params.segment_table_ptr = self.segment_table.address;
        let pages = scene.page_descs();
        let (address, grew) = grow(device, &mut self.pages, size_of_val(pages), true, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        self.params.page_descs_ptr = address;
        if grew || new_scene {
            self.pages.write(pages);
        }
        if new_scene {
            self.uploaded.clear();
        }
        self.uploaded.resize(pages.len(), 0);
        let staging_bytes = scene
            .page_order()
            .iter()
            .filter_map(|&id| {
                let index = id.index() as usize;
                let page = pages[index];
                (self.uploaded[index] != scene.page_revision(id) && self.segments.needs_transfer(page.segment_index()))
                    .then_some(page.primitive_count() * (size_of::<PrimHeader>() + size_of::<PrimPayload>()))
            })
            .sum();
        self.segments.prepare_upload(device, staging_bytes)?;
        self.pending_uploads.clear();
        for &id in scene.page_order() {
            let index = id.index() as usize;
            let revision = scene.page_revision(id);
            if self.uploaded[index] == revision {
                continue;
            }
            let page = pages[index];
            let original = scene.segment(page.segment_index()).expect("page has segment");
            let header_start = page.page_in_segment as usize * PRIMS_PER_PAGE;
            let payload_start = page.payload_page_slot as usize * PRIMS_PER_PAGE;
            self.segments.write_headers(
                page.segment_index(),
                header_start * size_of::<PrimHeader>(),
                &original.headers()[header_start..header_start + page.primitive_count()],
            )?;
            self.segments.write_payloads(
                page.segment_index(),
                payload_start * size_of::<PrimPayload>(),
                &original.payloads()[payload_start..payload_start + page.primitive_count()],
            )?;
            self.pages.write_at(index * size_of::<PrimPageDesc>(), &[page]);
            if self.segments.needs_transfer(page.segment_index()) {
                self.pending_uploads.push((index, revision));
            } else {
                self.uploaded[index] = revision;
            }
        }
        Ok(())
    }

    pub(crate) fn uploads_submitted(&mut self) {
        self.segments.submitted();
        for (index, revision) in self.pending_uploads.drain(..) {
            self.uploaded[index] = revision;
        }
    }
}

pub(crate) fn indirect_words(pages: u32) -> usize {
    pages as usize * (3 * PRIMS_PER_PAGE + 8)
}

fn mapped(device: &Arc<Device>, bytes: usize) -> Result<Buffer, VulkanError> {
    Buffer::new(device, bytes as u64, vk::BufferUsageFlags::STORAGE_BUFFER, true)
}

fn grow(
    device: &Arc<Device>,
    buffer: &mut Buffer,
    bytes: usize,
    mapped: bool,
    usage: vk::BufferUsageFlags,
) -> Result<(u64, bool), VulkanError> {
    let grew = buffer.size < bytes as u64;
    if grew {
        *buffer = Buffer::new(device, bytes.next_power_of_two() as u64, usage, mapped)?;
    }
    Ok((buffer.address, grew))
}

fn put<T: Pod>(device: &Arc<Device>, buffer: &mut Buffer, values: &[T]) -> Result<u64, VulkanError> {
    let (address, _) = grow(device, buffer, size_of_val(values), true, vk::BufferUsageFlags::STORAGE_BUFFER)?;
    buffer.write(values);
    Ok(if values.is_empty() { 0 } else { address })
}
