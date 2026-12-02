use crate::{
    GpuContext, MetalError,
    assets::{Assets, TextureSlot},
    residency::Residency,
    target::{self, Buffer, Device},
};
use bytemuck::{Pod, cast_slice};
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLBuffer;
use octara_model::image::ExternalTextureHandle;
use octara_render::{
    abi::*,
    pages::{GpuScene, PageId, SceneTexture},
};
use std::{ptr, sync::Arc};

pub(crate) const PREMULTIPLIED: u32 = 1 << 30;
pub(crate) const MASK: u32 = 1 << 31;
const UNCLIPPED: [f32; 4] = [-f32::MAX, -f32::MAX, f32::MAX, f32::MAX];

pub(crate) struct SceneUpload {
    pub(crate) revision: u64,
    pub(crate) buffers: SceneBuffers,
    pub(crate) world: Vec<WorldSpatial>,
    pub(crate) draw: DrawCounts,
    pub(crate) flags: u32,
    pub(crate) page_count: u32,
    pub(crate) texture_table: u64,
    pub(crate) leases: Vec<Arc<TextureSlot>>,
    pub(crate) external: Vec<ExternalTextureHandle>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DrawCounts {
    pub(crate) solid: u32,
    pub(crate) cutout: u32,
    pub(crate) alpha: u32,
}

#[derive(Clone)]
pub(crate) struct SceneBuffers {
    pub(crate) segments: [Option<Segment>; MAX_SEGMENTS],
    pub(crate) segment_table: Buffer,
    pub(crate) page_descs: Buffer,
    pub(crate) page_order: Buffer,
    pub(crate) chunk_bounds: Buffer,
    pub(crate) spatial_nodes: Buffer,
    pub(crate) visible_opaque: Buffer,
    pub(crate) visible_alpha: Buffer,
    pub(crate) curve_table: Buffer,
    curve_bands: Buffer,
    curve_shapes: Buffer,
    curve_indices: Buffer,
}

#[derive(Clone)]
pub(crate) struct Segment {
    headers: Buffer,
    payloads: Buffer,
}

struct StagedPages {
    descriptors: Vec<PrimPageDesc>,
    order: Vec<u32>,
    headers: Vec<PrimHeader>,
    payloads: Vec<PrimPayload>,
    solid: Vec<u32>,
    cutout: Vec<u32>,
    alpha: Vec<u32>,
}

impl SceneUpload {
    pub(crate) fn new(context: &GpuContext, residency: &mut Residency) -> Result<Self, MetalError> {
        let device = context.device();
        let buffers = SceneBuffers {
            segments: std::array::from_fn(|_| None),
            segment_table: target::shared_buffer(device, size_of::<SegmentTable>())?,
            page_descs: target::shared_buffer(device, 0)?,
            page_order: target::shared_buffer(device, 0)?,
            chunk_bounds: target::shared_buffer(device, 0)?,
            spatial_nodes: target::shared_buffer(device, 0)?,
            visible_opaque: target::shared_buffer(device, 0)?,
            visible_alpha: target::shared_buffer(device, 0)?,
            curve_table: target::shared_buffer(device, size_of::<CurveTable>())?,
            curve_bands: target::shared_buffer(device, 0)?,
            curve_shapes: target::shared_buffer(device, 0)?,
            curve_indices: target::shared_buffer(device, 0)?,
        };
        for buffer in buffers.all() {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        write(&buffers.segment_table, 0, &[SegmentTable::default()]);
        write(&buffers.curve_table, 0, &[CurveTable::default()]);
        let assets = context.assets.lock().expect("Metal assets");
        Ok(Self {
            revision: 0,
            buffers,
            world: Vec::new(),
            draw: DrawCounts::default(),
            flags: 0,
            page_count: 0,
            texture_table: assets.table_address(),
            leases: Vec::new(),
            external: Vec::new(),
        })
    }

    pub(crate) fn update(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        let device = context.device();
        let mut assets = context.assets.lock().expect("Metal assets");
        assets.reap();
        let world = make_world(&scene.spatial_nodes)?;
        validate_curves(scene)?;
        let mut leases = Vec::new();
        let external = scene
            .textures
            .iter()
            .filter_map(|texture| match texture {
                SceneTexture::External(handle) => Some(handle.clone()),
                SceneTexture::Pixels(_) => None,
            })
            .collect();
        for source in &scene.textures {
            leases.push(assets.image(device, source)?);
        }
        let pages = StagedPages::from_scene(device, scene, &world, &mut assets, &mut leases)?;
        let buffers = self.buffers.resized(device, scene, &pages)?;
        self.buffers.rebind(residency, &buffers);
        pages.write(&buffers);
        write(&buffers.chunk_bounds, 0, &scene.chunk_bounds);
        write(&buffers.spatial_nodes, 0, &scene.spatial_nodes);
        write(&buffers.curve_bands, 0, &scene.curves.bands);
        write(&buffers.curve_shapes, 0, &scene.curves.curves);
        write(&buffers.curve_indices, 0, &scene.curves.indices);
        let curve_table = CurveTable {
            bands_ptr: buffers.curve_bands.gpuAddress(),
            curves_ptr: buffers.curve_shapes.gpuAddress(),
            indices_ptr: buffers.curve_indices.gpuAddress(),
            ..CurveTable::default()
        };
        write(&buffers.curve_table, 0, &[curve_table]);

        self.draw = DrawCounts { solid: pages.solid.len() as u32, cutout: pages.cutout.len() as u32, alpha: pages.alpha.len() as u32 };
        self.flags = scene.flags;
        self.page_count = pages.order.len() as u32;
        self.world = world;
        self.buffers = buffers;
        self.leases = leases;
        self.external = external;
        self.revision += 1;
        residency.commit();
        assets.commit();
        Ok(())
    }
}

impl SceneBuffers {
    fn all(&self) -> impl Iterator<Item = &Buffer> {
        self.tables().into_iter().chain(self.segments.iter().flatten().flat_map(|segment| [&segment.headers, &segment.payloads]))
    }

