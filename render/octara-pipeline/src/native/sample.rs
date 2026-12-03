//! Renderer-independent sampling and replay of a committed native projection.

mod emit;
mod geometry;
mod paint;
mod scrollbar;

pub use emit::EmitError;
pub(super) use scrollbar::Focus as ScrollbarFocus;

#[cfg(feature = "a11y")]
use self::geometry::rect_bounds;
use self::geometry::{Geometry, GeometryInputs, Motion};
use super::{NativeEngine, WindowViewport};
use crate::{layout::LayoutKernel, text::TextEngine};
use octara_core::model::geometry::{LayoutBox, Point, Rect};
use octara_core::model::identity::{EntityMap, FencingEpoch, NativeId, TreeId};
use octara_core::model::input::ContactTarget;
use octara_core::model::native::NativePlacement;
use octara_core::model::text::TextGeometry;
use octara_core::model::theme::{Color, ColorToken};
use octara_core::tree::arbiter::ScrollbarHit;
use octara_core::tree::{DirtyBitmap, NodeId, NodeKind, Tree, TreeDelta};
use octara_render::frame::assets::AssetResolver;
use octara_render::frame::writer::FrameWriter;
use std::time::Duration;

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
    leaves: EntityMap<paint::Leaf>,
    dirty: DirtyBitmap,
    retired: Vec<NodeId>,
    window_active: Option<bool>,
    image_generation: u64,
    motion: Motion,
}

impl SampleCache {
    pub(super) fn stage(&mut self, delta: &TreeDelta, layout: &LayoutKernel, text: &TextEngine) {
        self.dirty.extend(delta.created.iter().copied());
        self.dirty.extend(delta.paint_dirty.iter().filter(|&node| !delta.spatial_only.contains(&node)));
        self.dirty.extend(layout.paint_changes().filter_map(|(node, change)| change.local.then_some(node)));
        self.dirty.union_with(text.changed());
        self.dirty.union_with(&delta.editor_dirty);
        self.retired.extend(delta.retired.iter().map(|retired| retired.node()));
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
    }

    pub(super) fn rollback(&mut self) {
        self.dirty.clear();
        self.retired.clear();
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
            let band = text.gpu_band(tree, layout, node);
            if self.leaves.get(node).is_none_or(|leaf| leaf.band != band) {
                self.leaves.insert(node, paint::compile(tree, layout, text, node, band, active));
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
    leaves: &'a EntityMap<paint::Leaf>,
    background: Option<Color>,
    active: bool,
    #[cfg(feature = "a11y")]
    accessibility: Option<crate::a11y::AccessibilityCommit>,
}

impl NativeEngine {
    /// Sample the last successful projection without mutating the legacy GPU scene.
    ///
    /// The viewport is the layout viewport published by the same commit.
    pub fn sample<'a>(
        &'a mut self,
        tree: &'a Tree,
        viewport: WindowViewport,
        monotonic_time: Duration,
    ) -> Result<SampledFrame<'a>, SampleError> {
        let Some(latest) = self.latest.as_ref() else { return Err(SampleError::Uncommitted) };
        if self.layout.geometry_is_staged() || latest.epoch != self.epoch() {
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
        let cache = self.direct.get_or_insert_with(Default::default);
        let geometry = Geometry::sample(
            GeometryInputs {
                tree,
                layout: &self.layout,
                text: &self.text,
                interaction: &self.interaction,
                viewport,
                now: stamp.sampled_at,
                committed_at: latest.sampled_at,
                interval: self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667)),
                reduced_motion: self.config.reduced_motion,
                scrollbar_focus: self.scrollbar_focus,
            },
            &mut cache.motion,
        );
        cache.refresh_leaves(tree, &self.layout, &mut self.text, &geometry, self.window_active);
        let mut placements = Vec::new();
        for (node, view) in self.native.committed.iter() {
            let mut placement = view.placement.clone();
            if let Some(sampled) = geometry.nodes.get(node) {
                placement.rect = sampled.bounds;
                placement.clip = sampled.clip_bounds;
                placement.radius = sampled.local.corner_radii(tree.visual(node).radius);
                placement.opacity = sampled.total_opacity;
                placement.visible = sampled.total_opacity > 0.0 && !sampled.bounds.intersect(&sampled.clip_bounds).is_empty();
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
            active: self.window_active,
            background: (!self.config.transparent_window && !self.vibrant_window).then(|| tree.theme().get(ColorToken::Background)),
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

    pub fn next_deadline(&self) -> Option<Duration> {
        self.geometry.next_deadline
    }

    /// Physical nodes considered by the sample, independent of virtual list length.
    pub fn visited_nodes(&self) -> usize {
        self.geometry.visited
    }

    /// Reports authored features with no direct-frame representation in this sample.
    pub fn has_unsupported_paint(&self) -> bool {
        self.geometry.unsupported_projection
            || self.geometry.order.iter().any(|&(node, leaving)| !leaving && self.leaves[node].unsupported_custom)
    }

    pub fn hit_world(&self) -> HitWorld<'_> {
        HitWorld { geometry: &self.geometry, tree: self.tree, layout: self.layout, text: self.text }
    }

    pub fn hit_test(&self, position: Point) -> Option<ContactTarget> {
        self.hit_world().hit_test(position)
    }

    pub fn scrollbar_hit(&self, position: Point) -> Option<ScrollbarHit> {
        let hit = self.geometry.hit(self.tree, self.layout, self.text, position)?;
        std::iter::successors(Some(hit), |&node| self.tree.physical_parent(node))
            .filter_map(|node| {
                let sampled = self.geometry.nodes.get(node)?;
                if !self.geometry.clip_contains(sampled.child_clip, position) || !self.tree.is_interactive(node) {
                    return None;
                }
                let local = self.geometry.local_point(node, position)?;
                sampled.bars.into_iter().flatten().find_map(|bar| bar.hit(local))
            })
            .last()
    }

    pub fn editor_caret(&self) -> Option<Rect> {
        let node = self.tree.focus().filter(|_| self.active)?;
        self.geometry.project_rect(node, self.layout, self.text.caret(node, self.layout)?)
    }

    pub fn selection(&self, node: NodeId) -> Option<Rect> {
        self.geometry.project_rect(node, self.layout, self.text.selection_rect(self.tree, self.layout, node)?)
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

    /// Replay immutable geometry into a new frame. The caller seals the writer and
    /// commits the asset reservation only after successful backend submission.
    pub fn emit(&self, writer: &mut dyn FrameWriter, resolver: &mut dyn AssetResolver) -> Result<(), EmitError> {
        emit::frame(self, writer, resolver)
    }
}

/// Input queries over the same transforms and clip links emitted to the writer.
pub struct HitWorld<'a> {
    geometry: &'a Geometry,
    tree: &'a Tree,
    layout: &'a LayoutKernel,
    text: &'a TextEngine,
}

impl HitWorld<'_> {
    pub fn hit_test(&self, position: Point) -> Option<ContactTarget> {
        let hit = self.geometry.hit(self.tree, self.layout, self.text, position)?;
        let action = std::iter::successors(Some(hit), |&node| self.tree.logical_parent(node)).find(|&node| {
            let kind = self.tree.node(node).map(|core| core.kind);
            matches!(kind, Some(NodeKind::TextInput | NodeKind::Link))
                || self.tree.has_activation_handler(node)
                || self.tree.is_focusable(node)
        });
        Some(ContactTarget { hit: self.tree.guard(hit), action: action.map(|node| self.tree.guard(node)) })
    }

