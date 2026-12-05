//! Projected geometry queries, link placement, and scroll reporting.

use super::*;
use smallvec::SmallVec;

impl LayoutKernel {
    pub(in crate::runtime::layout) fn can_patch_scroll_frames(&self, tree: &Tree, nodes: &DirtyBitmap) -> bool {
        nodes.is_empty()
            || (self.anchors.targets.is_empty()
                && self.pending_boundaries.is_empty()
                && self.deferred_resize.is_empty()
                && nodes.iter().all(|node| {
                    tree.editor(node).is_none()
                        && !follows_tail(tree, node)
                        && self.scroll_anchor_delta(tree, node).is_none_or(|delta| delta == 0.0)
                        && tree
                            .scroll(node)
                            .zip(self.scroll_range(node))
                            .is_some_and(|(slot, range)| slot.requested.is_none() && range.clamp(slot.offset) == slot.offset)
                }))
    }

    pub(in crate::runtime::layout) fn patch_scroll_frames(&mut self, tree: &Tree, nodes: &DirtyBitmap) {
        self.frames.begin_stage();
        self.links.begin_stage();
        self.scroll_anchors.begin();
        for node in nodes.iter() {
            let (Some(frame), Some(slot)) = (self.frames.get(node).copied(), tree.scroll(node)) else { continue };
            let next = Frame { offset: slot.offset, overscroll: slot.overscroll, scroll_clamped: false, ..frame };
            if self.frames.set(node, Some(next)) {
                self.invalidate_clip_cache();
            }
        }
        self.record_scroll_anchors(tree, nodes);
    }

    pub(super) fn scroll_anchor_delta(&self, tree: &Tree, node: NodeId) -> Option<f32> {
        let anchor = self.scroll_anchors.get(node)?;
        if !tree.maintains_scroll_anchor(node) || tree.physical_parent(anchor.child) != Some(node) || !anchor_child(tree, anchor.child) {
            return None;
        }
        let layout = self.layouts.get(anchor.child)?;
        Some(layout.location.y - anchor.y)
    }

    pub(in crate::runtime::layout) fn record_scroll_anchors(&mut self, tree: &Tree, scrollports: &DirtyBitmap) {
        for node in scrollports.iter() {
            let anchor = tree
                .maintains_scroll_anchor(node)
                .then(|| {
                    let clip = self.child_clip(node).or_else(|| self.clip(node))?;
                    tree.children(node).iter().copied().filter(|&child| anchor_child(tree, child)).find_map(|child| {
                        let frame = self.frames.get(child)?;
                        (!self.bounds(child)?.intersect(&clip).is_empty()).then_some(ContentAnchor { child, y: frame.layout.rect.y })
                    })
                })
                .flatten();
            self.scroll_anchors.set(node, anchor);
        }
    }

    pub(in crate::runtime::layout) fn reveal_focus(
        &mut self,
        tree: &Tree,
        text: &mut impl LayoutText,
        focus: NodeId,
        projection: &mut Projection,
    ) {
        let bounds = if let Some(link) = tree.link(focus) {
            tree.physical_parent(focus).and_then(|parent| text.link_bounds(tree, parent, &link.range, self.content_bounds(parent)?))
        } else {
            self.bounds(focus)
        };
        let Some(mut target) = bounds else { return };
        let mut scrollports = SmallVec::<[NodeId; 4]>::new();
        for node in std::iter::successors(tree.physical_parent(focus), |&node| tree.physical_parent(node)) {
            let Some(frame) = self.frames.get(node) else { break };
            let Some(range) = frame.scroll else { continue };
            let Some(slot) = tree.scroll(node) else { continue };
            if slot.requested.is_some()
                || slot.track.is_some()
                || matches!(slot.activity, ScrollActivity::ThumbDrag { .. })
                || follows_tail(tree, node)
            {
                continue;
            }
            let Some(client) = self.scroll_client(node) else { continue };
            let offset = frame.offset;
            let desired = range.clamp(Vec2::new(
                ScrollRange::reveal_axis(slot.offset.x, client.w, target.x - client.x + offset.x, target.right() - client.x + offset.x),
                ScrollRange::reveal_axis(slot.offset.y, client.h, target.y - client.y + offset.y, target.bottom() - client.y + offset.y),
            ));
            projection.focus_reveals.push((node, desired));
            if desired != offset {
                target.x += offset.x - desired.x;
                target.y += offset.y - desired.y;
                scrollports.push(node);
            }
        }
        for node in scrollports.into_iter().rev() {
            self.walk_frames(tree, text, node, projection);
        }
    }

