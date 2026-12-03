mod buffers;
mod mapped;
mod prefix;
pub(crate) mod primitives;

pub(crate) use buffers::SceneBuffers;
pub(crate) use prefix::PrefixLists;

use self::primitives::{GlyphBinding, NO_DYNAMIC_PAGE};
use crate::{
    GpuContext, MetalError, assets::TextureSlot, compute::ComputeCounts, glyphs::GlyphBuffers, residency::Residency, target::Buffer,
};
use bytemuck::{Pod, cast_slice};
use objc2_metal::MTLBuffer;
use octara_core::model::image::ExternalTextureHandle;
use octara_render::{
    abi::*,
    pages::{GpuScene, PageId, SceneFontInstance, SceneReadFence, SceneTexture},
};
use std::{ptr, sync::Arc};

pub(crate) struct SceneUpload {
    pub(crate) revision: u64,
    pub(crate) expansion_revision: u64,
    pub(crate) buffers: SceneBuffers,
    pub(crate) compute_counts: ComputeCounts,
    pub(crate) prefix_lists: Option<Arc<PrefixLists>>,
    pub(crate) flags: u32,
    pub(crate) page_count: u32,
    pub(crate) texture_table: Buffer,
    pub(crate) leases: Arc<TextureLeases>,
    pub(crate) glyphs: Option<Arc<GlyphBuffers>>,
    pub(crate) external: Vec<ExternalTextureHandle>,
    pub(crate) readers: Option<SceneReadFence>,
    scene_id: Option<u64>,
    texture_owner: u64,
    page_data_revision: u64,
    page_geometry_revision: u64,
    order_revision: u64,
    source_textures: Vec<SceneTexture>,
    source_fonts: Vec<SceneFontInstance>,
    glyph_bindings: Vec<GlyphBinding>,
    uploaded_page_revisions: Vec<u64>,
    texture_ids: Vec<u32>,
    dynamic_pages: Vec<u32>,
    next_dynamic_pages: Vec<u32>,
    snapshots: [Vec<u8>; buffers::SCENE_TABLE_COUNT],
}

#[derive(Default)]
pub(crate) struct TextureLeases {
    textures: Vec<Arc<TextureSlot>>,
}

impl TextureLeases {
    pub(crate) fn bindless_texture(&self, index: usize) -> Option<octara_render::extensions::BindlessTextureHandle> {
        self.textures.get(index).map(|slot| octara_render::extensions::BindlessTextureHandle(slot.index))
    }
}

impl SceneUpload {
    pub(crate) fn new(context: &GpuContext, residency: &mut Residency) -> Result<Self, MetalError> {
        let buffers = SceneBuffers::new(context.device(), residency)?;
        let texture_table = context.legacy().assets.lock().expect("Metal assets").table().clone();
        static NEXT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(Self {
            revision: 0,
            expansion_revision: 0,
            buffers,
            compute_counts: ComputeCounts::default(),
            prefix_lists: None,
            flags: 0,
            page_count: 0,
            texture_table,
            leases: Arc::new(TextureLeases::default()),
            glyphs: None,
            external: Vec::new(),
            readers: None,
            scene_id: None,
            texture_owner: NEXT_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            page_data_revision: 0,
            page_geometry_revision: 0,
            order_revision: 0,
            source_textures: Vec::new(),
            source_fonts: Vec::new(),
            glyph_bindings: Vec::new(),
            uploaded_page_revisions: Vec::new(),
            texture_ids: Vec::new(),
            dynamic_pages: Vec::new(),
            next_dynamic_pages: Vec::new(),
            snapshots: std::array::from_fn(|_| Vec::new()),
        })
    }

    pub(crate) fn geometry_changed(&self, scene: &GpuScene) -> bool {
        self.scene_id != Some(scene.id()) || self.page_geometry_revision != scene.page_geometry_revision()
    }

    pub(crate) fn order_changed(&self, scene: &GpuScene) -> bool {
        self.scene_id != Some(scene.id()) || self.order_revision != scene.order_revision()
    }