    fn tables(&self) -> [&Buffer; 11] {
        [
            &self.segment_table,
            &self.page_descs,
            &self.page_order,
            &self.chunk_bounds,
            &self.spatial_nodes,
            &self.visible_opaque,
            &self.visible_alpha,
            &self.curve_table,
            &self.curve_bands,
            &self.curve_shapes,
            &self.curve_indices,
        ]
    }

    fn resized(&self, device: &Device, scene: &GpuScene, upload: &StagedPages) -> Result<Self, MetalError> {
        let mut result = self.clone();
        for (index, segment) in result.segments.iter_mut().enumerate() {
            match (scene.segment(index), segment.is_some()) {
                (Some(_), false) => {
                    *segment = Some(Segment {
                        headers: target::shared_buffer(device, SEGMENT_BYTES)?,
                        payloads: target::shared_buffer(device, SEGMENT_BYTES)?,
                    });
                }
                (None, true) => *segment = None,
                _ => {}
            }
        }
        let lengths = [
            (size_of_val(upload.descriptors.as_slice()), &mut result.page_descs),
            (size_of_val(upload.order.as_slice()), &mut result.page_order),
            (size_of_val(scene.chunk_bounds.as_slice()), &mut result.chunk_bounds),
            (size_of_val(scene.spatial_nodes.as_slice()), &mut result.spatial_nodes),
            ((upload.solid.len() + upload.cutout.len()) * size_of::<u32>(), &mut result.visible_opaque),
            (size_of_val(upload.alpha.as_slice()), &mut result.visible_alpha),
            (size_of_val(scene.curves.bands.as_slice()), &mut result.curve_bands),
            (size_of_val(scene.curves.curves.as_slice()), &mut result.curve_shapes),
            (size_of_val(scene.curves.indices.as_slice()), &mut result.curve_indices),
        ];
        for (len, buffer) in lengths {
            if buffer.length() < len {
                *buffer = target::shared_buffer(device, len.next_power_of_two())?;
            }
        }
        Ok(result)
    }

