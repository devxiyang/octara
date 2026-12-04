//! Emit frozen retiring layers with their current presentation pose.

use super::{EmitError, Emitter, edges, rect_bounds};
use crate::native::sample::geometry::compose;
use crate::native::sample::retire::{ExitPaint, FrozenClip};
use octara_render::frame::{CLIP_ROOT, ClipNode, FrameError, PassOp, Transform2D, writer::MAX_GROUP_DEPTH};

impl Emitter<'_> {
    pub(super) fn exit(&mut self, exit: &ExitPaint, now: std::time::Duration, outer_alpha: f32, depth: u32) -> Result<(), EmitError> {
        let opacity = exit.opacity(now);
        if opacity <= 0.0 || outer_alpha <= 0.0 {
            return Ok(());
        }
        let pose = exit.transform(now);
        let bounds = pose.map_or(exit.bounds, |pose| rect_bounds(pose, exit.bounds));
        let group = exit.layers.len() > 1 && depth < MAX_GROUP_DEPTH;
        if group {
            self.pass(PassOp::BeginGroup { rect: edges(bounds), opacity, clip_chain_id: CLIP_ROOT, target_format: 0, flags: 0 })?;
        }
        for layer in &exit.layers {
            if let Some(observer) = &mut self.observer {
                observer.node(layer.node, opacity * layer.geometry.total_opacity);
            }
            let relative_alpha = (layer.geometry.total_opacity / outer_alpha).clamp(0.0, 1.0);
            let alpha = if group { relative_alpha } else { opacity * relative_alpha };
            let mut geometry = layer.geometry.clone();
            if let Some(pose) = pose {
                geometry.transform.m = compose(pose, geometry.transform.m);
                geometry.animated_transform = true;
            }
            let transform = self.writer.push_transform(Transform2D { opacity: alpha, ..geometry.transform })?;
            let clip = self.frozen_clip(&layer.clip, pose)?;
            let child_clip = self.frozen_clip(&layer.child_clip, pose)?;
            self.paint(&geometry, &layer.leaf, clip, child_clip, (transform, alpha), (layer.glass, true))?;
        }
        if group {
            self.pass(PassOp::EndGroup)?;
        }
        Ok(())
    }

    fn frozen_clip(&mut self, clips: &[FrozenClip], pose: Option<[f32; 6]>) -> Result<u32, FrameError> {
        let mut parent_id = CLIP_ROOT;
        for clip in clips {
            let mut transform = clip.transform;
            if let Some(pose) = pose.filter(|_| clip.moves_with_layer) {
                transform.m = compose(pose, transform.m);
            }
            let transform_id = self.writer.push_transform(transform)?;
            let shape_id = self.writer.push_clip_shape(clip.shape)?;
            parent_id = self.writer.push_clip_node(ClipNode { parent_id, shape_id, transform_id, flags: clip.flags })?;
        }
        Ok(parent_id)
    }
}
