//! Renderer-independent sampling and replay of a committed native projection.

mod emit;
mod geometry;
mod glyph;
mod native_hits;
mod observation;
mod paint;
mod publication;
mod queries;
mod retire;
mod scrollbar;

pub use emit::EmitError;
pub use native_hits::NativeHitRegions;
pub use observation::{DrawObservation, DrawRole, ObservedFrame};
pub use publication::{FramePublication, HitWorld};
pub(super) use queries::QueryCache;
pub(super) use scrollbar::Focus as ScrollbarFocus;

use self::geometry::{Geometry, GeometryInputs, Motion};
#[cfg(feature = "a11y")]
use self::publication::sample_accessibility;
use super::{NativeEngine, WindowViewport};
use crate::text::TextEngine;
use octara_core::model::identity::{EntityMap, FencingEpoch, FrameStamp, NativeId, TreeId};
use octara_core::model::input::ContactTarget;
use octara_core::model::native::NativePlacement;
use octara_core::model::text::TextGeometry;
use octara_core::model::theme::{Color, ColorToken};
use octara_core::model::{
    diagnostics::{Diagnostic, codes},
    geometry::{LayoutBox, Point, Rect},
};
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::arbiter::ScrollbarHit;
use octara_core::tree::{DirtyBitmap, NodeId, Tree, TreeDelta};
use octara_render::frame::assets::{AssetResolver, CpuAssetResolver};
use octara_render::frame::writer::{FrameWriter, RamFrameWriter};
use std::{sync::Arc, time::Duration};

/// Logical identity captured before a backend acquires a presentation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleStamp {
    pub tree: TreeId,
    pub native_revision: u64,
    pub epoch: FencingEpoch,
    pub sampled_at: Duration,
}

/// Native view geometry derived from the same transforms as the frame's cutouts.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementPlan {
    pub stamp: SampleStamp,
    pub placements: Vec<NativePlacement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleError {
    Uncommitted,
    StaleProjection,
    InvalidViewport,
    StaleViewport,
}

impl std::fmt::Display for SampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Uncommitted => "the native projection has not been committed",
            Self::StaleProjection => "the native projection is staged or its committed geometry was invalidated",
            Self::InvalidViewport => "the sampled viewport must have finite bounds and positive scale",
            Self::StaleViewport => "the sampled viewport differs from the committed layout",
        })
    }
}

impl std::error::Error for SampleError {}

#[derive(Default)]
pub(super) struct SampleCache {
    leaves: EntityMap<Arc<paint::Leaf>>,
    retirement: retire::Retirement,
    dirty: DirtyBitmap,
    retired: Vec<NodeId>,
    window_active: Option<bool>,
    image_generation: u64,
    pub(super) metrics: octara_core::model::telemetry::PaintMetrics,
    motion: Motion,
}

impl SampleCache {
    pub(super) fn stage(&mut self, delta: &TreeDelta, layout: &LayoutKernel, text: &TextEngine) {
        self.dirty.extend(delta.created.iter().copied());
        self.dirty.extend(delta.paint_dirty.iter().filter(|&node| !delta.spatial_only.contains(&node)));
        for (node, change) in layout.paint_changes() {
            if change.local
                && let Some(current) = paint::LeafGeometry::read(layout, node)
                && self.leaves.get(node).is_some_and(|leaf| leaf.geometry != Some(current))
            {
                self.dirty.insert(node);
            }
        }
        self.dirty.union_with(text.changed());
        self.dirty.union_with(&delta.editor_dirty);
        self.retired.extend(delta.retired.iter().map(|retired| retired.node()));
    }

    pub(super) fn stage_retirement(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        submitted: Option<&FramePublication>,
        now: Duration,
        reduced_motion: bool,
    ) -> (Vec<octara_core::model::input::HostReply>, Option<Duration>) {
        self.retirement.stage(tree, delta, submitted, now, reduced_motion)
    }

    pub(super) fn commit(&mut self) {
        for node in self.retired.drain(..) {
            self.leaves.remove(node);
            self.motion.retire(node);
        }
        for node in self.dirty.iter() {
            self.leaves.remove(node);
        }
        self.dirty.clear();
        self.retirement.commit(&mut self.motion);
    }

