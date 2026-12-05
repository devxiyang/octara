//! Owned hit, editing, and platform state associated with one frame.

use super::geometry::Geometry;
use super::{NativeHitRegions, PlacementPlan, SampleStamp, SampledFrame, native_hits, paint};
use octara_core::model::{
    diagnostics::Diagnostic,
    geometry::{Point, Rect},
    identity::{EditorSessionId, EntityMap, NativeId},
    input::ContactTarget,
    text::TextGeometry,
};
use octara_core::tree::{NodeId, arbiter::ScrollbarHit};
use std::{sync::Arc, time::Duration};

/// The input, editing, and platform state that accompanies one submitted frame.
pub struct FramePublication {
    pub stamp: SampleStamp,
    pub placement_plan: PlacementPlan,
    pub editor_stamp: Option<(EditorSessionId, u64)>,
    pub editor_caret: Option<Rect>,
    pub editor_geometry: Option<TextGeometry>,
    pub(super) native_hits: NativeHitRegions,
    promotable_media: Option<NativeId>,
    selections: EntityMap<Rect>,
    text_hits: EntityMap<TextGeometry>,
    attachments: EntityMap<Vec<Option<Rect>>>,
    pub(super) retained_leaves: EntityMap<Arc<paint::Leaf>>,
    pub(super) retained_glass: EntityMap<paint::GlassPresentation>,
    diagnostics: Vec<Diagnostic>,
}

impl FramePublication {
    pub(super) fn freeze(sample: SampledFrame<'_>) -> Self {
        let editor = octara_core::tree::editor::EditorSession::active(sample.tree);
        let editor_stamp = editor.as_ref().map(|session| (session.id(), session.editor().document_rev()));
        let editor_caret = sample.editor_caret();
        let editor_geometry = editor_stamp.and_then(|(id, _)| sample.text_geometry(id.node));
        let selections = sample
            .geometry
            .nodes
            .keys()
            .filter(|&node| {
                sample.tree.focus() == Some(node) || sample.tree.doc_selection(node).is_some() || sample.tree.text(node).is_some()
            })
            .filter_map(|node| Some((node, sample.selection(node)?)))
            .collect();
        let include_cutouts = sample.placement_plan.placements.iter().any(|placement| {
            placement.visible
                && sample
                    .tree
                    .native(placement.id.node())
                    .is_some_and(|view| view.live && view.slot != octara_core::model::native::NativeSlot::Media)
        });
        let (layers, promotable_media) = native_hits::capture(&sample, include_cutouts);
        let retained_leaves: EntityMap<_> = sample
            .geometry
            .nodes
            .keys()
            .filter_map(|node| {
                let leaf = sample.leaves.get(node)?;
                (!leaf.ops.is_empty() && sample.geometry.nodes[node].total_opacity > 0.0).then(|| (node, Arc::clone(leaf)))
            })
            .collect();
        let retained_glass = retained_leaves
            .iter()
            .filter_map(|(node, leaf)| {
                if !leaf.glass {
                    return None;
                }
                Some((node, paint::GlassPresentation::read(sample.tree, node, leaf)))
            })
            .collect();
        let text_hits = sample
            .geometry
            .nodes
            .iter()
            .filter_map(|(node, world)| {
                let mut text = sample.text.geometry(node, sample.layout)?;
                let settled_bounds = sample.layout.bounds(node)?;
                let adjust = if sample.text.scroll_clip(node).is_some() {
                    let settled = sample.layout.visual_scroll_offset(node);
                    octara_core::model::geometry::Vec2::new(settled.x - world.scroll_offset.x, settled.y - world.scroll_offset.y)
                } else {
                    octara_core::model::geometry::Vec2::default()
                };
                text.origin = Point::new(text.origin.x - settled_bounds.x + adjust.x, text.origin.y - settled_bounds.y + adjust.y);
                Some((node, text))
            })
            .collect();
        let attachments = sample
            .geometry
            .nodes
            .keys()
            .filter_map(|node| {
                let count = sample
                    .tree
                    .text(node)
                    .map(|text| text.attachments.len())
                    .or_else(|| sample.tree.editor(node).map(|editor| editor.attachments().len()))?;
                if count == 0 {
                    return None;
                }
                let bounds = (0..count)
                    .map(|index| {
                        let bounds = sample.text.attachment_bounds(node, index, sample.layout)?;
                        sample.geometry.text_rect(node, sample.layout, bounds)
                    })
                    .collect();
                Some((node, bounds))
            })
            .collect();
        let diagnostics = sample.diagnostics().collect();
        Self {
            stamp: sample.stamp,
            placement_plan: sample.placement_plan,
            editor_stamp,
            editor_caret,
            editor_geometry,
            native_hits: NativeHitRegions { geometry: Arc::new(sample.geometry), layers },
            promotable_media,
            selections,
            text_hits,
            attachments,
            retained_leaves,
            retained_glass,
            diagnostics,
        }
    }

    pub(in crate::native) fn presented_geometry(&self, node: NodeId) -> Option<crate::interaction::PresentedGeometry> {
        let resolved = self.native_hits.geometry.nodes.get(node)?;
        Some(crate::interaction::PresentedGeometry {
            transform: resolved.transform.m,
            velocity: self.native_hits.geometry.match_velocities.get(node).copied(),
            size: octara_core::model::geometry::Size::new(resolved.local.w, resolved.local.h),
        })
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.native_hits.geometry.next_deadline
    }

    pub fn hit_world(&self) -> HitWorld<'_> {
        HitWorld { geometry: &self.native_hits.geometry }
    }

    pub fn native_hit_regions(&self) -> &NativeHitRegions {
        &self.native_hits
    }

    pub fn promotable_media(&self) -> Option<NativeId> {
        self.promotable_media
    }

    pub(in crate::native) fn text_hit(&self, node: NodeId, position: Point) -> Option<(usize, usize)> {
        let point = self.hit_world().local_point(node, position)?;
        crate::text::geometry::hit_text(self.text_hits.get(node)?, point)
    }

    pub fn attachment_bounds(&self, node: NodeId, index: usize) -> Option<Rect> {
        self.attachments.get(node)?.get(index).copied().flatten()
    }

    pub fn selection(&self, node: NodeId) -> Option<Rect> {
        self.selections.get(node).copied()
    }

    pub fn scrollbar_hit(&self, position: Point) -> Option<ScrollbarHit> {
        self.native_hits.geometry.scrollbar_hit(position)
    }
}

/// Input queries over the same transforms and clip links emitted to the writer.
pub struct HitWorld<'a> {
    pub(super) geometry: &'a Geometry,
}

impl HitWorld<'_> {
    pub fn hit_test(&self, position: Point) -> Option<ContactTarget> {
        self.geometry.hit(position)
    }

    pub fn bounds(&self, node: NodeId) -> Option<Rect> {
        Some(self.geometry.nodes.get(node)?.bounds)
    }

    pub fn local_point(&self, node: NodeId, position: Point) -> Option<Point> {
        self.geometry.local_point(node, position)
    }

    pub fn source_point(&self, node: NodeId, position: Point) -> Option<Point> {
        let sampled = self.geometry.nodes.get(node)?;
        (sampled.total_opacity > 0.0 && self.geometry.viewport.contains(position) && self.geometry.clip_contains(sampled.clip, position))
            .then(|| self.geometry.local_point(node, position))
            .flatten()
    }
}
