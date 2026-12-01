//! Sampling and placing an element's retained drawing.

use super::*;

impl Element {
    pub(in crate::paint) fn take_scope(&self, scope: &mut Scope) -> (bool, bool) {
        let clips = scope.clip == Some(self.source);
        let scrolls = scope.scroll == Some(self.source);
        if clips {
            scope.clip = self.scope.clip;
        }
        if scrolls {
            scope.scroll = self.scope.scroll;
        }
        (clips, scrolls)
    }

    pub(in crate::paint) fn child_scope(&self) -> Scope {
        Scope {
            clip: if self.overlay_root { None } else { self.child_clip.is_some().then_some(self.source).or(self.scope.clip) },
            scroll: self.scroll.then_some(self.source).or(self.scope.scroll),
        }
    }

    pub(in crate::paint) fn emit(
        &self,
        time: f64,
        contains_native: bool,
        compositor_translation: bool,
        children: impl FnOnce(&mut Vec<Part>),
        output: &mut Vec<Part>,
    ) {
        self.emit_layer(
            time,
            contains_native,
            compositor_translation,
            |bounds, visual, output| {
                self.emit_own(time, bounds, visual, output);
                let clipped = push_clip(self.sampled_clip(bounds, visual), output);
                if self.scroll {
                    let mut content = Vec::new();
                    children(&mut content);
                    output.push(self.scroll_content(bounds, content.into()));
                } else {
                    children(output);
                }
                pop_clip(clipped, output);
            },
            output,
        );
    }

    pub(in crate::paint) fn scroll_content(&self, bounds: Rect, parts: Arc<[Part]>) -> Part {
        Part::Chunk(
            ChunkRef::new(parts)
                .attached(ScrollPlacements::spatial_id(self.source), self.source)
                .with_scrollbars(Vec2::new(bounds.x - self.bounds.x, bounds.y - self.bounds.y)),
        )
    }

    pub(in crate::paint) fn projects_transform(&self, contains_native: bool) -> bool {
        // OS-native views use the host's layout coordinates. Their underlay cutouts
        // must paint into the parent surface, so skip the transform for this subtree.
        !contains_native && (self.visual.transform.is_some() || self.motion.as_ref().is_some_and(|motion| motion.projects_transform()))
    }

    pub(in crate::paint) fn translation_at(&self, time: f64, contains_native: bool) -> Option<Transform3D> {
        (!contains_native).then_some(())?;
        self.visual.translation?.transform(time)
    }

    pub(in crate::paint) fn flip_at(&self, time: f64, contains_native: bool) -> Option<octara_model::motion::FlipSample> {
        (!contains_native).then_some(())?;
        self.motion.as_ref()?.flip(self.bounds, time)
    }

    pub(in crate::paint) fn emit_layer(
        &self,
        time: f64,
        contains_native: bool,
        compositor_translation: bool,
        emit: impl FnOnce(Rect, Visual, &mut Vec<Part>),
        output: &mut Vec<Part>,
    ) {
        let bounds = self.bounds;
        let visual = self.motion.as_ref().map_or(self.visual, |track| track.visual(time));
        let alpha = visual.opacity.clamp(0.0, 1.0);
        if alpha == 0.0 {
            return;
        }
        let flip = self.flip_at(time, contains_native);
        let flip_clip =
            flip.and_then(|sample| sample.clip).map(|rect| Item::PushClip { source: self.source, rect, radius: radius(visual, rect) });
        let translation = (!compositor_translation).then(|| self.translation_at(time, contains_native)).flatten();
        if let Some(transform) = translation {
            output.push(Part::item(Item::PushTransform { source: self.source, rect: bounds, transform }));
        }
        if let Some(flip) = flip {
            output.push(Part::item(Item::PushTransform { source: self.source, rect: bounds, transform: flip.transform }));
        }
        let transform = visual.transform.filter(|_| !contains_native);
        if let Some(transform) = transform {
            output.push(Part::item(Item::PushTransform { source: self.source, rect: bounds, transform }));
        }
        let clipped = push_clip(flip_clip, output);
        let blend = alpha < 1.0 || self.transition.is_some();
        if let Some(transition) = &self.transition {
            let mut transition = transition.clone();
            transition.opacity = alpha;
            transition.progress = self.motion.as_ref().map_or(1.0, |motion| motion.transition_progress(time));
            if transition.progress == 1.0 {
                transition.run = transition.mount.clone();
            }
            output.push(Part::item(Item::PushTransition(transition)));
        } else if blend {
            output.push(Part::item(Item::PushLayer { source: self.source, opacity: alpha }));
        }
        emit(bounds, visual, output);
        if blend {
            output.push(Part::item(Item::PopLayer));
        }
        pop_clip(clipped, output);
        if transform.is_some() {
            output.push(Part::item(Item::PopLayer));
        }
        if flip.is_some() {
            output.push(Part::item(Item::PopLayer));
        }
        if translation.is_some() {
            output.push(Part::item(Item::PopLayer));
        }
    }

    pub(in crate::paint) fn cache_own(&mut self, previous: Option<&Self>, storage: &mut PaintStorage) {
        let prior = previous.and_then(|element| element.settled_own.as_ref());
        self.settled_own = self.own_chunk(f64::INFINITY, self.bounds, self.visual, prior, Some(storage));
    }

    pub(in crate::paint) fn emit_own(&self, time: f64, bounds: Rect, visual: Visual, output: &mut Vec<Part>) {
        let settled =
            bounds == self.bounds && visual == self.visual && !self.caret.as_ref().is_some_and(|(_, start)| caret_visible(*start, time));
        let chunk = if settled { self.settled_own.clone() } else { self.own_chunk(time, bounds, visual, None, None) };
        if let Some(chunk) = chunk {
            output.push(Part::Chunk(chunk));
        }
    }