    pub fn source_point(&self, node: NodeId, position: Point) -> Option<Point> {
        let sampled = self.geometry.nodes.get(node)?;
        (sampled.total_opacity > 0.0 && self.geometry.viewport.contains(position) && self.geometry.clip_contains(sampled.clip, position))
            .then(|| self.geometry.local_point(node, position))
            .flatten()
    }
}

#[cfg(feature = "a11y")]
fn sample_accessibility(mut update: accesskit::TreeUpdate, geometry: &Geometry, scale: f32) -> accesskit::TreeUpdate {
    use accesskit::{Affine, Rect as AccessRect};
    use rustc_hash::FxHashMap;
    let parents: FxHashMap<_, _> =
        update.nodes.iter().flat_map(|(id, node)| node.children().iter().map(move |child| (*child, *id))).collect();
    let sampled = |id: accesskit::NodeId| geometry.nodes.get(NodeId::from_bits(u32::try_from(id.0).ok()?));
    let affine = |sample: &geometry::NodeGeometry| Affine::new(sample.transform.m.map(f64::from));
    for (id, node) in &mut update.nodes {
        if u32::try_from(id.0).is_err() {
            // Shaped text runs are relative to their owning semantic entry.
            continue;
        }
        let Some(sample) = sampled(*id) else {
            node.set_bounds(AccessRect::default());
            continue;
        };
        let transform = affine(sample);
        let relative = parents
            .get(id)
            .and_then(|&parent| sampled(parent))
            .map_or_else(|| Affine::scale(f64::from(scale)) * transform, |parent| affine(parent).inverse() * transform);
        node.set_transform(relative);
        let bounds = sample.local.intersect(&rect_bounds(sample.inverse, sample.clip_bounds));
        node.set_bounds(AccessRect::new(f64::from(bounds.x), f64::from(bounds.y), f64::from(bounds.right()), f64::from(bounds.bottom())));
        if node.scroll_x().is_some() {
            node.set_scroll_x(f64::from(sample.scroll_offset.x));
            node.set_scroll_y(f64::from(sample.scroll_offset.y));
        }
    }
    update
}
