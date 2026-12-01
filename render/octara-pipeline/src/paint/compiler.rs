//! Incremental paint compilation and its transactional caches.

mod changes;
mod compile;

use super::chunk::{ChildList, ChildPaint, ExitGhost, ExitScope, PaintNode, Scope, SlotPlacement};
use super::drawing::{Drawing, DrawingCache, ImageVersions, image_samples, image_versions};
use super::scene::PaintScene;
use super::scrollbars::{self, Scrollbars};
use super::storage::{PaintStorage, SampleScratch};
use super::tracks::{Blink, ScrollTrackPlacement, Translation, TranslationMotion, sample_scroll_tracks};
use crate::frame_arena::FrameArena;
use crate::layout::LayoutKernel;
use crate::motion::{MotionOptions, NodeMotion, TargetMotion};
use crate::projected::DenseProjected;
use crate::text::TextEngine;
use octara_model::geometry::{Point, Rect, Size, Vec2, WindowViewport};
use octara_model::identity::EntityMap;
use octara_model::input::HostReply;
use octara_model::motion::{PropClass, TextRevealTrack, Track};
use octara_model::paint::{FrameScene, Image, Item, Sample, ScrollPlacement, ScrollPlacements};
use octara_model::telemetry::PaintMetrics;
use octara_model::theme::{Color, ColorToken};
use octara_tree::{DirtyBitmap, ExitTicket, NodeFlags, NodeId, RetiredNode, Tree, TreeDelta};
use smallvec::SmallVec;
use std::sync::Arc;
use std::time::Duration;

use changes::FrameInvalidations;
pub(super) use compile::Compile;

#[derive(Clone, Default)]
struct RetainedNode {
    scene: Option<Arc<PaintNode>>,
    motion: Option<Arc<NodeMotion>>,
    images: ImageVersions,
}

struct Stage {
    scrolls: ScrollPlacements,
    scroll_tracks: Arc<EntityMap<ScrollTrackPlacement>>,
    blink: Option<Blink>,
    window_active: bool,
    image_generation: u64,
    reduced_motion: bool,
    native_snapshots: Arc<EntityMap<Sample>>,
}

#[derive(Default)]
pub(crate) struct PaintCompiler {
    pub(super) storage: PaintStorage,
    scrollbars: Scrollbars,
    scrolls: ScrollPlacements,
    scroll_tracks: Arc<EntityMap<ScrollTrackPlacement>>,
    pub(super) cache: EntityMap<DrawingCache>,
    drawings: DenseProjected<Option<Arc<Drawing>>>,
    nodes: DenseProjected<RetainedNode>,
    slot_offsets: DenseProjected<Vec2>,
    ghosts: DenseProjected<Arc<ExitGhost>>,
    indexed: RetainedFlags,
    stage: Option<Stage>,
    pub(super) blink: Option<Blink>,
    window_active: bool,
    image_generation: u64,
    reduced_motion: bool,
    metrics: PaintMetrics,
    local_dirty: DirtyBitmap,
    branch_dirty: DirtyBitmap,
    scroll_dirty: DirtyBitmap,
    changed_children: EntityMap<SmallVec<[NodeId; 4]>>,
    finished_exits: FrameArena<ExitTicket>,
    last_scene: Option<Arc<PaintScene>>,
    resting_draw: Option<Arc<FrameScene>>,
    sampling: SampleScratch,
    native_snapshots: Arc<EntityMap<Sample>>,
    invalidations: FrameInvalidations,
}

pub(crate) struct PaintFrame {
    pub draw: Arc<FrameScene>,
    pub scene: Option<Arc<PaintScene>>,
    pub has_projected_layers: bool,
    pub replies: Vec<HostReply>,
    pub next_deadline: Option<Duration>,
}

pub(crate) struct CompileOptions<'a> {
    pub viewport: WindowViewport,
    pub now: f64,
    pub frame_interval: Option<Duration>,
    pub sample_motion_at_rest: bool,
    pub reduced_motion: bool,
    pub window_active: bool,
    pub verify: bool,
    pub transparent_window: bool,
    pub native_snapshots: &'a EntityMap<Sample>,
}