    pub(in crate::runtime::layout) fn report_scroll(&self, tree: &Tree, candidates: &DirtyBitmap, updates: &mut Vec<RuntimeOp>) {
        for node in candidates.iter() {
            if let Some(frame) = self.frames.get(node)
                && let Some(slot) = tree.scroll(node)
                && (slot.requested.is_some() || slot.offset != frame.offset)
            {
                if slot.requested.is_some() && slot.follow_tail_active && frame.scroll.is_some_and(|range| frame.offset.y < range.max.y) {
                    updates.push(RuntimeOp::ReleaseFollowTail { node });
                }
                updates.push(RuntimeOp::UpdateScroll {
                    node,
                    update: ScrollUpdate::Resolve { offset: frame.offset, clamped: frame.scroll_clamped },
                });
            }
        }
    }

    pub(in crate::runtime::layout) fn frame_changes(
        frames: &DenseProjected<Frame>,
        changed: &mut DirtyBitmap,
        local: &mut DirtyBitmap,
        scroll: &mut DirtyBitmap,
    ) {
        for (node, previous) in frames.stage_changes() {
            let current = frames.get(node);
            let local_change = match (previous, current) {
                (Some(previous), Some(current)) => {
                    if previous.offset != current.offset || previous.overscroll != current.overscroll {
                        scroll.insert(node);
                    }
                    if (Frame {
                        offset: current.offset,
                        overscroll: current.overscroll,
                        scroll_clamped: current.scroll_clamped,
                        ..*previous
                    }) != *current
                    {
                        changed.insert(node);
                    }
                    previous.layout != current.layout
                        || previous.local_client != current.local_client
                        || previous.local_content != current.local_content
                        || previous.clip_axes != current.clip_axes
                        || previous.scroll != current.scroll
                }
                _ => previous != current,
            };
            if local_change {
                local.insert(node);
                changed.insert(node);
            }
        }
    }

    pub(in crate::runtime::layout) fn project_links(&mut self, tree: &Tree, text: &impl LayoutText) {
        let Some(changed_links) = text.changed_links() else { return };
        let mut dirty = changed_links.clone();
        for node in self.changed.iter() {
            if let Some(text) = tree.text(node) {
                dirty.extend(text.links.iter().copied());
            }
        }
        for node in dirty.iter() {
            self.work.links += 1;
            let frame = (|| {
                let parent_id = tree.physical_parent(node)?;
                let parent = self.frames.get(parent_id)?;
                let rect = text.link_local_bounds(node)?;
                let bounds = translated(rect, Vec2::new(parent.bounds.x, parent.bounds.y));
                Some(Frame {
                    layout: LayoutBox { rect, ..Default::default() },
                    bounds,
                    paint_space: parent
                        .paint_space
                        .origin()
                        .map_or(PaintSpace::Window, |origin| PaintSpace::InSlot(Point::new(origin.x + rect.x, origin.y + rect.y))),
                    scroll_parent: parent.scroll_parent,
                    clip_parent: parent.child_context(parent_id, false).clip_parent,
                    local_client: Rect::new(0.0, 0.0, bounds.w, bounds.h),
                    local_content: Rect::new(0.0, 0.0, bounds.w, bounds.h),
                    clip_axes: [false; 2],
                    scroll: None,
                    offset: Vec2::default(),
                    overscroll: Vec2::default(),
                    scroll_clamped: false,
                })
            })();
            self.links.set(node, frame);
        }
    }

    fn projected_frame(&self, node: NodeId) -> Option<&Frame> {
        self.frames.get(node).or_else(|| self.links.get(node))
    }

