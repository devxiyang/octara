mod buffers;
mod prefix;

pub(crate) use buffers::SceneBuffers;
pub(crate) use prefix::PrefixLists;

use crate::{
    GpuContext, MetalError,
    assets::TextureSlot,
    compute::ComputeCounts,
    glyphs::{GlyphBuffers, OutlineCache},
    residency::Residency,
    target::Buffer,
};
use bytemuck::{Pod, cast_slice};
use objc2_metal::MTLBuffer;
use octara_model::image::ExternalTextureHandle;
use octara_render::{
    abi::*,
    pages::{GpuScene, PageId, SceneTexture},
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
    scene_id: Option<u64>,
    texture_owner: u64,
    page_revision: Vec<u64>,
    page_data_revision: u64,
    order_revision: u64,
    source_textures: Vec<SceneTexture>,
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

struct PageWrite {
    id: PageId,
    descriptor: PrimPageDesc,
    headers: [PrimHeader; PRIMS_PER_PAGE],
    payloads: [PrimPayload; PRIMS_PER_PAGE],
}

struct PreparedGlyphs<'a> {
    cache: &'a OutlineCache,
    fonts: &'a [usize],
}

impl SceneUpload {
    pub(crate) fn new(context: &GpuContext, residency: &mut Residency) -> Result<Self, MetalError> {
        let buffers = SceneBuffers::new(context.device(), residency)?;
        let texture_table = context.assets.lock().expect("Metal assets").table().clone();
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
            scene_id: None,
            texture_owner: NEXT_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            page_revision: Vec::new(),
            page_data_revision: 0,
            order_revision: 0,
            source_textures: Vec::new(),
            snapshots: std::array::from_fn(|_| Vec::new()),
        })
    }

    pub(crate) fn update(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        let device = context.device();
        let same_scene = self.scene_id == Some(scene.id());
        let identity = [SpatialNode {
            parent: NO_SPATIAL_NODE,
            base_opacity: 1.0,
            local_scale: [1.0; 2],
            track_offset_id: NO_TRACK,
            track_opacity_id: NO_TRACK,
            ..SpatialNode::default()
        }];
        let spatial = if scene.spatial_nodes.is_empty() { &identity[..] } else { &scene.spatial_nodes };
        let depth = validate_spatial(spatial, scene.chunk_bounds.as_slice())?;
        validate_curves(scene)?;
        let prefix_changed = self.prefix_lists.as_ref().map_or(&[][..], |lists| &lists.inputs) != scene.prefix_lists.as_slice();
        let next_prefix = if prefix_changed && !scene.prefix_lists.is_empty() {
            Some(Arc::new(PrefixLists::new(device, &scene.prefix_lists)?))
        } else {
            None
        };
        let buffers = self.buffers.resized(device, scene, spatial)?;
        let new_textures = self.source_textures != scene.textures;
        let mut every_page = !same_scene;
        let mut leases = None;
        if new_textures || !same_scene {
            let mut next = TextureLeases::default();
            let mut assets = context.assets.lock().expect("Metal assets");
            assets.reap();
            for (position, texture) in scene.textures.iter().enumerate() {
                next.textures.push(assets.image(device, texture, self.texture_owner, position)?);
            }
            every_page |= self.leases.textures.iter().zip(&next.textures).any(|(a, b)| a.index != b.index);
            every_page |= self.leases.textures.len() > next.textures.len();
            assets.commit();
            leases = Some(next);
        }
        let textures = leases.as_ref().map_or(self.leases.textures.as_slice(), |next| &next.textures);
        let reordered = !same_scene || self.order_revision != scene.order_revision();
        let dirty_pages = every_page || reordered || self.page_data_revision != scene.page_data_revision();
        let mut writes = Vec::new();
        let mut outlines = self.glyphs.clone().filter(|_| same_scene);
        if dirty_pages {
            let changed_pages: Vec<_> = scene
                .page_order()
                .iter()
                .copied()
                .filter(|&id| every_page || self.page_revision.get(id.index() as usize).copied() != Some(scene.page_revision(id)))
                .collect();
            let mut cache = (!scene.fonts.is_empty()).then(|| context.glyphs.outlines.lock().expect("Metal glyph outlines"));
            let font_ids = cache.as_mut().map_or_else(Vec::new, |cache| cache.resolve_fonts(&scene.fonts));
            if let Some(cache) = cache.as_mut() {
                let requests = glyph_requests(scene, &changed_pages, &font_ids)?;
                if !requests.is_empty() {
                    outlines = cache.prepare(device, &context.assets, requests)?;
                }
            }
            let glyphs = cache.as_deref().map(|cache| PreparedGlyphs { cache, fonts: &font_ids });
            for id in changed_pages {
                writes.push(PageWrite::new(scene, id, spatial.len(), textures, glyphs.as_ref())?);
            }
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
        if !same_scene {
            self.page_revision.clear();
        }
        self.page_revision.resize(scene.page_descs().len(), 0);
        let expanded_pages = writes.iter().any(|page| {
            page.descriptor.flags & PAGE_DYNAMIC_GEOMETRY != 0
                || page.headers[..page.descriptor.primitive_count()].iter().any(|header| header.kind() == Some(PrimKind::GlyphPrim))
        });
        for page in writes {
            let index = page.id.index() as usize;
            self.page_revision[index] = scene.page_revision(page.id);
            page.write(&buffers);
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
        let expansion_inputs = buffers.write_tables(&self.buffers, &mut self.snapshots, scene, spatial);
        if reordered || expanded_pages || expansion_inputs {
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
        self.page_data_revision = scene.page_data_revision();
        self.revision += 1;
        residency.commit();
        Ok(())
    }
}

impl PageWrite {
    fn new(
        scene: &GpuScene,
        id: PageId,
        spatial_count: usize,
        textures: &[Arc<TextureSlot>],
        glyphs: Option<&PreparedGlyphs<'_>>,
    ) -> Result<Self, MetalError> {
        let mut descriptor = scene.page_descs()[id.index() as usize];
        if descriptor.chunk_id as usize >= scene.chunk_bounds.len() {
            descriptor.chunk_id = u32::MAX;
        }
        if descriptor.spatial_id as usize >= spatial_count {
            return Err("GPU page references an invalid spatial node".into());
        }
        let count = descriptor.primitive_count();
        let segment = scene.segment(descriptor.segment_index()).ok_or("GPU page refers to a missing segment")?;
        let header_offset = descriptor.page_in_segment as usize * PRIMS_PER_PAGE;
        let payload_offset = descriptor.payload_page_slot as usize * PRIMS_PER_PAGE;
        let mut result =
            Self { id, descriptor, headers: [PrimHeader::default(); PRIMS_PER_PAGE], payloads: [PrimPayload::default(); PRIMS_PER_PAGE] };
        for (slot, source_header) in segment.headers()[header_offset..header_offset + count].iter().enumerate() {
            let mut header = *source_header;
            if header.spatial_id as usize >= spatial_count {
                return Err("GPU primitive references an invalid spatial node".into());
            }
            let mut payload = segment.payloads()[payload_offset + header.payload_slot as usize];
            prepare_primitive(scene, textures, glyphs, &mut header, &mut payload)?;
            header.payload_slot = slot as u32;
            result.headers[slot] = header;
            result.payloads[slot] = payload;
        }
        Ok(result)
    }

    fn write(self, buffers: &SceneBuffers) {
        let descriptor = self.descriptor;
        let segment = buffers.segments[descriptor.segment_index()].as_ref().expect("allocated segment");
        let count = descriptor.primitive_count();
        write(&segment.headers, descriptor.page_in_segment as usize * PRIMS_PER_PAGE, &self.headers[..count]);
        write(&segment.payloads, descriptor.payload_page_slot as usize * PRIMS_PER_PAGE, &self.payloads[..count]);
        write(&buffers.page_descs, self.id.index() as usize, &[descriptor]);
    }
}

fn validate_spatial(nodes: &[SpatialNode], chunks: &[ChunkBounds]) -> Result<u16, MetalError> {
    let mut deepest = 0;
    for node in nodes {
        if node.parent != NO_SPATIAL_NODE && nodes.get(node.parent as usize).is_none_or(|parent| parent.depth >= node.depth) {
            return Err("Spatial parent must belong to an earlier spatial depth".into());
        }
        deepest = deepest.max(node.depth);
    }
    if chunks.iter().any(|chunk| chunk.spatial_id as usize >= nodes.len()) {
        return Err("GPU chunk references a missing spatial node".into());
    }
    Ok(deepest)
}

fn prepare_primitive(
    scene: &GpuScene,
    textures: &[Arc<TextureSlot>],
    glyphs: Option<&PreparedGlyphs<'_>>,
    header: &mut PrimHeader,
    payload: &mut PrimPayload,
) -> Result<(), MetalError> {
    let kind = header.kind().ok_or("Unknown GPU primitive kind")?;
    match kind {
        PrimKind::SolidOpaque | PrimKind::RoundedQuad if header.kind_and_flags & PRIM_LINEAR_GRADIENT == 0 => {
            let quad: &mut QuadPayload = bytemuck::cast_mut(payload);
            if quad.texture != NO_TEXTURE {
                let source = textures.get(quad.texture as usize).ok_or("Primitive references an unknown texture")?;
                quad.texture = source.index;
            }
        }
        PrimKind::AnalyticCurve => {
            let curve = CurvePayload::from(*payload);
            let start = curve.first_band as usize;
            let count = curve.band_count as usize;
            if count == 0 || count > 32 || scene.curves.bands.get(start..start + count * 2).is_none() {
                return Err("Primitive references an invalid set of curve bands".into());
            }
        }
        PrimKind::GlyphPrim => {
            let glyph = GlyphPayload::from(*payload);
            let glyphs = glyphs.ok_or("Metal glyph references a missing font instance table")?;
            let face = *glyphs.fonts.get(glyph.font_id as usize).ok_or("Metal glyph references a missing font instance")?;
            let (prepared, flags) = glyphs.cache.prepare_payload(face, glyph);
            *payload = prepared;
            header.kind_and_flags |= PRIM_GLYPH_ORIGIN_CACHED | flags;
        }
        _ => {}
    }
    Ok(())
}

fn glyph_requests(scene: &GpuScene, pages: &[PageId], fonts: &[usize]) -> Result<Vec<(usize, u32)>, MetalError> {
    let mut requests = Vec::new();
    for &id in pages {
        let page = scene.page_descs()[id.index() as usize];
        let segment = scene.segment(page.segment_index()).ok_or("GPU page refers to a missing segment")?;
        let headers = page.page_in_segment as usize * PRIMS_PER_PAGE;
        let payloads = page.payload_page_slot as usize * PRIMS_PER_PAGE;
        for entry in &segment.headers()[headers..headers + page.primitive_count()] {
            if entry.kind() == Some(PrimKind::GlyphPrim) {
                let glyph = GlyphPayload::from(segment.payloads()[payloads + entry.payload_slot as usize]);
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