impl CompileOptions<'_> {
    pub(super) fn frame_deadline(&self, end: f64) -> Duration {
        let end = Duration::from_secs_f64(end);
        self.frame_interval.map_or(end, |interval| end.min(Duration::from_secs_f64(self.now).saturating_add(interval)))
    }
}

impl PaintCompiler {
    pub(crate) fn compile(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        layout: &LayoutKernel,
        text: &mut TextEngine,
        options: CompileOptions<'_>,
    ) -> PaintFrame {
        self.invalidations.clear();
        if self.stage.is_none() {
            self.nodes.begin();
            self.slot_offsets.begin();
            self.ghosts.begin();
            self.drawings.begin();
            self.stage = Some(Stage {
                blink: self.blink,
                scrolls: self.scrolls.clone(),
                scroll_tracks: self.scroll_tracks.clone(),
                window_active: self.window_active,
                image_generation: self.image_generation,
                reduced_motion: self.reduced_motion,
                native_snapshots: self.native_snapshots.clone(),
            });
        }

        let mut local = std::mem::take(&mut self.local_dirty);
        local.union_with(&delta.paint_dirty);
        local.union_with(text.changed());
        local.extend(delta.created.iter().copied());
        let mut scroll_updates = std::mem::take(&mut self.scroll_dirty);
        scroll_updates.union_with(&delta.scroll_dirty);
        scroll_updates.union_with(layout.scroll_changed());
        let mut placement_changes = Vec::new();
        for (node, change) in layout.paint_changes() {
            if change.local {
                local.insert(node);
            }
            if change.scroll {
                scroll_updates.insert(node);
            }
            if change.placement_changed {
                placement_changes.push((node, change.placement));
            }
        }
        if self.native_snapshots.len() != options.native_snapshots.len()
            || self.native_snapshots.iter().any(|(node, image)| options.native_snapshots.get(node) != Some(image))
        {
            local.extend(
                self.native_snapshots
                    .keys()
                    .chain(options.native_snapshots.keys())
                    .filter(|&node| self.native_snapshots.get(node) != options.native_snapshots.get(node)),
            );
            self.native_snapshots = Arc::new(options.native_snapshots.clone());
        }
        let scrollbar_deadline = self.scrollbars.step(tree, delta, layout, &options, &mut scroll_updates);
        if self.window_active != options.window_active {
            self.window_active = options.window_active;
            let regions: DirtyBitmap = tree.selection_endpoints().filter_map(|node| tree.region_of(node)).collect();
            for region in regions.iter() {
                if let Some(ranges) = tree.doc_selection(region).and_then(|selection| tree.selected_text_ranges(region, selection)) {
                    local.extend(ranges.into_iter().filter_map(|(node, range)| (!range.is_empty()).then_some(node)));
                }
            }
        }
        let was_reduced = std::mem::replace(&mut self.reduced_motion, options.reduced_motion);
        let cancel_active_motion = options.reduced_motion && !was_reduced;
        if was_reduced != options.reduced_motion {
            local.extend(tree.text_reveals().map(|(node, _)| node));
        }
        if cancel_active_motion {
            local.extend(self.indexed.motion.iter().filter(|&node| {
                self.nodes.get(node).and_then(|entry| entry.motion.as_ref()?.rest_at()).is_some_and(|rest| rest > options.now)
            }));
        }
        let mut replies = Vec::new();
        let exiting = delta.retired.iter().filter_map(|retired| match *retired {
            RetiredNode::Exiting { ticket, .. } if tree.accepts_exit(ticket) => Some(ticket.node),
            _ => None,
        });
        let independent =
            if exiting.clone().next().is_some() { self.ghosts.keys().chain(exiting).collect() } else { DirtyBitmap::default() };
        for &retired in &delta.retired {
            match retired {
                RetiredNode::Destroyed(node) => {
                    self.set_node(node, None);
                    self.slot_offsets.remove(node);
                    self.ghosts.remove(node);
                    scroll_updates.insert(node);
                    self.drawings.insert(node, None);
                }
                RetiredNode::Exiting { ticket, visible } if tree.accepts_exit(ticket) => {
                    let node = ticket.node;
                    local.insert(node);
                    if !options.reduced_motion
                        && let Some(ghost) = self.capture_exit(tree, ticket, visible, options.now, &independent)
                    {
                        self.ghosts.insert(node, Arc::new(ghost));
                    } else {
                        replies.push(HostReply::ExitFinished(ticket));
                    }
                }
                RetiredNode::Exiting { .. } => {}
            }
        }
        let mut finished = std::mem::take(&mut self.finished_exits);
        if !self.ghosts.is_empty() {
            for (_, ghost) in self.ghosts.iter() {
                if options.reduced_motion || !ghost.opacity.moving(options.now) || !tree.accepts_exit(ghost.ticket) {
                    finished.push(ghost.ticket);
                }
            }
        }
        finished.used().sort_unstable_by_key(|ticket| ticket.node);
        for &ticket in finished.used().iter() {
            self.ghosts.remove(ticket.node);
            local.insert(ticket.node);
            if tree.accepts_exit(ticket) {
                replies.push(HostReply::ExitFinished(ticket));
            }
        }

        finished.finish();
        self.finished_exits = finished;

        let editor =
            tree.focus().filter(|_| options.window_active).and_then(|id| tree.editor(id).map(|editor| (id, editor.document_rev())));
        let previous_blink = self.blink.map(|(node, rev, _)| (node, rev));
        if previous_blink != editor || editor.is_some_and(|(node, _)| delta.editor_dirty.contains(&node)) {
            local.extend(previous_blink.map(|(node, _)| node));
            local.extend(editor.map(|(node, _)| node));
            self.blink = editor.map(|(id, revision)| (id, revision, options.now));
        }

        let image_generation = Image::pixel_generation();
        if self.image_generation != image_generation {
            self.image_generation = image_generation;
            for node in self.indexed.images.iter() {
                if !local.contains(&node) && self.nodes.get(node).is_some_and(|entry| entry.images != image_versions(tree, node)) {
                    local.insert(node);
                }
            }
        }
        scroll_updates.extend(local.iter().filter(|&node| layout.scroll_range(node).is_some() || self.scrolls.get(node).is_some()));
        for node in scroll_updates.iter() {
            let port = layout.scroll_range(node).filter(|_| tree.is_live(node));
            let (placement, track) = port.map_or((None, None), |range| {
                let visual_offset = layout.visual_scroll_offset(node);
                let (scrollbars, thumb_travel) =
                    self.scrollbars.placements(tree, layout, node, self.scrolls.get(node), &mut self.storage.parts);
                let track =
                    tree.scroll(node).and_then(|slot| slot.track).map(|active| ScrollTrackPlacement { active, range, thumb_travel });
                (Some(ScrollPlacement { offset: Vec2::new(-visual_offset.x, -visual_offset.y), scrollbars }), track)
            });
            if self.scrolls.get(node) != placement.as_ref() {
                self.invalidations.placement(self.nodes.get(node));
                self.scrolls.set_recycled(node, placement, &mut self.sampling.pools.scrolls);
                self.metrics.scroll_wrappers_updated = self.metrics.scroll_wrappers_updated.saturating_add(1);
            }
            if self.scroll_tracks.get(node) != track.as_ref() {
                let tracks = Arc::make_mut(&mut self.scroll_tracks);
                if let Some(track) = track {
                    tracks.insert(node, track);
                } else {
                    tracks.remove(node);
                }
            }
        }
        scroll_updates.clear();
        self.scroll_dirty = scroll_updates;
        let mut branches = std::mem::take(&mut self.branch_dirty);
        for node in local.iter().chain(delta.topology_dirty.iter()) {
            self.mark_branch(tree, node, &mut branches);
        }
        for (node, offset) in placement_changes {
            // Exits use their last placement until the retained subtree is destroyed.
            if !tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::EXITING))
                && self.slot_offsets.set(node, offset)
                && let Some(parent) = tree.physical_parent(node).filter(|_| !branches.contains(&node))
            {
                self.invalidations.placement(self.nodes.get(node));
                self.changed_children.entry(parent).expect("physical parent is allocated").or_default().push(node);
                self.mark_branch(tree, parent, &mut branches);
            }
        }
        // A hidden parent can stop descent before the compiler reaches its previous children.
        // Clear their scene slots so a subsequent retirement cannot capture a stale drawing.
        for node in local.iter() {
            if !self.ghosts.contains_key(node) && (!tree.is_live(node) || layout.bounds(node).is_none()) {
                self.hide_node(node);
            }
        }

        let mut compile = Compile {
            owner: self,
            tree,
            layout,
            text,
            options: &options,
            local,
            branches,
            topology_dirty: &delta.topology_dirty,
            immediate_layout: !delta.scroll_dirty.is_empty() || !layout.scroll_changed().is_empty(),
            cancel_active_motion,
        };
        let root = compile.node(tree.root());
        let size = options.viewport.size;
        let background = if options.transparent_window { Color::TRANSPARENT } else { tree.theme().get(ColorToken::Background) };
        let scene = if let Some(scene) = compile
            .owner
            .last_scene
            .as_ref()
            .filter(|scene| scene.matches(size, background, root.as_ref(), &compile.owner.scrolls, &compile.owner.scroll_tracks))
        {
            scene.clone()
        } else {
            let retained_translations = compile
                .owner
                .last_scene
                .as_ref()
                .filter(|previous| root.as_ref().zip(previous.root.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(a, b)))
                .map(|previous| previous.translations.clone());
            let translations = retained_translations.unwrap_or_else(|| compile.owner.translations(options.now));
            let previous = compile.owner.last_scene.as_deref();
            let changes = compile.owner.invalidations.publish(previous.and_then(PaintScene::revision));
            let scene = PaintScene::new(
                (size, background),
                root,
                compile.owner.scrolls.clone(),
                translations,
                compile.owner.scroll_tracks.clone(),
                previous,
                &mut compile.owner.storage,
            )
            .with_changes(changes);
            let scene = compile.owner.storage.scenes.store(scene);
            compile.owner.last_scene = Some(scene.clone());
            compile.owner.resting_draw = None;
            scene
        };
        let (draw, sample) = if scene.timed_at(options.now) {
            scene.sample_with_scratch::<true>(options.now, &mut compile.owner.sampling)
        } else if let Some(draw) = &compile.owner.resting_draw {
            (draw.clone(), Default::default())
        } else {
            let (draw, _) = scene.sample_with_scratch::<false>(options.now, &mut compile.owner.sampling);
            compile.owner.resting_draw = Some(draw.clone());
            (draw, Default::default())
        };
        compile.owner.metrics.record_sample(sample.nodes, sample.spans);
        if options.verify {
            compile.verify_draw(&draw, size, background, image_generation);
        }
        let motion_deadline = scene
            .motion_end(options.now)
            .map(|end| if options.sample_motion_at_rest { Duration::from_secs_f64(end) } else { options.frame_deadline(end) });
        let blink = compile.owner.blink.map(|(_, _, start)| {
            let next = ((options.now - start).max(0.0) * 2.0).floor() * 0.5 + 0.5 + start;
            octara_runtime::task::coalesced_deadline(Duration::from_secs_f64(next), 7)
        });
        let next_deadline = motion_deadline.into_iter().chain(blink).chain(scrollbar_deadline).min();
        for node in compile.branches.iter() {
            compile.owner.changed_children.remove(node);
        }
        compile.local.clear();
        compile.branches.clear();
        compile.owner.local_dirty = compile.local;
        compile.owner.branch_dirty = compile.branches;
        PaintFrame {
            draw,
            has_projected_layers: scene.has_projected_layers(),
            scene: (motion_deadline.is_some()
                || blink.is_some()
                || scene.scroll_horizon().is_some()
                || scene.has_persistent_translations()
                || scene.uses_shader_clock())
            .then_some(scene),
            replies,
            next_deadline,
        }
    }

    fn mark_branch(&mut self, tree: &Tree, node: NodeId, branches: &mut DirtyBitmap) {
        let mut ancestor = Some(node);
        while let Some(id) = ancestor.filter(|&id| branches.insert(id)) {
            ancestor = tree.physical_parent(id);
            if let Some(parent) = ancestor {
                self.changed_children.entry(parent).expect("physical parent is allocated").or_default().push(id);
            }
        }
    }

    fn hide_node(&mut self, node: NodeId) {
        if let Some(current) = self.nodes.get(node).filter(|current| current.scene.is_some()) {
            let retained = current.motion.as_ref().map(|track| RetainedNode { motion: Some(track.clone()), ..RetainedNode::default() });
            self.set_node(node, retained);
        }
    }

    fn capture_exit(&self, tree: &Tree, ticket: ExitTicket, visible_only: bool, now: f64, independent: &DirtyBitmap) -> Option<ExitGhost> {
        let node = ticket.node;
        let snapshot = self.nodes.get(node)?.scene.as_ref()?;
        let element = snapshot.element.as_ref()?;
        let bounds = element.flip_at(now, snapshot.contains_native()).map_or(Some(element.bounds), |flip| {
            let source = flip.clip.map_or(element.bounds, |clip| element.bounds.intersect(&clip));
            octara_model::style::project_plane_rect(&flip.transform.device_matrix(element.bounds, 1.0), source)
        })?;
        let scrolls_at_exit = sample_scroll_tracks(&self.scrolls, &self.scroll_tracks, now, None);
        let mut retiring = Vec::new();
        let mut ancestors = SmallVec::<[_; 8]>::new();
        let mut inherited_opacity = 1.0_f64;
        let mut scope = snapshot.scope;
        let mut live_scope = snapshot.scope;
        let slot_offset = self.slot_offsets.get(node).copied().unwrap_or_default();
        let mut to_ancestor = slot_offset;
        for parent in std::iter::successors(tree.physical_parent(node), |&parent| tree.physical_parent(parent)) {
            let ancestor = self.nodes.get(parent)?.scene.as_ref()?.element.as_ref()?;
            let opacity = ancestor.motion.as_ref().map_or(ancestor.visual, |track| track.visual(now)).opacity;
            if opacity <= 0.0 {
                return None;
            }
            let (clips, scrolls) = ancestor.take_scope(&mut scope);
            let offset =
                if scrolls { scrolls_at_exit.get(parent).map_or(Vec2::default(), |placement| placement.offset) } else { Vec2::default() };
            let clip = if clips || parent == tree.root() || parent == tree.overlay_root() { ancestor.clip_at(now) } else { None };
            if !tree.is_live(parent) {
                ancestor.take_scope(&mut live_scope);
                inherited_opacity *= f64::from(opacity.min(1.0));
                let clip = clip.clone().map(|mut clip| {
                    clip.translate(-to_ancestor.x, -to_ancestor.y);
                    clip
                });
                retiring.push((parent, clip, offset));
            }
            let placement = self.slot_offsets.get(parent).copied().unwrap_or_default();
            to_ancestor.x += placement.x;
            to_ancestor.y += placement.y;
            ancestors.push((clip, offset, placement));
        }
        if visible_only {
            let size = self.last_scene.as_ref()?.size;
            let mut clip = Rect::new(0.0, 0.0, size.width, size.height);
            let mut offset = Vec2::default();
            for (parent_clip, scroll, placement) in ancestors.into_iter().rev() {
                offset.x += placement.x;
                offset.y += placement.y;
                if let Some(parent_clip) = parent_clip {
                    let rect = match parent_clip {
                        Item::PushClip { rect, .. } => Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h),
                        Item::PushAxisClip { rect, horizontal: true, .. } => Rect::new(rect.x + offset.x, clip.y, rect.w, clip.h),
                        Item::PushAxisClip { rect, horizontal: false, .. } => Rect::new(clip.x, rect.y + offset.y, clip.w, rect.h),
                        _ => unreachable!("paint ancestor clip"),
                    };
                    clip = clip.intersect(&rect);
                }
                offset.x += scroll.x;
                offset.y += scroll.y;
            }
            let bounds = Rect::new(bounds.x + offset.x + slot_offset.x, bounds.y + offset.y + slot_offset.y, bounds.w, bounds.h);
            if bounds.intersect(&clip).is_empty() {
                return None;
            }
        }
        let mut opacity = Track::new(inherited_opacity);
        opacity.retarget(0.0, now, element.visual.motion.opacity, PropClass::Opacity);
        if !opacity.moving(now) {
            return None;
        }
        ExitGhost::capture(
            ticket,
            snapshot,
            now,
            opacity,
            independent,
            ExitScope { live: live_scope, retiring: &retiring },
            &scrolls_at_exit,
        )
    }

    fn translations(&mut self, now: f64) -> Arc<[Translation]> {
        let mut translations: Vec<_> = self
            .indexed
            .translations
            .iter()
            .filter_map(|node| {
                let retained = self.nodes.get(node)?;
                if let Some(track) = retained.scene.as_ref()?.compositor_translation {
                    let until = if track.distance.target() == 0.0 { track.distance.rest_at(now)? } else { f64::INFINITY };
                    return Some(Translation { node, motion: TranslationMotion::Authored(track), until });
                }
                let motion = retained.motion.as_ref()?;
                let until = motion.layout_rest_at(now)?;
                Some(Translation { node, motion: TranslationMotion::Layout(motion.clone()), until })
            })
            .collect();
        translations.sort_unstable_by(|a, b| a.until.total_cmp(&b.until).then_with(|| a.node.cmp(&b.node)));
        self.storage.translations.store_slice(translations.into_iter())
    }

    pub(crate) fn commit(&mut self) {
        self.scrollbars.commit();
        if self.stage.take().is_some() {
            for node in self.drawings.undo_keys() {
                if let Some(drawing) = self.drawings.get(node).and_then(Option::as_ref) {
                    self.cache.insert(node, DrawingCache { settled: Some(drawing.clone()), completed: None });
                } else {
                    self.cache.remove(node);
                }
            }
            self.drawings.rollback();
            self.nodes.commit();
            self.slot_offsets.commit();
            self.ghosts.commit();
        }
    }

    pub(crate) fn rollback(&mut self) {
        self.scrollbars.rollback();
        let Some(stage) = self.stage.take() else { return };
        self.local_dirty.extend(self.nodes.undo_keys());
        self.nodes.rollback();
        self.slot_offsets.rollback();
        for node in self.local_dirty.iter() {
            self.indexed.update(node, self.nodes.get(node));
        }
        self.local_dirty.clear();
        self.ghosts.rollback();
        self.drawings.rollback();
        self.scrolls = stage.scrolls;
        self.scroll_tracks = stage.scroll_tracks;
        self.blink = stage.blink;
        self.window_active = stage.window_active;
        self.image_generation = stage.image_generation;
        self.reduced_motion = stage.reduced_motion;
        self.native_snapshots = stage.native_snapshots;
        // The tree retains speculative writes. Completed local drawings remain usable by key on retry.
    }

    pub(crate) fn built(&self) -> u64 {
        self.metrics.drawings_compiled
    }

    pub(crate) fn scrollbar_hit(
        &self,
        tree: &Tree,
        layout: &LayoutKernel,
        node: NodeId,
        position: Point,
    ) -> Option<octara_tree::arbiter::ScrollbarHit> {
        scrollbars::hit(tree, layout, node, position)
    }

    pub(crate) fn update_scrollbars(
        &mut self,
        hovered: Option<octara_tree::arbiter::ScrollbarKey>,
        dragged: Option<octara_tree::arbiter::ScrollbarKey>,
    ) -> bool {
        self.scrollbars.interact(hovered, dragged)
    }

    pub(crate) fn metrics(&self) -> PaintMetrics {
        self.metrics
    }
}

#[derive(Default)]
struct RetainedFlags {
    images: DirtyBitmap,
    motion: DirtyBitmap,
    translations: DirtyBitmap,
}

impl RetainedFlags {
    fn update(&mut self, node: NodeId, entry: Option<&RetainedNode>) {
        let has_images = entry.is_some_and(|entry| !entry.images.is_empty());
        let has_motion = entry.and_then(|entry| entry.motion.as_ref()?.rest_at()).is_some();
        let translates = entry
            .and_then(|entry| entry.scene.as_ref())
            .is_some_and(|scene| scene.translates || scene.compositor_translation.is_some_and(|track| track.distance != Track::new(0.0)));
        for (column, present) in [(&mut self.images, has_images), (&mut self.motion, has_motion), (&mut self.translations, translates)] {
            if present {
                column.insert(node);
            } else {
                column.remove(node);
            }
        }
    }
}
