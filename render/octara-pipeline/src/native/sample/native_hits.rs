//! Native underlay routing over sampled painter order and exact clip chains.

use super::SampledFrame;
use super::geometry::{Geometry, rect_bounds};
use super::paint::{LocalClip, PaintOp};
use octara_core::model::geometry::{Point, Rect};
use octara_core::model::identity::NativeId;
use octara_core::model::image::ExternalTextureKind;
use octara_core::tree::NodeId;
use octara_render::frame::abi::CLIP_ROOT;
use octara_render::frame::assets::ImageBindingSource;
use smallvec::SmallVec;
use std::sync::Arc;

/// A shareable input snapshot for the native underlays of one submitted frame.
#[derive(Clone)]
pub struct NativeHitRegions {
    pub(super) geometry: Arc<Geometry>,
    pub(super) layers: Arc<[Layer]>,
}

impl NativeHitRegions {
    pub fn native_at(&self, position: Point) -> Option<NativeId> {
        self.layers.iter().rev().find(|layer| layer.contains(&self.geometry, position))?.native
    }

    pub fn cutout_bounds(&self) -> impl Iterator<Item = Rect> + '_ {
        self.layers.iter().filter(|layer| layer.native.is_some()).map(|layer| layer.world_bounds)
    }
    /// Ordered rectangular contributions to the native input region.
    ///
    /// A true second value subtracts a cutout. A false value restores UI input.
    /// Use cell-center hit queries when any relevant shape has a curved edge.
    pub fn rectangular_layers(&self) -> Option<Vec<(Rect, bool)>> {
        let cutouts: Vec<_> = self.cutout_bounds().collect();
        let mut rectangles = Vec::new();
        for layer in self.layers.iter().filter(|layer| cutouts.iter().any(|cutout| !layer.world_bounds.intersect(cutout).is_empty())) {
            let rect = layer.rectangle(&self.geometry)?;
            if !rect.is_empty() {
                rectangles.push((rect, layer.native.is_some()));
            }
        }
        Some(rectangles)
    }
}

pub(super) struct Layer {
    node: NodeId,
    root_clip: u32,
    local_clips: SmallVec<[LocalClip; 2]>,
    local_bounds: Rect,
    world_bounds: Rect,
    radii: [f32; 4],
    native: Option<NativeId>,
}

impl Layer {
    fn rectangle(&self, geometry: &Geometry) -> Option<Rect> {
        let m = geometry.nodes[self.node].transform.m;
        if self.radii != [0.0; 4] || m[1] != 0.0 || m[2] != 0.0 {
            return None;
        }
        let mut bounds = self.world_bounds;
        for clip in &self.local_clips {
            if clip.radii != [0.0; 4] {
                return None;
            }
            bounds = intersect_axes(bounds, rect_bounds(m, clip.rect), clip.axes);
        }
        let mut root = self.root_clip;
        while root != CLIP_ROOT {
            let clip = geometry.clips[root as usize];
            let m = geometry.nodes[clip.transform].transform.m;
            if clip.radii != [0.0; 4] || m[1] != 0.0 || m[2] != 0.0 {
                return None;
            }
            bounds = intersect_axes(bounds, rect_bounds(m, clip.rect), clip.axes);
            root = clip.parent;
        }
        Some(bounds)
    }

    fn contains(&self, geometry: &Geometry, position: Point) -> bool {
        if !self.world_bounds.contains(position) || !geometry.clip_contains(self.root_clip, position) {
            return false;
        }
        let Some(local) = geometry.local_point(self.node, position) else { return false };
        self.local_bounds.contains_rounded(local, self.radii)
            && self.local_clips.iter().all(|clip| match clip.axes {
                [true, true] => clip.rect.contains_rounded(local, clip.radii),
                [true, false] => clip.rect.x <= local.x && local.x < clip.rect.right(),
                [false, true] => clip.rect.y <= local.y && local.y < clip.rect.bottom(),
                _ => true,
            })
    }
}

pub(super) fn capture(sample: &SampledFrame<'_>, include_cutouts: bool) -> (Arc<[Layer]>, Option<NativeId>) {
    let mut layers = Vec::new();
    let mut top_media = None;
    for &(node, leaving) in &sample.geometry.order {
        let spatial = &sample.geometry.nodes[node];
        if spatial.total_opacity <= 0.0 || spatial.clip_bounds.is_empty() {
            continue;
        }
        if leaving {
            if spatial.bars.iter().flatten().any(|bar| bar.alpha > 0.0) {
                top_media = None;
            }
            continue;
        }
        let leaf = &sample.leaves[node];
        let mut clips = SmallVec::<[LocalClip; 2]>::new();
        for (index, op) in leaf.ops.iter().enumerate() {
            let (rect, radii, native) = match op {
                PaintOp::PushClip(clip) => {
                    clips.push(*clip);
                    continue;
                }
                PaintOp::PopClip => {
                    clips.pop();
                    continue;
                }
                PaintOp::Quad { rect, radii, .. } | PaintOp::Gradient { rect, radii, .. } => (*rect, *radii, None),
                PaintOp::Cutout { rect, radii } => (*rect, *radii, Some(NativeId::from(node))),
                PaintOp::Image { rect, .. } | PaintOp::Custom { rect, .. } => (*rect, [0.0; 4], None),
                PaintOp::Outline { chunk, .. } => (from_edges(chunk.range.bounds), [0.0; 4], None),
                PaintOp::Glyphs { .. } | PaintOp::Backdrop { .. } | PaintOp::Shadow { .. } => {
                    top_media = None;
                    continue;
                }
            };
            let (root_clip, clip_bounds) = if index >= leaf.content_start {
                (spatial.child_clip, spatial.child_clip_bounds)
            } else {
                (spatial.clip, spatial.clip_bounds)
            };
            let world_bounds = rect_bounds(spatial.transform.m, rect).intersect(&clip_bounds);
            if world_bounds.is_empty() {
                continue;
            }
            top_media = if matches!(op, PaintOp::Image { asset: ImageBindingSource::External(handle), .. } if handle.kind() == ExternalTextureKind::CoreVideo)
                && world_bounds == sample.geometry.viewport
                && spatial.total_opacity == 1.0
                && spatial.transform.m[..4] == [1.0, 0.0, 0.0, 1.0]
                && clips.is_empty()
                && root_clip == CLIP_ROOT
                && sample.tree.native(node).is_some()
            {
                Some(NativeId::from(node))
            } else {
                None
            };
            if include_cutouts {
                layers.push(Layer { node, root_clip, local_clips: clips.clone(), local_bounds: rect, world_bounds, radii, native });
            }
        }
    }
    (layers.into(), top_media)
}

fn intersect_axes(bounds: Rect, clip: Rect, axes: [bool; 2]) -> Rect {
    match axes {
        [true, true] => bounds.intersect(&clip),
        [true, false] => bounds.intersect(&Rect::new(clip.x, bounds.y, clip.w, bounds.h)),
        [false, true] => bounds.intersect(&Rect::new(bounds.x, clip.y, bounds.w, clip.h)),
        _ => bounds,
    }
}

fn from_edges([x, y, right, bottom]: [f32; 4]) -> Rect {
    Rect::new(x, y, right - x, bottom - y)
}