    fn own_chunk(
        &self,
        time: f64,
        bounds: Rect,
        visual: Visual,
        previous: Option<&ChunkRef>,
        mut storage: Option<&mut PaintStorage>,
    ) -> Option<ChunkRef> {
        let offset = Vec2::new(bounds.x, bounds.y);
        let caret = self.caret.as_ref().and_then(|(caret, start)| {
            if !caret_visible(*start, time) {
                return None;
            }
            let mut caret = caret.clone();
            caret.translate(bounds.x - self.bounds.x, bounds.y - self.bounds.y);
            Some(Part::item(caret))
        });
        if !self.own.is_empty() || caret.is_some() || visual.ring.is_some() || visual.background.is_some() || self.scrolling_text.is_some()
        {
            let items = if visual != self.visual || bounds.w != self.bounds.w || bounds.h != self.bounds.h {
                let mut items = self.decoration.items(Rect::new(0.0, 0.0, bounds.w, bounds.h), visual);
                items.extend(self.own[self.content_start..].iter().cloned().map(|item| recolor_text(item, self.visual.text, visual.text)));
                items.into()
            } else {
                self.own.clone()
            };
            let drawing = (!items.is_empty()).then(|| PaintStorage::drawing(items, offset, &mut storage));
            let own: Arc<[Part]> = if let Some(text) = &self.scrolling_text {
                let items = if self.visual.text == visual.text {
                    text.items.clone()
                } else {
                    text.items.iter().cloned().map(|item| recolor_text(item, self.visual.text, visual.text)).collect()
                };
                let text_drawing = PaintStorage::drawing(items, offset, &mut storage);
                let parts = match caret {
                    Some(caret) => PaintStorage::parts([text_drawing, caret], &mut storage),
                    None => PaintStorage::parts([text_drawing], &mut storage),
                };
                let rect = Rect::new(bounds.x + text.clip.x, bounds.y + text.clip.y, text.clip.w, text.clip.h);
                let push = Part::item(Item::PushClip { source: self.source, rect, radius: [0.0; 4] });
                let prior = previous.and_then(|chunk| {
                    chunk.chunk.parts.iter().find_map(|part| match part {
                        Part::Chunk(chunk) => Some(chunk),
                        _ => None,
                    })
                });
                let chunk = retained_chunk(parts, None, prior, storage.as_deref_mut().map(|s| &mut s.chunks))
                    .attached(ScrollPlacements::text_spatial_id(self.source), self.source);
                let pop = Part::item(Item::PopClip);
                match drawing {
                    Some(drawing) => PaintStorage::parts([drawing, push, Part::Chunk(chunk), pop], &mut storage),
                    None => PaintStorage::parts([push, Part::Chunk(chunk), pop], &mut storage),
                }
            } else {
                match (drawing, caret) {
                    (Some(drawing), Some(caret)) => PaintStorage::parts([drawing, caret], &mut storage),
                    (Some(part), None) | (None, Some(part)) => PaintStorage::parts([part], &mut storage),
                    (None, None) => return None,
                }
            };
            return Some(retained_chunk(own, Some(self.own_coverage(bounds, visual)), previous, storage.map(|s| &mut s.chunks)));
        }
        None
    }

    fn own_coverage(&self, bounds: Rect, visual: Visual) -> Rect {
        let coverage = visual.ring.and_then(|ring| ring_rect(bounds, ring)).map_or(bounds, |ring| union(bounds, ring));
        self.decoration.shadow_bounds(bounds).fold(coverage, union)
    }

    pub(in crate::paint) fn coverage(&self, children: Option<Rect>, contains_native: bool) -> Option<Rect> {
        if self.transition.is_some() || self.projects_transform(contains_native) || self.visual.translation.is_some() {
            return None;
        }
        let mut children = children?;
        if let Some((clip, axes)) = self.child_clip {
            if self.scroll {
                let [x, y] = axes;
                children = union(
                    clip,
                    Rect::new(
                        if x { clip.x } else { children.x },
                        if y { clip.y } else { children.y },
                        if x { clip.w } else { children.w },
                        if y { clip.h } else { children.h },
                    ),
                );
            } else {
                children = restrict(children, clip, axes);
            }
        } else if self.scroll {
            return None;
        }
        let own = self.own_coverage(self.bounds, self.visual);
        Some(union(own, children))
    }

    pub(in crate::paint) fn clip_at(&self, time: f64) -> Option<Item> {
        let visual = self.motion.as_ref().map_or(self.visual, |track| track.visual(time));
        self.sampled_clip(self.bounds, visual)
    }

    pub(in crate::paint) fn sampled_clip(&self, bounds: Rect, visual: Visual) -> Option<Item> {
        let (mut clip, axes) = self.child_clip?;
        clip.x += bounds.x - self.bounds.x;
        clip.y += bounds.y - self.bounds.y;
        Item::clip(self.source, clip, axes, radius(visual, clip))
    }
}

fn recolor_text(mut item: Item, from: Color, to: Color) -> Item {
    match &mut item {
        Item::Glyphs(glyphs) if glyphs.color == from => glyphs.color = to,
        Item::Path(path) if path.color == from => path.color = to,
        _ => {}
    }
    item
}

fn restrict(bounds: Rect, clip: Rect, [x, y]: [bool; 2]) -> Rect {
    bounds.intersect(&Rect::new(
        if x { clip.x } else { bounds.x },
        if y { clip.y } else { bounds.y },
        if x { clip.w } else { bounds.w },
        if y { clip.h } else { bounds.h },
    ))
}