    pub(super) fn rollback(&mut self) {
        self.dirty.clear();
        self.retired.clear();
        self.retirement.rollback();
    }

    fn refresh_leaves(&mut self, tree: &Tree, layout: &LayoutKernel, text: &mut TextEngine, geometry: &Geometry, active: bool) {
        if self.window_active.replace(active).is_some_and(|previous| previous != active) {
            self.leaves.clear();
        }
        let generation = octara_core::model::image::Image::pixel_generation();
        if generation != self.image_generation {
            for node in tree.image_pixel_nodes() {
                self.leaves.remove(node);
            }
            self.image_generation = generation;
        }
        for &(node, leaving) in &geometry.order {
            if leaving {
                continue;
            }
            let band = text.visible_band(tree, layout, node);
            let corners = geometry.nodes[node].corners;
            if self.leaves.get(node).is_none_or(|leaf| leaf.band != band || leaf.corners != corners) {
                self.leaves.insert(node, Arc::new(paint::compile(tree, layout, text, node, band, active, corners)));
                self.metrics.drawings_compiled = self.metrics.drawings_compiled.saturating_add(1);
            }
        }
    }
}

/// One CPU view of a committed tree at a presentation time.
///
/// The same sample can be queried for logical geometry and replayed through multiple
/// writers. Emission is independent of layout, input, and accessibility publication.
pub struct SampledFrame<'a> {
    pub stamp: SampleStamp,
    pub viewport: WindowViewport,
    pub placement_plan: PlacementPlan,
    tree: &'a Tree,
    layout: &'a LayoutKernel,
    text: &'a TextEngine,
    geometry: Geometry,
    leaves: &'a EntityMap<Arc<paint::Leaf>>,
    retirement: &'a retire::Retirement,
    background: Option<Color>,
    active: bool,
    #[cfg(feature = "a11y")]
    accessibility: Option<crate::a11y::AccessibilityCommit>,
}

impl NativeEngine {
    /// Install the publication belonging to a successfully submitted frame.
    pub fn install_submitted(&mut self, stamp: FrameStamp, publication: FramePublication) -> bool {
        let sample = publication.stamp;
        if sample.tree != stamp.tree
            || sample.native_revision != stamp.native_rev
            || sample.epoch != stamp.epoch
            || sample.sampled_at != stamp.sample.sampled_at
            || sample.native_revision != stamp.sample.revision
            || sample.epoch != self.epoch()
            || self.latest.as_ref().is_none_or(|latest| latest.tree != sample.tree || latest.number != sample.native_revision)
            || self.submitted.as_ref().is_some_and(|submitted| {
                let previous = submitted.0;
                previous.frame >= stamp.frame
                    || previous.device_generation > stamp.device_generation
                    || previous.surface_generation > stamp.surface_generation
            })
        {
            return false;
        }
        #[cfg(feature = "a11y")]
        if let Some(commit) = publication.accessibility_commit() {
            self.access.publish_sampled(commit);
        }
        self.submitted = Some(Box::new((stamp, publication)));
        true
    }

    pub fn submitted(&self) -> Option<(FrameStamp, &FramePublication)> {
        self.submitted.as_deref().map(|(stamp, publication)| (*stamp, publication))
    }