    fn rebind(&self, residency: &mut Residency, next: &Self) {
        for (old, new) in self.tables().into_iter().zip(next.tables()) {
            if !ptr::eq(&**old, &**new) {
                residency.remove(ProtocolObject::from_ref(&**old));
                residency.add(ProtocolObject::from_ref(&**new));
            }
        }
        for (old, new) in self.segments.iter().zip(&next.segments) {
            match (old, new) {
                (Some(old), None) => {
                    residency.remove(ProtocolObject::from_ref(&*old.headers));
                    residency.remove(ProtocolObject::from_ref(&*old.payloads));
                }
                (None, Some(new)) => {
                    residency.add(ProtocolObject::from_ref(&*new.headers));
                    residency.add(ProtocolObject::from_ref(&*new.payloads));
                }
                _ => {}
            }
        }
    }
}

impl StagedPages {
    fn from_scene(
        device: &Device,
        scene: &GpuScene,
        world: &[WorldSpatial],
        assets: &mut Assets,
        leases: &mut Vec<Arc<TextureSlot>>,
    ) -> Result<Self, MetalError> {
        let mut upload = Self {
            descriptors: scene.page_descs().to_vec(),
            order: scene.page_order().iter().map(|page| page.index()).collect(),
            headers: Vec::new(),
            payloads: Vec::new(),
            solid: Vec::new(),
            cutout: Vec::new(),
            alpha: Vec::new(),
        };
        for &page in scene.page_order() {
            upload.stage_page(device, scene, page, world, assets, leases)?;
        }
        upload.solid.reverse();
        upload.cutout.reverse();
        Ok(upload)
    }

    fn stage_page(
        &mut self,
        device: &Device,
        scene: &GpuScene,
        page: PageId,
        world: &[WorldSpatial],
        assets: &mut Assets,
        leases: &mut Vec<Arc<TextureSlot>>,
    ) -> Result<(), MetalError> {
        let page_index = page.index() as usize;
        let desc = &mut self.descriptors[page_index];
        desc.z_base = self.headers.len() as u32;
        let count = (desc.segment_and_count & 0xff) as usize;
        let segment_index = ((desc.segment_and_count >> 8) & 0xff) as usize;
        let segment = scene.segment(segment_index).ok_or("Scene refers to a missing GPU segment")?;
        let header_offset = desc.page_in_segment as usize * PRIMS_PER_PAGE;
        let payload_offset = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
        for (slot, source_header) in segment.headers()[header_offset..header_offset + count].iter().enumerate() {
            let mut header = *source_header;
            let mut payload = segment.payloads()[payload_offset + header.payload_slot as usize];
            let kind = prepare_primitive(device, scene, assets, leases, &mut header, &mut payload)?;
            let reference = (page_index * PRIMS_PER_PAGE + slot) as u32;
            let spatial = world.get(header.spatial_id as usize).ok_or("Primitive references a missing spatial node")?;
            match kind {
                PrimKind::SolidOpaque if spatial.world_opacity >= 1.0 && spatial.clip_radii == [0.0; 4] => self.solid.push(reference),
                PrimKind::NativeCutout => self.cutout.push(reference),
                _ => self.alpha.push(reference),
            }
            header.payload_slot = slot as u32;
            self.headers.push(header);
            self.payloads.push(payload);
        }
        Ok(())
    }

