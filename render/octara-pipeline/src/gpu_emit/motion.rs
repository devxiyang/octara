//! The last visible motion of retiring scene entries.

use super::{GpuEmitter, GpuProjection, node::BuildNode, spatial};
use octara_core::model::{identity::ExitTicket, motion::Curve};
use octara_core::tree::Tree;
use octara_render::abi::{NO_SPATIAL_NODE, SPATIAL_HAS_CLIP, SPATIAL_TRANSFORM_2D, SpatialExtra, SpatialNode, pack_half2};

pub(super) fn stage_exit(emitter: &mut GpuEmitter, visible: &GpuProjection, tree: &Tree, ticket: ExitTicket, now: f64) -> Option<f64> {
    let record = visible.nodes.get(ticket.node)?;
    if record.pages.is_empty() || record.cutout {
        return None;
    }
    let world = visible.static_world(ticket.node.index())?;
    let authored = tree.visual(ticket.node).motion.opacity;
    let duration = match authored {
        Curve::Fade(duration) | Curve::EaseOut(duration) => duration,
        Curve::Spring(spring) => spring.duration * 3.0,
        Curve::Instant => return None,
    };
    let deadline = now + f64::from(duration);
    let mut track =
        spatial::motion(authored, now, [world.world_opacity, 0.0, 0.0, 0.0], [0.0; 4], octara_core::model::motion::PropClass::Opacity)?;
    track.duration_s = duration;
    let [x, y] = world.world_origin;
    let [sx, sy] = world.world_scale;
    let clip = world.world_clip;
    let spatial = SpatialNode {
        parent: NO_SPATIAL_NODE,
        opacity_elevation: pack_half2([1.0, 0.0]),
        local_origin: [x, y],
        local_clip: [(clip[0] - x) / sx, (clip[1] - y) / sy, (clip[2] - x) / sx, (clip[3] - y) / sy],
        flags: SPATIAL_HAS_CLIP | SPATIAL_TRANSFORM_2D,
        ..spatial::inactive_spatial()
    };
    emitter.staged.insert(
        ticket.node,
        BuildNode {
            exit: Some((ticket, deadline)),
            tracks: [None, Some(track)],
            spatial,
            spatial_extra: Some(SpatialExtra { local_scale: [sx, sy], ..SpatialExtra::default() }),
            ..BuildNode::default()
        },
    );
    emitter.dirty.insert(ticket.node);
    Some(deadline)
}