    /// Sample the last successful projection at the presentation timestamp.
    ///
    /// The viewport is the layout viewport published by the same commit.
    pub fn sample<'a>(
        &'a mut self,
        tree: &'a Tree,
        viewport: WindowViewport,
        monotonic_time: Duration,
    ) -> Result<SampledFrame<'a>, SampleError> {
        self.sample_impl(tree, viewport, monotonic_time, true)
    }

    /// Capture the committed revision without changing live animation history.
    pub fn sample_capture<'a>(
        &'a mut self,
        tree: &'a Tree,
        viewport: WindowViewport,
        monotonic_time: Duration,
    ) -> Result<SampledFrame<'a>, SampleError> {
        self.sample_impl(tree, viewport, monotonic_time, false)
    }

    fn sample_impl<'a>(
        &'a mut self,
        tree: &'a Tree,
        viewport: WindowViewport,
        monotonic_time: Duration,
        live: bool,
    ) -> Result<SampledFrame<'a>, SampleError> {
        let Some(latest) = self.latest.as_ref() else { return Err(SampleError::Uncommitted) };
        if self.layout.geometry_is_staged() || latest.epoch != self.epoch() || latest.tree != tree.id() {
            return Err(SampleError::StaleProjection);
        }
        let size = viewport.size;
        if ![size.width, size.height, viewport.scale, size.width * viewport.scale, size.height * viewport.scale]
            .into_iter()
            .all(f32::is_finite)
            || size.width < 0.0
            || size.height < 0.0
            || viewport.scale <= 0.0
        {
            return Err(SampleError::InvalidViewport);
        }
        if latest.viewport != viewport {
            return Err(SampleError::StaleViewport);
        }
        let stamp = SampleStamp {
            tree: tree.id(),
            native_revision: latest.number,
            epoch: latest.epoch,
            sampled_at: monotonic_time.max(latest.sampled_at),
        };
        let cache = &mut self.paint;
        let interval = self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667));
        let input = GeometryInputs {
            tree,
            layout: &self.layout,
            text: &self.text,
            interaction: &self.interaction,
            viewport,
            now: stamp.sampled_at,
            committed_at: latest.sampled_at,
            interval,
            reduced_motion: self.config.reduced_motion,
            allow_insertion: self.submitted.as_deref().is_some_and(|(stamp, _)| stamp.tree == tree.id()),
            live_resize: self.layout.live_resize(),
            animations: &self.animations,
            scrollbar_focus: self.scrollbar_focus,
        };
        let mut geometry =
            if live { Geometry::sample(input, &mut cache.motion) } else { Geometry::sample(input, &mut cache.motion.clone()) };
        cache.retirement.schedule(&mut geometry, stamp.sampled_at, interval);
        cache.refresh_leaves(tree, &self.layout, &mut self.text, &geometry, self.window_active);
        let needs_animation = geometry.nodes.iter().any(|(node, spatial)| {
            spatial.total_opacity > 0.0
                && !spatial.clip_bounds.is_empty()
                && cache.leaves[node].ops.iter().any(|op| {
                    op.requests_tick()
                        && !geometry::rect_bounds(spatial.transform.m, op.bounds()).intersect(&spatial.clip_bounds).is_empty()
                })
        });
        if needs_animation {
            geometry.schedule(stamp.sampled_at.saturating_add(interval));
        }
        let mut placements = Vec::new();
        for (node, view) in self.native.committed.iter() {
            let mut placement = view.placement.clone();
            if let Some(sampled) = geometry.nodes.get(node) {
                placement.rect = sampled.bounds;
                placement.clip = sampled.child_clip_bounds;
                placement.radius = sampled.local.corner_radii(tree.visual(node).radius);
                placement.opacity = sampled.total_opacity;
                placement.visible = sampled.total_opacity > 0.0 && !sampled.bounds.intersect(&sampled.child_clip_bounds).is_empty();
            } else {
                placement.visible = false;
            }
            placements.push(placement);
        }
        placements.sort_unstable_by_key(|placement| placement.id.node());
        let placement_plan = PlacementPlan { stamp, placements };
        #[cfg(feature = "a11y")]
        let accessibility =
            self.access.snapshot_full().zip(self.access.context()).map(|(update, context)| crate::a11y::AccessibilityCommit {
                version: stamp.native_revision,
                context,
                update: std::sync::Arc::new(sample_accessibility(update, &geometry, viewport.scale)),
            });
        Ok(SampledFrame {
            stamp,
            viewport,
            placement_plan,
            tree,
            layout: &self.layout,
            text: &self.text,
            geometry,
            leaves: &cache.leaves,
            retirement: &cache.retirement,
            active: self.window_active,
            background: (!self.config.transparent_window && !self.vibrant_window).then(|| tree.theme().get(ColorToken::Canvas)),
            #[cfg(feature = "a11y")]
            accessibility,
        })
    }
}