    pub(in crate::runtime::layout) fn accepted_node_geometry(
        &self,
        node: NodeId,
    ) -> Option<(crate::tree::NodeGeometry, crate::tree::NodeGeometryContext)> {
        let frame = self.projected_frame(node)?;
        Some((
            crate::tree::NodeGeometry { layout: self.geometry(node)?, bounds: frame.bounds },
            crate::tree::NodeGeometryContext {
                clip_parent: frame.clip_parent,
                scroll_parent: frame.scroll_parent,
                clip_axes: frame.clip_axes,
                local_client: frame.local_client,
                scroll_offset: frame.scroll.map(|_| frame.visual_scroll_offset()),
            },
        ))
    }

    pub fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        let mut layout = self.placed_geometry(node)?;
        if self.virtual_slots.contains_key(node) {
            layout.rect.x = 0.0;
            layout.rect.y = 0.0;
        }
        Some(layout)
    }

    #[doc(hidden)]
    pub fn placed_geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.projected_frame(node).map(|frame| frame.layout)
    }

    pub fn viewport_bounds(&self) -> Rect {
        self.window
    }

    #[doc(hidden)]
    pub fn scroll_aligned_y(&self, translation: f32) -> f32 {
        // Align the cumulative vertical translation to the viewport pixel grid.
        let scale = self.viewport.as_ref().map_or(1.0, |viewport| viewport.scale);
        (translation * scale).round() / scale
    }

    pub fn bounds(&self, node: NodeId) -> Option<Rect> {
        Some(translated(self.projected_frame(node)?.bounds, self.scroll_translation(node)))
    }

    /// Viewport bounds before the open stage, including its previous scroll offsets.
    pub fn previous_bounds(&self, node: NodeId) -> Option<Rect> {
        let frame = self.frames.before_stage(node)?;
        let mut bounds = frame.bounds;
        let mut parent = frame.scroll_parent;
        while let Some(node) = parent {
            let ancestor = self.frames.before_stage(node)?;
            let offset = ancestor.visual_scroll_offset();
            bounds.x -= offset.x;
            bounds.y -= offset.y;
            parent = ancestor.scroll_parent;
        }
        Some(bounds)
    }

    pub fn content_bounds(&self, node: NodeId) -> Option<Rect> {
        let frame = self.projected_frame(node)?;
        let bounds = self.bounds(node)?;
        Some(translated(frame.local_content, Vec2::new(bounds.x, bounds.y)))
    }

    #[doc(hidden)]
    pub fn scroll_client(&self, node: NodeId) -> Option<Rect> {
        self.scroll_range(node)?;
        self.world_client(node)
    }

    #[doc(hidden)]
    pub fn world_client(&self, node: NodeId) -> Option<Rect> {
        let local = self.local_client(node)?;
        let bounds = self.bounds(node)?;
        Some(translated(local, Vec2::new(bounds.x, bounds.y)))
    }

    pub fn scroll_anchor(&self, node: NodeId) -> Option<NodeId> {
        self.scroll_anchors.get(node).map(|anchor| anchor.child)
    }

    #[doc(hidden)]
    pub fn clip_ancestor(&self, node: NodeId) -> Option<NodeId> {
        self.projected_frame(node)?.clip_parent
    }

    pub fn clip(&self, node: NodeId) -> Option<Rect> {
        self.projected_frame(node)?;
        self.clip_through(self.clip_ancestor(node))
    }

    /// Intersect a host-selected view band with the node's local clipping ancestors.
    pub fn clip_in(&self, node: NodeId, mut band: Rect) -> Option<Rect> {
        let mut parent = self.projected_frame(node)?.clip_parent;
        while let Some(node) = parent {
            let frame = self.frames.get(node)?;
            let [x, y] = frame.clip_axes;
            band = clip_axes(band, self.world_client(node)?, x, y);
            parent = frame.clip_parent;
        }
        Some(band)
    }

    pub(super) fn clip_through(&self, parent: Option<NodeId>) -> Option<Rect> {
        let Some(parent) = parent else { return Some(self.window) };
        if let Some(&(_, clip)) =
            self.clip_cache.read().expect("clip cache lock poisoned").get(parent).filter(|(revision, _)| *revision == self.clip_revision)
        {
            return Some(clip);
        }
        // Resolve ancestors without a lock. Concurrent readers can compute the same clip.
        let frame = self.frames.get(parent)?;
        let clip = self.clip_through(frame.clip_parent)?;
        let [x, y] = frame.clip_axes;
        let clip = clip_axes(clip, self.world_client(parent)?, x, y);
        self.clip_cache.write().expect("clip cache lock poisoned").insert(parent, (self.clip_revision, clip));
        Some(clip)
    }

    pub(in crate::runtime::layout) fn invalidate_clip_cache(&mut self) {
        self.clip_revision = self.clip_revision.wrapping_add(1);
        if self.clip_revision == 0 {
            self.clip_cache.get_mut().expect("clip cache lock poisoned").clear();
        }
    }

    #[doc(hidden)]
    pub fn child_clip(&self, node: NodeId) -> Option<Rect> {
        let [x, y] = self.clip_axes(node);
        (x || y).then(|| self.clip_through(Some(node))).flatten()
    }

    #[doc(hidden)]
    pub fn paint_bounds(&self, node: NodeId) -> Option<Rect> {
        self.projected_frame(node).map(|frame| frame.bounds)
    }

    #[doc(hidden)]
    pub fn previous_layouts(&self) -> impl Iterator<Item = (NodeId, Rect)> {
        self.frames.stage_changes().chain(self.links.stage_changes()).filter_map(|(node, old)| Some((node, old?.layout.rect)))
    }

    #[doc(hidden)]
    pub fn layout_motion_changes(&self) -> impl Iterator<Item = (NodeId, Rect, Rect)> {
        self.frames.stage_changes().chain(self.links.stage_changes()).filter_map(|(node, previous)| {
            let from = previous?.layout.rect;
            let target = self.projected_frame(node)?.layout.rect;
            (from != target).then_some((node, from, target))
        })
    }

    #[doc(hidden)]
    pub fn paint_changes(&self) -> impl Iterator<Item = (NodeId, PaintChange)> {
        self.frames.stage_changes().chain(self.links.stage_changes()).map(|(node, previous)| {
            let current = self.projected_frame(node);
            let local = match (previous, current) {
                (Some(old), Some(new)) => {
                    old.bounds.w != new.bounds.w
                        || old.bounds.h != new.bounds.h
                        || old.local_client != new.local_client
                        || old.layout.padding != new.layout.padding
                        || old.layout.border != new.layout.border
                        || old.clip_axes != new.clip_axes
                        || old.scroll.is_some() != new.scroll.is_some()
                }
                _ => previous != current,
            };
            (node, PaintChange { local })
        })
    }

    #[doc(hidden)]
    pub fn local_client(&self, node: NodeId) -> Option<Rect> {
        self.frames.get(node).map(|frame| frame.local_client)
    }

    #[doc(hidden)]
    pub fn local_content(&self, node: NodeId) -> Option<Rect> {
        self.frames.get(node).map(|frame| frame.local_content)
    }

    #[doc(hidden)]
    pub fn clip_axes(&self, node: NodeId) -> [bool; 2] {
        self.frames.get(node).map_or([false; 2], |frame| frame.clip_axes)
    }

    #[doc(hidden)]
    pub fn scroll_ancestor(&self, node: NodeId) -> Option<NodeId> {
        self.projected_frame(node)?.scroll_parent
    }

    pub(super) fn scroll_parents(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.scroll_ancestor(node), |&parent| self.scroll_ancestor(parent))
    }

    pub(super) fn translation_from(&self, ancestor: Option<NodeId>) -> Vec2 {
        std::iter::successors(ancestor, |&parent| self.scroll_ancestor(parent)).fold(Vec2::default(), |shift, node| {
            let offset = self.visual_scroll_offset(node);
            Vec2::new(shift.x - offset.x, shift.y - offset.y)
        })
    }

    #[doc(hidden)]
    pub fn scroll_translation(&self, node: NodeId) -> Vec2 {
        self.translation_from(self.scroll_ancestor(node))
    }

    pub fn scroll_range(&self, node: NodeId) -> Option<ScrollRange> {
        self.frames.get(node)?.scroll
    }

    pub fn scroll_offset(&self, node: NodeId) -> Vec2 {
        self.frames.get(node).map_or_else(Vec2::default, |frame| frame.offset)
    }

    #[doc(hidden)]
    pub fn visual_scroll_offset(&self, node: NodeId) -> Vec2 {
        self.frames.get(node).map_or_else(Vec2::default, |frame| frame.visual_scroll_offset())
    }
}
