use super::GpuProjection;
use super::node::from_edges;
use octara_core::model::geometry::{Point, Rect};
use octara_core::model::identity::{NativeId, NodeId};
use octara_render::abi::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeCutoutGeometry {
    pub id: NativeId,
    pub rect: Rect,
    pub radius: [f32; 4],
    pub clip: Rect,
    pub clip_radii: [f32; 4],
    pub opacity: f32,
}

/// Exact logical hit shape from one completed painter-ordered primitive.
#[derive(Clone, Copy)]
pub struct NativeHitRegion {
    pub native: Option<NativeId>,
    rect: Rect,
    radii: [f32; 4],
    spatial: WorldSpatial,
}

impl NativeHitRegion {
    pub fn contains(&self, position: Point) -> bool {
        from_edges(self.spatial.world_clip).contains_rounded(position, self.spatial.clip_radii)
            && source_point(&self.spatial, position).is_some_and(|local| self.rect.contains_rounded(local, self.radii))
    }
}

impl GpuProjection {
    pub fn native_cutout_geometry(&self) -> impl Iterator<Item = NativeCutoutGeometry> + '_ {
        self.native_cutout_geometry_at(None)
    }

    pub fn native_cutout_geometry_at<'a>(&'a self, world: Option<&'a [WorldSpatial]>) -> impl Iterator<Item = NativeCutoutGeometry> + 'a {
        self.cutout_nodes.iter().filter_map(move |&source| {
            let pages = &self.nodes.get(source)?.pages;
            let (header, cutout) = pages.iter().find_map(|&page| {
                let desc = self.scene.page_descs()[page.index() as usize];
                let segment = self.scene.segment(desc.segment_index()).expect("active cutout segment");
                let header_start = desc.page_in_segment as usize * PRIMS_PER_PAGE;
                let payload_start = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
                (0..desc.primitive_count()).find_map(|lane| {
                    let header = segment.headers()[header_start + lane];
                    (header.kind() == Some(PrimKind::NativeCutout))
                        .then(|| (header, CutoutPayload::from(segment.payloads()[payload_start + lane])))
                })
            })?;
            let spatial =
                world.and_then(|world| world.get(header.spatial_id as usize)).copied().or_else(|| self.static_world(header.spatial_id))?;
            Some(NativeCutoutGeometry {
                id: NativeId::from(source),
                rect: world_rect(&spatial, from_edges(cutout.rect)),
                radius: cutout.corner_radii().map(|radius| radius * spatial.world_scale[0].abs().min(spatial.world_scale[1].abs())),
                clip: from_edges(spatial.world_clip),
                clip_radii: spatial.clip_radii,
                opacity: spatial.world_opacity,
            })
        })
    }

    pub fn native_hit_regions<'a>(&'a self, world: &'a [WorldSpatial]) -> impl Iterator<Item = NativeHitRegion> + 'a {
        let has_cutout = self.scene.flags & SCENE_HAS_NATIVE_CUTOUT != 0;
        self.primitives().rev().filter_map(move |(source, header, payload)| {
            if !has_cutout {
                return None;
            }
            let spatial = *world.get(header.spatial_id as usize)?;
            if spatial.flags & WORLD_VISIBLE == 0 || spatial.flags & WORLD_CLIPPED_OUT != 0 || spatial.world_opacity <= 0.0 {
                return None;
            }
            let (rect, radii, native) = match header.kind()? {
                PrimKind::NativeCutout => {
                    let cutout = CutoutPayload::from(*payload);
                    (cutout.rect, cutout.corner_radii(), Some(NativeId::from(source?)))
                }
                PrimKind::SolidOpaque => (SolidPayload::from(*payload).rect, [0.0; 4], None),
                PrimKind::RoundedQuad => {
                    let quad = QuadPayload::from(*payload);
                    if quad.color >> 24 == 0 {
                        return None;
                    }
                    (quad.rect, [unpack_half2(quad.radius_and_border)[0]; 4], None)
                }
                PrimKind::AnalyticCurve => (CurvePayload::from(*payload).rect, [0.0; 4], None),
                _ => return None,
            };
            Some(NativeHitRegion { rect: from_edges(rect), radii, spatial, native })
        })
    }

    pub fn native_cutout_at(&self, world: &[WorldSpatial], position: Point) -> Option<NativeId> {
        self.native_hit_regions(world).find(|region| region.contains(position))?.native
    }

    pub fn paragraph_id(&self, node: NodeId) -> Option<u32> {
        self.nodes.get(node)?.paragraph.map(|index| index as u32)
    }

    /// Resolve logical bounds with the authored spatial values, independent of the frame clock.
    pub fn static_world(&self, spatial_id: u32) -> Option<WorldSpatial> {
        let node = self.scene.spatial_nodes.get(spatial_id as usize)?;
        let mut world = WorldSpatial {
            world_scale: [1.0; 2],
            world_clip: [0.0, 0.0, self.viewport.size.width, self.viewport.size.height],
            world_opacity: 1.0,
            flags: WORLD_VISIBLE,
            ..WorldSpatial::default()
        };
        if node.parent != NO_SPATIAL_NODE {
            if node.parent == spatial_id || node.depth == 0 {
                return None;
            }
            world = self.static_world(node.parent)?;
            let parent = &self.scene.spatial_nodes[node.parent as usize];
            if parent.flags & SPATIAL_SCROLL != 0 {
                for i in 0..2 {
                    world.world_origin[i] -= world.world_scale[i] * parent.local_scroll[i];
                }
            }
        }
        let extra = self.scene.spatial_extras.get(node.extra_id as usize).copied().unwrap_or_default();
        for i in 0..2 {
            world.world_origin[i] += world.world_scale[i] * node.local_origin[i];
            if node.flags & SPATIAL_TRANSFORM_2D != 0 {
                world.world_scale[i] *= extra.local_scale[i];
            }
        }
        world.world_opacity *= node.base_opacity();
        if node.flags & SPATIAL_HAS_CLIP != 0 {
            let clip = world_rect(&world, from_edges(node.local_clip));
            let clipped = clip.intersect(&from_edges(world.world_clip));
            world.world_clip = super::node::edges(clipped);
            world.clip_radii = if clipped == clip { unpack_half4(extra.clip_radii) } else { [0.0; 4] };
            if clipped.is_empty() {
                world.flags |= WORLD_CLIPPED_OUT;
            }
        }
        Some(world)
    }
}

pub(crate) fn world_rect(spatial: &WorldSpatial, rect: Rect) -> Rect {
    let [sx, sy] = spatial.world_scale;
    let [x, y] = spatial.world_origin;
    let x0 = x + rect.x * sx;
    let x1 = x + rect.right() * sx;
    let y0 = y + rect.y * sy;
    let y1 = y + rect.bottom() * sy;
    Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
}

pub(crate) fn source_point(spatial: &WorldSpatial, position: Point) -> Option<Point> {
    let [sx, sy] = spatial.world_scale;
    (sx != 0.0 && sy != 0.0).then(|| Point::new((position.x - spatial.world_origin[0]) / sx, (position.y - spatial.world_origin[1]) / sy))
}