impl SampledFrame<'_> {
    /// Physical target extent passed to a frame writer. Draw records use logical coordinates.
    pub fn viewport_px(&self) -> [f32; 2] {
        [self.viewport.size.width * self.viewport.scale, self.viewport.size.height * self.viewport.scale]
    }

    pub fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.layout.geometry(node)
    }

    pub fn visual_bounds(&self, node: NodeId) -> Option<Rect> {
        let sampled = self.geometry.nodes.get(node)?;
        Some(sampled.bounds.intersect(&sampled.clip_bounds))
    }

    pub fn retained_text_lines(&self, node: NodeId) -> Option<std::ops::Range<usize>> {
        Some(self.leaves.get(node)?.band.as_ref()?.lines.clone())
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.geometry.next_deadline
    }

    /// Physical nodes considered by the sample, independent of virtual list length.
    pub fn visited_nodes(&self) -> usize {
        self.geometry.visited
    }

    /// Reports authored features with no direct-frame representation in this sample.
    pub fn has_unsupported_paint(&self) -> bool {
        self.diagnostics().next().is_some()
    }

    pub fn diagnostics(&self) -> impl Iterator<Item = Diagnostic> + '_ {
        self.geometry
            .unsupported_projection
            .iter()
            .map(|node| {
                Diagnostic::new(
                    &codes::PROJECTIVE_NATIVE_TRANSFORM,
                    format!("Node {}: perspective varies across its local plane", node.bits()),
                )
            })
            .chain(self.geometry.order.iter().filter(|&&(node, leaving)| !leaving && self.leaves[node].unsupported_custom).map(
                |&(node, _)| {
                    Diagnostic::new(
                        &codes::LEGACY_CUSTOM_PAINT,
                        format!("Node {}: register a scoped CustomPass for the active backend", node.bits()),
                    )
                },
            ))
    }

    pub fn hit_world(&self) -> HitWorld<'_> {
        HitWorld { geometry: &self.geometry }
    }

    pub fn hit_test(&self, position: Point) -> Option<ContactTarget> {
        self.hit_world().hit_test(position)
    }

    pub fn scrollbar_hit(&self, position: Point) -> Option<ScrollbarHit> {
        self.geometry.scrollbar_hit(position)
    }

    pub fn editor_caret(&self) -> Option<Rect> {
        let node = self.tree.focus().filter(|_| self.active)?;
        self.geometry.editor_caret(node, self.layout, self.text)
    }

    pub fn selection(&self, node: NodeId) -> Option<Rect> {
        self.geometry.selection(node, self.tree, self.layout, self.text)
    }

    pub fn text_geometry(&self, node: NodeId) -> Option<TextGeometry> {
        self.text.editor_geometry(self.tree, self.layout, node)
    }

    pub fn native_placement(&self, id: NativeId) -> Option<&NativePlacement> {
        self.placement_plan.placements.iter().find(|placement| placement.id == id)
    }

    #[cfg(feature = "a11y")]
    pub fn accessibility(&self) -> Option<&accesskit::TreeUpdate> {
        Some(self.accessibility_commit()?.update.as_ref())
    }

    #[cfg(feature = "a11y")]
    pub fn accessibility_commit(&self) -> Option<&crate::a11y::AccessibilityCommit> {
        self.accessibility.as_ref()
    }

    /// Freeze the sampled state so it can outlive the staged engine and tree.
    pub fn into_publication(self) -> FramePublication {
        FramePublication::freeze(self)
    }

    /// Replay immutable geometry into a new frame. The caller seals the writer and
    /// commits the asset reservation only after successful backend submission.
    pub fn emit(&self, writer: &mut dyn FrameWriter, resolver: &mut dyn AssetResolver) -> Result<(), EmitError> {
        emit::frame(self, writer, resolver, None)
    }

    /// Observe provenance after each successful draw write.
    pub fn emit_observed(
        &self,
        writer: &mut dyn FrameWriter,
        resolver: &mut dyn AssetResolver,
        observe: &mut dyn FnMut(DrawObservation),
    ) -> Result<(), EmitError> {
        emit::frame(self, writer, resolver, Some(observe))
    }

    /// Build a GPU-independent frame with CPU asset bindings and draw provenance.
    pub fn observe(&self) -> Result<ObservedFrame, EmitError> {
        let mut writer = RamFrameWriter::new(self.viewport_px(), self.viewport.scale);
        let mut assets = CpuAssetResolver::default();
        let mut draws = Vec::new();
        self.emit_observed(&mut writer, &mut assets, &mut |draw| draws.push(draw))?;
        Ok(ObservedFrame { frame: writer.finish()?, assets: assets.finish(), draws })
    }
}