    fn write(&self, buffers: &SceneBuffers) {
        let mut table = SegmentTable::default();
        for (index, segment) in buffers.segments.iter().enumerate() {
            if let Some(segment) = segment {
                table.header_segments[index] = segment.headers.gpuAddress();
                table.payload_segments[index] = segment.payloads.gpuAddress();
            }
        }
        for &page in &self.order {
            let desc = self.descriptors[page as usize];
            let start = desc.z_base as usize;
            let end = start + (desc.segment_and_count & 0xff) as usize;
            let segment = buffers.segments[((desc.segment_and_count >> 8) & 0xff) as usize].as_ref().expect("allocated segment");
            write(&segment.headers, desc.page_in_segment as usize * PRIMS_PER_PAGE, &self.headers[start..end]);
            write(&segment.payloads, desc.payload_page_slot as usize * PRIMS_PER_PAGE, &self.payloads[start..end]);
        }
        write(&buffers.segment_table, 0, &[table]);
        write(&buffers.page_descs, 0, &self.descriptors);
        write(&buffers.page_order, 0, &self.order);
        write(&buffers.visible_opaque, 0, &self.solid);
        write(&buffers.visible_opaque, self.solid.len(), &self.cutout);
        write(&buffers.visible_alpha, 0, &self.alpha);
    }
}

fn prepare_primitive(
    device: &Device,
    scene: &GpuScene,
    assets: &mut Assets,
    leases: &mut Vec<Arc<TextureSlot>>,
    header: &mut PrimHeader,
    payload: &mut PrimPayload,
) -> Result<PrimKind, MetalError> {
    let kind = header.kind().ok_or("Unknown GPU primitive kind")?;
    match kind {
        PrimKind::SolidOpaque | PrimKind::RoundedQuad if header.kind_and_flags & PRIM_LINEAR_GRADIENT == 0 => {
            let quad: &mut QuadPayload = bytemuck::cast_mut(payload);
            if quad.texture != NO_TEXTURE {
                let source = leases
                    .get(quad.texture as usize)
                    .filter(|_| (quad.texture as usize) < scene.textures.len())
                    .ok_or("Primitive references an unknown texture")?;
                quad.texture = source.index;
                if source.premultiplied {
                    header.kind_and_flags |= PREMULTIPLIED;
                }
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
            let glyph: GlyphPayload = bytemuck::cast(*payload);
            let font = scene.fonts.get(glyph.font_id as usize).ok_or("Primitive references an unknown font")?;
            let texture = assets.glyph(device, font, glyph.glyph_id, glyph.font_size)?;
            let mut quad = QuadPayload { rect: [0.0; 4], color: glyph.color, texture: NO_TEXTURE, radius: 0.0, border: 0.0 };
            if let Some(texture) = texture {
                let metrics = texture.glyph.expect("glyph texture metrics");
                let [x, y] = [glyph.rect[0] + metrics.offset[0], glyph.rect[1] + metrics.offset[1]];
                quad.rect = [x, y, x + metrics.extent[0], y + metrics.extent[1]];
                quad.texture = texture.index;
                if metrics.monochrome {
                    header.kind_and_flags |= MASK;
                } else {
                    quad.color |= 0x00ff_ffff;
                }
                leases.push(texture);
            }
            *payload = PrimPayload::from(quad);
        }
        _ => {}
    }
    Ok(kind)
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

fn make_world(nodes: &[SpatialNode]) -> Result<Vec<WorldSpatial>, MetalError> {
    let identity = WorldSpatial {
        world_origin: [0.0; 2],
        world_scale: [1.0; 2],
        world_clip: UNCLIPPED,
        clip_radii: [0.0; 4],
        world_opacity: 1.0,
        flags: 1,
        ..WorldSpatial::default()
    };
    let mut world = vec![identity; nodes.len().max(1)];
    let mut order = (0..nodes.len()).collect::<Vec<_>>();
    order.sort_unstable_by_key(|&index| nodes[index].depth);
    for index in order {
        let node = &nodes[index];
        let parent = if node.parent == u32::MAX {
            identity
        } else {
            let parent = node.parent as usize;
            if nodes.get(parent).is_none_or(|candidate| candidate.depth >= node.depth) {
                return Err("Spatial parent must belong to an earlier spatial depth".into());
            }
            world[parent]
        };
        let origin = [
            parent.world_origin[0] + node.local_origin[0] - node.local_scroll[0],
            parent.world_origin[1] + node.local_origin[1] - node.local_scroll[1],
        ];
        let (clip, radii) = if node.flags & SPATIAL_HAS_CLIP != 0 {
            let [x0, y0, x1, y1] = node.local_clip;
            let clip = intersect(parent.world_clip, [x0 + origin[0], y0 + origin[1], x1 + origin[0], y1 + origin[1]]);
            (clip, if node.flags & SPATIAL_ROUNDED_CLIP != 0 { node.clip_radii } else { parent.clip_radii })
        } else {
            (parent.world_clip, parent.clip_radii)
        };
        let opacity = parent.world_opacity * node.base_opacity;
        world[index] = WorldSpatial {
            world_origin: origin,
            world_scale: parent.world_scale,
            world_clip: clip,
            clip_radii: radii,
            world_opacity: opacity,
            flags: if clip[0] >= clip[2] || clip[1] >= clip[3] || opacity <= 0.0 { 2 } else { 1 },
            ..WorldSpatial::default()
        };
    }
    Ok(world)
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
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
