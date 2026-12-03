//! Selects a fully exposed native video from the completed GPU scene.

use octara_core::model::{geometry::Rect, identity::NativeId, image::ExternalTextureKind};
use octara_pipeline::GpuProjection;
use octara_render::{abi::*, pages::SceneTexture};

pub(super) fn candidate(scene: &GpuProjection, world: &[WorldSpatial]) -> Option<NativeId> {
    let size = scene.viewport.size;
    let viewport = Rect::new(0.0, 0.0, size.width, size.height);
    for (source, header, payload) in scene.primitives().rev() {
        let spatial = world.get(header.spatial_id as usize)?;
        let [left, top, right, bottom] = spatial.world_clip;
        let clip = Rect::new(left, top, right - left, bottom - top);
        if !visible(spatial, clip, viewport) {
            continue;
        }
        // Unknown visual primitives are conservative blockers. In particular,
        // we cannot promote through a shader effect, an analytic path or text.
        if header.kind() != Some(PrimKind::RoundedQuad) {
            return None;
        }
        let quad = QuadPayload::from(*payload);
        let bounds = projected(spatial, quad.rect);
        if bounds.intersect(&clip).intersect(&viewport).is_empty() || quad.color >> 24 == 0 {
            continue;
        }
        let texture = scene.scene.textures.get(quad.texture as usize);
        if !matches!(texture, Some(SceneTexture::Stream(Some(frame))) if frame.kind() == ExternalTextureKind::CoreVideo) {
            return None;
        }
        if spatial.world_opacity != 1.0
            || spatial.world_scale != [1.0; 2]
            || spatial.clip_radii != [0.0; 4]
            || quad.color != u32::MAX
            || unpack_half2(quad.radius_and_border) != [0.0; 2]
            || header.kind_and_flags & PRIM_LINEAR_GRADIENT != 0
            || bounds != viewport
            || clip.intersect(&viewport) != viewport
        {
            return None;
        }
        return source.map(NativeId::from);
    }
    None
}

fn visible(spatial: &WorldSpatial, clip: Rect, viewport: Rect) -> bool {
    spatial.flags & WORLD_VISIBLE != 0
        && spatial.flags & WORLD_CLIPPED_OUT == 0
        && spatial.world_opacity > 0.0
        && !clip.intersect(&viewport).is_empty()
}

fn projected(spatial: &WorldSpatial, [left, top, right, bottom]: [f32; 4]) -> Rect {
    let [x, y] = spatial.world_origin;
    let [sx, sy] = spatial.world_scale;
    Rect::new(
        (x + left * sx).min(x + right * sx),
        (y + top * sy).min(y + bottom * sy),
        ((right - left) * sx).abs(),
        ((bottom - top) * sy).abs(),
    )
}
