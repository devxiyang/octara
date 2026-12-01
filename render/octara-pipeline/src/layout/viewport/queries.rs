//! Projected geometry queries, link placement, and scroll reporting.

use super::*;

impl LayoutKernel {
    pub(super) fn scroll_anchor_delta(&self, tree: &Tree, node: NodeId) -> Option<f32> {
        let anchor = self.scroll_anchors.get(node)?;
        if !tree.maintains_scroll_anchor(node) || tree.physical_parent(anchor.child) != Some(node) || !anchor_child(tree, anchor.child) {
            return None;
        }
        let layout = self.layouts.get(anchor.child)?;
        Some(layout.location.y - anchor.y)
    }

    pub(in crate::layout) fn record_scroll_anchors(&mut self, tree: &Tree, scrollports: &DirtyBitmap) {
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

    pub(in crate::layout) fn reveal_focus(&mut self, tree: &Tree, text: &mut impl LayoutText, focus: NodeId, projection: &mut Projection) {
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

    pub(in crate::layout) fn report_scroll(&self, tree: &Tree, candidates: &DirtyBitmap, updates: &mut Vec<RuntimeOp>) {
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

    pub(in crate::layout) fn frame_changes(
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

    pub(in crate::layout) fn project_links(&mut self, tree: &Tree, text: &impl LayoutText) {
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
                    nearest_rounded_clip: parent.child_context(parent_id, false).nearest_rounded_clip,
                    rounded_clip: false,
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

    pub fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        let mut layout = self.placed_geometry(node)?;
        if self.virtual_slots.contains_key(node) {
            layout.rect.x = 0.0;
            layout.rect.y = 0.0;
        }
        Some(layout)
    }

    pub(crate) fn placed_geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.projected_frame(node).map(|frame| frame.layout)
    }

    pub fn viewport_bounds(&self) -> Rect {
        self.window
    }

    #[cfg(feature = "paint")]
    pub(crate) fn scroll_aligned_y(&self, translation: f32) -> f32 {
        // Match the cumulative vertical translation used by FrameScene.
        let scale = self.viewport.map_or(1.0, |viewport| viewport.scale);
        (translation * scale).round() / scale
    }

    pub fn bounds(&self, node: NodeId) -> Option<Rect> {
        Some(translated(self.projected_frame(node)?.bounds, self.scroll_translation(node)))
    }

    pub fn content_bounds(&self, node: NodeId) -> Option<Rect> {
        let frame = self.projected_frame(node)?;
        let bounds = self.bounds(node)?;
        Some(translated(frame.local_content, Vec2::new(bounds.x, bounds.y)))
    }

    pub(crate) fn scroll_client(&self, node: NodeId) -> Option<Rect> {
        self.scroll_range(node)?;
        self.world_client(node)
    }

    pub(crate) fn world_client(&self, node: NodeId) -> Option<Rect> {
        let local = self.local_client(node)?;
        let bounds = self.bounds(node)?;
        Some(translated(local, Vec2::new(bounds.x, bounds.y)))
    }

    /// Preserve the full rounded padding box even when an outer scissor intersects it.
    #[cfg(feature = "paint")]
    pub(crate) fn rounded_child_clip(&self, node: NodeId) -> Option<Rect> {
        (self.clip_axes(node) == [true; 2]).then(|| self.world_client(node)).flatten()
    }

    pub fn scroll_anchor(&self, node: NodeId) -> Option<NodeId> {
        self.scroll_anchors.get(node).map(|anchor| anchor.child)
    }

    #[cfg(feature = "paint")]
    pub(crate) fn nearest_rounded_clip(&self, node: NodeId) -> Option<NodeId> {
        self.projected_frame(node)?.nearest_rounded_clip
    }

    pub(crate) fn clip_ancestor(&self, node: NodeId) -> Option<NodeId> {
        self.projected_frame(node)?.clip_parent
    }

    pub fn clip(&self, node: NodeId) -> Option<Rect> {
        self.projected_frame(node)?;
        self.clip_through(self.clip_ancestor(node))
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

    pub(in crate::layout) fn invalidate_clip_cache(&mut self) {
        self.clip_revision = self.clip_revision.wrapping_add(1);
        if self.clip_revision == 0 {
            self.clip_cache.get_mut().expect("clip cache lock poisoned").clear();
        }
    }

    pub(crate) fn child_clip(&self, node: NodeId) -> Option<Rect> {
        let [x, y] = self.clip_axes(node);
        (x || y).then(|| self.clip_through(Some(node))).flatten()
    }

    #[cfg(feature = "paint")]
    pub(crate) fn paint_bounds(&self, node: NodeId) -> Option<Rect> {
        self.projected_frame(node).map(|frame| frame.bounds)
    }

    #[cfg(feature = "paint")]
    pub(crate) fn scene_bounds(&self, node: NodeId) -> Option<Rect> {
        self.projected_frame(node).map(|frame| frame.scene_bounds())
    }

    #[cfg(feature = "paint")]
    pub(crate) fn paint_slot_offset(&self, node: NodeId) -> Option<Vec2> {
        self.projected_frame(node)?.paint_space.placement()
    }

    #[cfg(feature = "paint")]
    pub(crate) fn paint_changes(&self) -> impl Iterator<Item = (NodeId, PaintChange)> {
        self.frames.stage_changes().chain(self.links.stage_changes()).map(|(node, previous)| {
            let current = self.projected_frame(node);
            let placement = current.and_then(|frame| frame.paint_space.placement());
            let placement_changed = placement != previous.and_then(|frame| frame.paint_space.placement());
            let (local, scroll) = match (previous, current) {
                (Some(old), Some(new)) => {
                    let bounds = old.scene_bounds() != new.scene_bounds() || old.local_client != new.local_client;
                    let local = bounds
                        || old.layout.padding != new.layout.padding
                        || old.layout.border != new.layout.border
                        || old.clip_axes != new.clip_axes
                        || old.clip_parent != new.clip_parent
                        || old.scroll_parent != new.scroll_parent
                        || old.scroll.is_some() != new.scroll.is_some();
                    let scroll = old.scroll != new.scroll || (new.scroll.is_some() && bounds);
                    (local, scroll)
                }
                _ => (previous != current, previous.and_then(|frame| frame.scroll) != current.and_then(|frame| frame.scroll)),
            };
            (node, PaintChange { local, scroll, placement_changed, placement })
        })
    }

    pub(crate) fn local_client(&self, node: NodeId) -> Option<Rect> {
        self.frames.get(node).map(|frame| frame.local_client)
    }

    pub(crate) fn local_content(&self, node: NodeId) -> Option<Rect> {
        self.frames.get(node).map(|frame| frame.local_content)
    }

    pub(crate) fn clip_axes(&self, node: NodeId) -> [bool; 2] {
        self.frames.get(node).map_or([false; 2], |frame| frame.clip_axes)
    }

    pub(crate) fn scroll_ancestor(&self, node: NodeId) -> Option<NodeId> {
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

    pub(crate) fn scroll_translation(&self, node: NodeId) -> Vec2 {
        self.translation_from(self.scroll_ancestor(node))
    }

    pub fn scroll_range(&self, node: NodeId) -> Option<ScrollRange> {
        self.frames.get(node)?.scroll
    }

    pub fn scroll_offset(&self, node: NodeId) -> Vec2 {
        self.frames.get(node).map_or_else(Vec2::default, |frame| frame.offset)
    }

    pub(crate) fn visual_scroll_offset(&self, node: NodeId) -> Vec2 {
        self.frames.get(node).map_or_else(Vec2::default, |frame| frame.visual_scroll_offset())
    }
}
