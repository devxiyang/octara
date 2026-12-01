//! Node compilation and changes to retained child lists.

use super::*;

pub(in crate::paint) struct Compile<'a> {
    pub(in crate::paint) owner: &'a mut PaintCompiler,
    pub(in crate::paint) tree: &'a Tree,
    pub(in crate::paint) layout: &'a LayoutKernel,
    pub(in crate::paint) text: &'a mut TextEngine,
    pub(in crate::paint) options: &'a CompileOptions<'a>,
    pub(super) local: DirtyBitmap,
    pub(super) branches: DirtyBitmap,
    pub(super) topology_dirty: &'a DirtyBitmap,
    pub(super) immediate_layout: bool,
    pub(super) cancel_active_motion: bool,
}

impl Compile<'_> {
    pub(super) fn node(&mut self, node: NodeId) -> Option<Arc<PaintNode>> {
        let previous = self.owner.nodes.get(node);
        if !self.branches.contains(&node) {
            return previous.and_then(|entry| entry.scene.clone());
        }
        let result = if self.tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::EXITING)) {
            let ghost = self.owner.ghosts.get(node).cloned();
            let previous_scene = previous.and_then(|entry| entry.scene.clone());
            let previous_scene = previous_scene.as_deref();
            let scope = ghost.as_ref().map_or_else(|| previous_scene.map_or_else(Scope::default, |scene| scene.scope), |ghost| ghost.scope);
            let previous_children = previous_scene.map(|scene| scene.children.clone());
            let children = self.children(node, previous_children);
            let paint = PaintNode::ghost(ghost, children, scope, previous_scene, &mut self.owner.storage);
            RetainedNode { scene: Some(self.owner.storage.nodes.store(paint)), ..RetainedNode::default() }
        } else {
            let previous_scene = previous.and_then(|entry| entry.scene.clone());
            let previous_scene = previous_scene.as_deref();
            let previous_children = previous_scene.map(|scene| scene.children.clone());
            let existing = previous_scene.and_then(|scene| scene.element.as_ref());
            let (element, images) = if let Some(element) = existing.filter(|_| !self.local.contains(&node)) {
                (element.clone(), previous.expect("retained element").images.clone())
            } else {
                let (bounds, local) = self.geometry(node)?;
                let visual = self.tree.visual(node);
                let binding = self.tree.paint(node).and_then(|slot| slot.transition.as_ref());
                let motion = (!visual.motion.is_none() || binding.is_some()).then(|| {
                    let world = self.layout.paint_bounds(node).unwrap_or(bounds);
                    let parent = self.tree.physical_parent(node);
                    let parent_bounds = parent.and_then(|parent| self.layout.paint_bounds(parent)).unwrap_or_default();
                    let relative = Rect::new(world.x - parent_bounds.x, world.y - parent_bounds.y, bounds.w, bounds.h);
                    let previous_motion = previous
                        .and_then(|entry| entry.motion.as_deref())
                        .filter(|motion| !self.cancel_active_motion || motion.rest_at().is_none_or(|rest| rest <= self.options.now));
                    Arc::new(NodeMotion::updated(
                        previous_motion,
                        TargetMotion { bounds: relative, parent, visual, transition: binding.map(|binding| (binding.key, binding.curve)) },
                        MotionOptions {
                            now: self.options.now,
                            reduced: self.options.reduced_motion,
                            immediate_layout: self.immediate_layout && self.layout.paint_slot_offset(node).is_some(),
                        },
                    ))
                });
                let previous_reveal = existing.and_then(|element| element.reveal);
                let samples = image_samples(self.tree, node);
                let key = self.draw_key(node, visual, local, &samples);
                self.owner.metrics.draw_keys_evaluated = self.owner.metrics.draw_keys_evaluated.saturating_add(1);
                let images = key.images.clone();
                let drawing = self.owner.cache.get(node).and_then(|entry| entry.get(&key)).unwrap_or_else(|| {
                    let drawing = self.drawing(node, key, samples);
                    let drawing = self.owner.storage.drawings.store(drawing);
                    self.owner.metrics.drawings_compiled = self.owner.metrics.drawings_compiled.saturating_add(1);
                    self.owner.cache.entry(node).expect("shown paint node").or_default().completed = Some(drawing.clone());
                    drawing
                });
                let reveal = self
                    .tree
                    .text_reveal(node)
                    .copied()
                    .filter(|reveal| reveal.enabled(self.options.reduced_motion))
                    .map(|reveal| TextRevealTrack::update(previous_reveal, reveal, self.options.now));
                let mut element = self.element(node, bounds, visual, &drawing, motion);
                element.reveal = reveal;
                element.reveal_tint = reveal.and_then(TextRevealTrack::tint).map(|color| color.resolve(self.tree.theme_at(node)).0);
                element.cache_own(existing.map(Arc::as_ref), &mut self.owner.storage);
                self.owner.drawings.insert(node, Some(drawing));
                (self.owner.storage.elements.store(element), images)
            };
            let motion = element.motion.clone();
            let children = self.children(node, previous_children);
            let translates = self.tree.children(node).is_empty()
                && !element.scroll
                && element.reveal.is_none()
                && element.caret.is_none()
                && element.transition.is_none()
                && element.visual.transform.is_none()
                && element.visual.translation.is_none()
                && !element.own.iter().any(|item| matches!(item, Item::Native { .. } | Item::Custom(_)))
                && motion.as_ref().is_some_and(|motion| motion.translation_only(self.options.now));
            let paint = PaintNode::element(element, children, translates, previous_scene, &mut self.owner.storage);
            let scene = Some(self.owner.storage.nodes.store(paint));
            RetainedNode { scene, motion, images }
        };
        self.owner.metrics.subtrees_rebuilt = self.owner.metrics.subtrees_rebuilt.saturating_add(1);
        let scene = result.scene.clone();
        self.owner.set_node(node, Some(result));
        scene
    }

    fn children(&mut self, node: NodeId, previous: Option<ChildList>) -> ChildList {
        let children = self.tree.children(node);
        let dirty = self.owner.changed_children.remove(node).unwrap_or_default();
        let height = (usize::BITS - children.len().leading_zeros()) as usize;
        let sparse = dirty.is_empty() || dirty.len().saturating_mul(height) < children.len();
        let mut rebuilt = 0;
        let list = if let Some(mut previous) = previous.filter(|previous| {
            sparse
                && !self.topology_dirty.contains(&node)
                && dirty.iter().all(|&child| previous.has_z_index(child, self.tree.stacking_key(child).1))
        }) {
            for child in dirty {
                let paint = ChildPaint { placement: self.slot_placement(child), node: self.node(child) };
                previous.replace(child, paint, &mut rebuilt, &mut self.owner.storage);
            }
            previous
        } else {
            let order = crate::paint_order(self.tree, node);
            ChildList::new(
                order.iter().map(|&child| {
                    let paint = ChildPaint { placement: self.slot_placement(child), node: self.node(child) };
                    (child, self.tree.stacking_key(child).1, paint)
                }),
                &mut rebuilt,
            )
        };
        self.owner.metrics.child_spans_rebuilt = self.owner.metrics.child_spans_rebuilt.saturating_add(rebuilt);
        list
    }

    #[cold]
    #[inline(never)]
    pub(super) fn verify_draw(&mut self, draw: &FrameScene, size: Size, background: Color, image_generation: u64) {
        let root = self.uncached_node(self.tree.root());
        if image_generation == Image::pixel_generation() {
            let scene = PaintScene::new(
                (size, background),
                root,
                self.owner.scrolls.clone(),
                self.owner.translations(self.options.now),
                self.owner.scroll_tracks.clone(),
                None,
                &mut self.owner.storage,
            );
            assert_eq!(draw.items(), scene.sample(self.options.now).items(), "incremental paint projection diverged");
        }
    }

    fn uncached_node(&mut self, node: NodeId) -> Option<Arc<PaintNode>> {
        if self.tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::EXITING)) {
            let ghost = self.owner.ghosts.get(node).cloned();
            let scope = self.owner.nodes.get(node).and_then(|entry| entry.scene.as_ref()).map_or_else(Scope::default, |scene| scene.scope);
            let children = self.uncached_children(node);
            return Some(Arc::new(PaintNode::ghost(ghost, children, scope, None, &mut self.owner.storage)));
        }
        let (bounds, local) = self.geometry(node)?;
        let visual = self.tree.visual(node);
        let samples = image_samples(self.tree, node);
        let drawing = self.drawing(node, self.draw_key(node, visual, local, &samples), samples);
        let motion = self.owner.nodes.get(node).and_then(|entry| entry.motion.clone());
        let mut element = self.element(node, bounds, visual, &drawing, motion);
        if let Some(sample) = self.owner.nodes.get(node).and_then(|entry| entry.scene.as_ref()?.element.as_ref()) {
            element.reveal = sample.reveal;
            element.reveal_tint = sample.reveal_tint;
        }
        element.cache_own(None, &mut self.owner.storage);
        let children = self.uncached_children(node);
        let translates = self.owner.nodes.get(node).and_then(|node| node.scene.as_ref()).is_some_and(|scene| scene.translates);
        Some(Arc::new(PaintNode::element(Arc::new(element), children, translates, None, &mut self.owner.storage)))
    }

    fn uncached_children(&mut self, node: NodeId) -> ChildList {
        let order = crate::paint_order(self.tree, node);
        ChildList::new(
            order.iter().map(|&child| {
                let placement = if self.tree.node(child).is_some_and(|core| core.flags.contains(NodeFlags::EXITING)) {
                    self.slot_placement(child)
                } else {
                    self.layout.paint_slot_offset(child).map(|offset| SlotPlacement::new(child, offset))
                };
                let paint = ChildPaint { placement, node: self.uncached_node(child) };
                (child, self.tree.stacking_key(child).1, paint)
            }),
            &mut 0,
        )
    }

    fn slot_placement(&self, node: NodeId) -> Option<SlotPlacement> {
        Some(SlotPlacement::new(node, *self.owner.slot_offsets.get(node)?))
    }
}