    pub(crate) fn update(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        let device = context.device();
        let same_scene = self.scene_id == Some(scene.id());
        let identity = [SpatialNode::default()];
        let spatial = if scene.spatial_nodes.is_empty() { &identity[..] } else { &scene.spatial_nodes };
        let depth = validate_spatial(spatial, &scene.spatial_extras, &scene.chunk_bounds)?;
        validate_curves(scene)?;
        let prefix_changed = self.prefix_lists.as_ref().map_or(&[][..], |lists| &lists.inputs) != scene.prefix_lists.as_slice();
        let next_prefix = if prefix_changed && !scene.prefix_lists.is_empty() {
            Some(Arc::new(PrefixLists::new(device, &scene.prefix_lists)?))
        } else {
            None
        };
        let mut buffers = self.buffers.resized(device, scene, spatial)?;
        let new_textures = self.source_textures != scene.textures;
        let new_fonts = self.source_fonts != scene.fonts;
        let mut leases = None;
        if new_textures || !same_scene {
            let mut next = TextureLeases::default();
            let mut assets = context.legacy().assets.lock().expect("Metal assets");
            assets.reap();
            assets.load(|assets| {
                for (position, texture) in scene.textures.iter().enumerate() {
                    next.textures.push(assets.image(device, texture, self.texture_owner, position)?);
                }
                Ok(())
            })?;
            self.texture_ids.clear();
            self.texture_ids.extend(next.textures.iter().map(|slot| slot.index));
            leases = Some(next);
        }
        let reordered = self.order_changed(scene);
        let rebuild_glyphs = !same_scene || new_fonts;
        if rebuild_glyphs {
            self.uploaded_page_revisions.clear();
        }
        let portable_changes =
            self.page_data_revision != scene.page_data_revision() && buffers.segments.iter().flatten().any(|segment| !segment.is_direct());
        let dirty_pages = rebuild_glyphs || reordered || self.geometry_changed(scene) || portable_changes;
        let changed_pages: Vec<_> = if dirty_pages {
            scene
                .page_order()
                .iter()
                .copied()
                .filter(|&id| {
                    rebuild_glyphs || self.uploaded_page_revisions.get(id.index() as usize).copied() != Some(scene.page_revision(id))
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut outlines = self.glyphs.clone().filter(|_| !rebuild_glyphs);
        if scene.fonts.is_empty() {
            self.glyph_bindings.clear();
        } else if !changed_pages.is_empty() || rebuild_glyphs {
            if rebuild_glyphs {
                self.glyph_bindings.clear();
            }
            self.glyph_bindings.resize(scene.page_descs().len() * PRIMS_PER_PAGE, GlyphBinding::MISSING);
            let mut cache = context.legacy().glyphs.outlines.lock().expect("Metal glyph outlines");
            let font_ids = cache.resolve_fonts(&scene.fonts);
            let requests = glyph_requests(scene, &changed_pages, &font_ids)?;
            if !requests.is_empty() {
                outlines = cache.prepare(device, &context.legacy().assets, requests)?;
            }
            for &id in &changed_pages {
                let first = id.index() as usize * PRIMS_PER_PAGE;
                let row = &mut self.glyph_bindings[first..first + PRIMS_PER_PAGE];
                row.fill(GlyphBinding::MISSING);
                for (slot, (header, payload)) in page_primitives(scene, id)?.enumerate() {
                    if header.kind() == Some(PrimKind::GlyphPrim) {
                        let glyph = GlyphPayload::from(payload);
                        let face = font_ids[glyph.font_id as usize];
                        let (outline, texture) = cache.binding(face, glyph.glyph_id);
                        row[slot] = GlyphBinding { outline, texture };
                    }
                }
            }
        }

        let dynamic_count = primitives::dynamic_pages(scene, &mut self.next_dynamic_pages)?;
        let remapped_dynamic = !same_scene || self.next_dynamic_pages != self.dynamic_pages;
        buffers.primitives.reserve(
            device,
            self.texture_ids.len(),
            self.glyph_bindings.len(),
            self.next_dynamic_pages.len(),
            dynamic_count,
        )?;

        for &id in &changed_pages {
            validate_page(scene, id, spatial.len())?;
        }

        let descs_changed = !ptr::eq(&*self.buffers.page_descs, &*buffers.page_descs);
        self.buffers.rebind(residency, &buffers);
        if descs_changed || !same_scene {
            write(&buffers.page_descs, 0, scene.page_descs());
        }
        if reordered {
            write(&buffers.page_order, 0, scene.page_order());
            self.order_revision = scene.order_revision();
        }
        let expansion_inputs = buffers.write_tables(&self.buffers, &mut self.snapshots, scene, spatial);
        let reset_dynamic = remapped_dynamic || expansion_inputs;
        let mut expanded_pages = reset_dynamic;
        if remapped_dynamic && dynamic_count != 0 {
            write(&buffers.primitives.dynamic_pages, 0, &self.next_dynamic_pages);
        }
        if reset_dynamic {
            buffers.primitives.clear_output(0, dynamic_count);
        }
        if new_textures || !same_scene {
            write(&buffers.primitives.textures, 0, &self.texture_ids);
        }
        let glyph_buffer_changed = !ptr::eq(&*buffers.primitives.glyphs, &*self.buffers.primitives.glyphs);
        if glyph_buffer_changed || rebuild_glyphs {
            write(&buffers.primitives.glyphs, 0, &self.glyph_bindings);
        }
        if self.uploaded_page_revisions.len() < scene.page_descs().len() {
            self.uploaded_page_revisions.resize(scene.page_descs().len(), 0);
        } else {
            self.uploaded_page_revisions.truncate(scene.page_descs().len());
        }
        for id in changed_pages {
            let index = id.index() as usize;
            let mut descriptor = scene.page_descs()[index];
            if descriptor.chunk_id as usize >= scene.chunk_bounds.len() {
                descriptor.chunk_id = u32::MAX;
            }
            let segment = buffers.segments[descriptor.segment_index()].as_ref().expect("bound Metal segment");
            let source = scene.segment(descriptor.segment_index()).expect("allocated scene segment");
            segment.copy_portable_page(source, descriptor);
            write(&buffers.page_descs, index, &[descriptor]);
            if !self.glyph_bindings.is_empty() && !glyph_buffer_changed && !rebuild_glyphs {
                let first = index * PRIMS_PER_PAGE;
                write(&buffers.primitives.glyphs, first, &self.glyph_bindings[first..first + PRIMS_PER_PAGE]);
            }
            self.uploaded_page_revisions[index] = scene.page_revision(id);
            let offset = self.next_dynamic_pages.get(index).copied().unwrap_or(NO_DYNAMIC_PAGE);
            if offset != NO_DYNAMIC_PAGE {
                expanded_pages = true;
                if !reset_dynamic {
                    buffers.primitives.clear_output(offset as usize, PRIMS_PER_PAGE);
                }
            }
        }
        buffers.primitives.publish(self.texture_ids.len(), self.glyph_bindings.len(), scene.page_descs().len(), dynamic_count);
        std::mem::swap(&mut self.dynamic_pages, &mut self.next_dynamic_pages);
        if new_fonts {
            self.source_fonts.clone_from(&scene.fonts);
        }
        if let Some(leases) = leases {
            self.leases = Arc::new(leases);
        }
        if self.glyphs.as_deref().map(ptr::from_ref) != outlines.as_deref().map(ptr::from_ref) {
            if let Some(old) = &self.glyphs {
                old.remove_residency(residency);
            }
            if let Some(new) = &outlines {
                new.add_residency(residency);
            }
            self.glyphs = outlines;
        }
        if new_textures {
            self.source_textures.clone_from(&scene.textures);
            self.external.clear();
            self.external.extend(scene.textures.iter().filter_map(|texture| match texture {
                SceneTexture::External(handle) | SceneTexture::Stream(Some(handle)) => Some(handle.clone()),
                SceneTexture::Pixels(_) | SceneTexture::Stream(None) => None,
            }));
        }
        buffers.write_motion(&self.buffers, self.compute_counts.tracks as usize, &scene.tracks);
        if reordered || expanded_pages {
            self.expansion_revision += 1;
        }
        if prefix_changed {
            if let Some(previous) = &self.prefix_lists {
                previous.remove_residency(residency);
            }
            if let Some(next) = &next_prefix {
                next.add_residency(residency);
            }
            self.prefix_lists = next_prefix;
        }
        self.compute_counts = ComputeCounts {
            prefix_lists: scene.prefix_lists.len() as u32,
            largest_prefix_list_blocks: self.prefix_lists.as_ref().map_or(0, |lists| lists.largest_block_count),
            tracks: scene.tracks.len() as u32,
            spatial_nodes: spatial.len() as u32,
            max_spatial_depth: depth as u32,
            anchors: scene.anchors.len() as u32,
            scrollbars: scene.scrollbars.len() as u32,
            paragraphs: scene.paragraphs.len() as u32,
            reveal_paragraphs: if scene.paragraphs.iter().any(|paragraph| paragraph.reveal_track_id != NO_TRACK) {
                scene.paragraphs.len() as u32
            } else {
                0
            },
            code_grids: scene.code_grids.len() as u32,
            largest_code_grid: scene.code_grids.iter().map(|grid| grid.rows.saturating_mul(grid.cols)).max().unwrap_or(0),
            selections: scene.selections.len() as u32,
        };
        self.flags = scene.flags;
        self.page_count = scene.page_order().len() as u32;
        self.buffers = buffers;
        self.scene_id = Some(scene.id());
        self.readers = Some(scene.gpu_read_fence());
        self.page_data_revision = scene.page_data_revision();
        self.page_geometry_revision = scene.page_geometry_revision();
        self.revision += 1;
        residency.commit();
        Ok(())
    }
}

fn page_primitives(scene: &GpuScene, id: PageId) -> Result<impl Iterator<Item = (PrimHeader, PrimPayload)> + '_, MetalError> {
    let page = scene.page_descs()[id.index() as usize];
    let segment = scene.segment(page.segment_index()).ok_or("Metal scene page has no segment")?;
    let headers = page.page_in_segment as usize * PRIMS_PER_PAGE;
    let payloads = page.payload_page_slot as usize * PRIMS_PER_PAGE;
    Ok(segment.headers()[headers..headers + page.primitive_count()]
        .iter()
        .map(move |&header| (header, segment.payloads()[payloads + header.payload_slot as usize])))
}

fn validate_page(scene: &GpuScene, id: PageId, spatial_count: usize) -> Result<(), MetalError> {
    let page = scene.page_descs()[id.index() as usize];
    if page.spatial_id as usize >= spatial_count {
        return Err("GPU page references an invalid spatial node".into());
    }
    if page.chunk_id != u32::MAX && page.chunk_id as usize >= scene.chunk_bounds.len() && !scene.chunk_bounds.is_empty() {
        return Err("GPU page references an invalid chunk".into());
    }
    for (header, payload) in page_primitives(scene, id)? {
        if header.spatial_id as usize >= spatial_count {
            return Err("GPU primitive references an invalid spatial node".into());
        }
        match header.kind().ok_or("Unknown GPU primitive kind")? {
            PrimKind::SolidOpaque | PrimKind::RoundedQuad if header.kind_and_flags & PRIM_LINEAR_GRADIENT == 0 => {
                let quad = QuadPayload::from(payload);
                if quad.texture != NO_TEXTURE && quad.texture as usize >= scene.textures.len() {
                    return Err("Primitive references an unknown texture".into());
                }
            }
            PrimKind::GlyphPrim if scene.fonts.is_empty() => {
                return Err("Metal glyph references a missing font instance".into());
            }
            PrimKind::AnalyticCurve => {
                let curve = CurvePayload::from(payload);
                let start = curve.first_band as usize;
                let count = curve.band_count as usize;
                if count == 0 || count > 32 || scene.curves.bands.get(start..start + count * 2).is_none() {
                    return Err("Primitive references an invalid set of curve bands".into());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_spatial(nodes: &[SpatialNode], extras: &[SpatialExtra], chunks: &[ChunkBounds]) -> Result<u16, MetalError> {
    let mut deepest = 0;
    for node in nodes {
        if node.parent != NO_SPATIAL_NODE && nodes.get(node.parent as usize).is_none_or(|parent| parent.depth >= node.depth) {
            return Err("Spatial parent must belong to an earlier spatial depth".into());
        }
        let cold_flags = SPATIAL_STICKY | SPATIAL_TRANSFORM_2D | SPATIAL_ROUNDED_CLIP;
        if node.flags & cold_flags != 0 && node.extra_id as usize >= extras.len() {
            return Err("GPU spatial node references a missing extra record".into());
        }
        deepest = deepest.max(node.depth);
    }
    if chunks.iter().any(|chunk| chunk.spatial_id as usize >= nodes.len()) {
        return Err("GPU chunk references a missing spatial node".into());
    }
    Ok(deepest)
}

fn glyph_requests(scene: &GpuScene, pages: &[PageId], fonts: &[usize]) -> Result<Vec<(usize, u32)>, MetalError> {
    let mut requests = Vec::new();
    for &id in pages {
        for (header, payload) in page_primitives(scene, id)? {
            if header.kind() == Some(PrimKind::GlyphPrim) {
                let glyph = GlyphPayload::from(payload);
                let face = *fonts.get(glyph.font_id as usize).ok_or("Metal glyph references a missing font instance")?;
                if glyph.font_size <= 0.0 || !glyph.font_size.is_finite() {
                    return Err("Metal glyph size must be finite and positive".into());
                }
                requests.push((face, glyph.glyph_id));
            }
        }
    }
    Ok(requests)
}

fn validate_curves(scene: &GpuScene) -> Result<(), MetalError> {
    let curves = &scene.curves;
    for band in &curves.bands {
        let start = band.first_index as usize;
        let count = band.index_count as usize;
        if start + count > curves.indices.len() {
            return Err("A curve band references an invalid set of curve indices".into());
        }
    }
    if curves.indices.iter().any(|&index| index as usize >= curves.curves.len()) {
        return Err("Scene curve index is outside the curve table".into());
    }
    Ok(())
}

pub(crate) fn write<T: Pod>(buffer: &Buffer, element_offset: usize, values: &[T]) {
    let bytes = cast_slice::<T, u8>(values);
    let offset = element_offset * size_of::<T>();
    assert!(offset + bytes.len() <= buffer.length(), "Metal scene upload fits its allocation");
    if !bytes.is_empty() {
        // The owning window has retired GPU readers before updating these non-overlapping bytes.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.contents().cast::<u8>().as_ptr().add(offset), bytes.len()) };
    }
}
