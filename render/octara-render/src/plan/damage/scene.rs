//! Snapshot construction from retained paint items.

use super::*;

impl SceneSnapshot {
    /// Captures damage metadata using the same spatial planning mode as the renderer.
    /// Set `native_backdrops` when built-in backdrop filters draw natively.
    pub fn new(
        list: &FrameScene,
        scale: f32,
        extent: [u32; 2],
        glyphs: &mut GlyphCache,
        spatial: bool,
        native_backdrops: bool,
        previous: Option<&Self>,
    ) -> Self {
        let mut snapshot = Self {
            background: list.background,
            size: list.size,
            scale,
            extent,
            spatial,
            native_backdrops,
            manifest: Arc::downgrade(&list.chunks),
            changes: list.changes.clone(),
            scrolls: list.scrolls.downgrade().map(Identity),
            reveals: list.reveals.clone(),
            scene: None,
        };
        let previous = previous.filter(|old| snapshot.compatible(old));
        if scale.is_finite() && scale > 0.0 && !extent.contains(&0) {
            snapshot.scene = if let Some(old) = previous
                && old.manifest.ptr_eq(&snapshot.manifest)
                && old.scrolls == snapshot.scrolls
                && old.reveals == snapshot.reveals
                && old.scene.as_ref().is_some_and(|scene| !scene.has_external)
            {
                old.scene.clone()
            } else {
                let prior_ink = previous.and_then(|old| old.scene.as_deref()).map(|scene| &scene.glyph_ink);
                Scene::new(list, scale, glyphs, spatial, native_backdrops, prior_ink, snapshot.window()).map(Arc::new)
            };
        }
        snapshot
    }

    pub fn can_retain(&self) -> bool {
        self.scene.is_some()
    }

    fn compatible(&self, old: &Self) -> bool {
        self.extent == old.extent
            && self.scale == old.scale
            && self.size == old.size
            && self.spatial == old.spatial
            && self.native_backdrops == old.native_backdrops
    }

    pub(super) fn window(&self) -> Rect {
        Rect::new(0.0, 0.0, self.extent[0] as f32, self.extent[1] as f32)
    }

    /// Returns the damaged pixels, or `None` when the frame requires a full raster.
    pub fn damage_since(&self, old: &Self) -> Option<DamageRegion> {
        self.damage_since_with_refreshed_paints(old, &[])
    }

    /// Includes author paints that regenerated their output for an unchanged scene key.
    pub fn damage_since_with_refreshed_paints(&self, old: &Self, refreshed: &[NodeId]) -> Option<DamageRegion> {
        if !self.compatible(old) || self.background != old.background {
            return None;
        }
        let (before, after) = (old.scene.as_deref()?, self.scene.as_deref()?);
        let window = self.window();
        let refreshed_damage;
        let sampled = if refreshed.is_empty() {
            after.sampled.as_deref()?
        } else {
            let refreshed = RefreshedPaints::new(refreshed);
            refreshed_damage = sampled_damage(&after.entries, Some(window), Some(&refreshed))?;
            &refreshed_damage
        };
        let changed = if std::ptr::eq(before, after) { Vec::new() } else { scene_damage(&before.entries, &after.entries, Some(window))? };
        let authored =
            self.changes.as_ref().zip(old.changes.as_ref()).filter(|(next, previous)| next.previous_revision == Some(previous.revision));
        let authored = authored.into_iter().flat_map(|(next, _)| next.damage.iter().map(|rect| scaled(*rect, Vec2::default(), self.scale)));
        Some(DamageRegion::from_rects(changed.into_iter().chain(sampled.iter().copied()).chain(authored), self.extent))
    }
}

impl Scene {
    pub(super) fn new(
        list: &FrameScene,
        scale: f32,
        glyphs: &mut GlyphCache,
        spatial: bool,
        native_backdrops: bool,
        prior_ink: Option<&GlyphInk>,
        window: Rect,
    ) -> Option<Self> {
        let mut geometry = Geometry { scale, spatial, glyphs, prior_ink, glyph_ink: GlyphInk::default() };
        let mut scene = if spatial {
            let margin = Vec2::new(list.size.width * 0.5, list.size.height * 0.5);
            Self::walk(list.size, &mut geometry, native_backdrops, list.placed_items_with_margin_at(scale, margin), window)
        } else {
            Self::walk(list.size, &mut geometry, native_backdrops, list.placed_items_at(scale), window)
        }?;
        scene.glyph_ink = geometry.glyph_ink;
        Some(scene)
    }

    fn walk<'a>(
        size: Size,
        geometry: &mut Geometry<'_>,
        native_backdrops: bool,
        items: impl Iterator<Item = PlacedItem<'a>>,
        window: Rect,
    ) -> Option<Self> {
        let Geometry { scale, spatial, .. } = *geometry;
        let mut scene = Self { entries: Vec::new(), sampled: Some(Vec::new()), glyph_ink: GlyphInk::default(), has_external: false };
        let mut samples = false;
        let mut chain = vec![None];
        let mut layers: Vec<Layer> = Vec::new();
        let mut projections = 0;
        for placed in items {
            let clip = chain.last()?.clone();
            let pixels = |area| {
                if spatial {
                    translated(scaled(area, placed.local_offset, scale), placed.spatial_offset_px)
                } else {
                    scaled(area, placed.offset, scale)
                }
            };
            let layer_fade = if placed.fade < 1.0 { placed.fade } else { 1.0 };
            let kind = match placed.item {
                Item::PushLayer { opacity, .. } => Some(LayerKind::Opacity(*opacity * layer_fade)),
                Item::PushTransform { rect, transform, .. } => {
                    let rect = translated(*rect, placed.offset);
                    let matrix = transform.device_matrix(rect, scale);
                    matrix.iter().flatten().all(|v| v.is_finite()).then_some(())?;
                    projections += 1;
                    Some(LayerKind::Projection(Box::new(matrix)))
                }
                Item::PushTransition(paint) => {
                    samples = true;
                    Some(LayerKind::Transition {
                        active: paint.progress < 1.0,
                        opacity: paint.opacity * layer_fade,
                        history: History { mount: Identity(paint.mount.downgrade()), revision: paint.revision },
                        run: Identity(paint.run.downgrade()),
                        program: Identity(paint.program.downgrade()),
                    })
                }
                _ => None,
            };
            if let Some(kind) = kind {
                let clip_depth = chain.len();
                if !matches!(kind, LayerKind::Opacity(_)) {
                    chain.push(None);
                }
                layers.push(Layer { kind, outer_clip: clip, clip_depth, entries: Vec::new() });
                continue;
            }
            let entry = match placed.item {
                Item::PushClip { rect, radius, .. } => {
                    chain.push(Some(Clip::push(clip, pixels(*rect), *radius, spatial)?));
                    continue;
                }
                Item::PushAxisClip { rect, horizontal, .. } => {
                    let mut area = pixels(*rect);
                    let unrestricted = spatial || projections != 0;
                    let limit = f32::MAX / 4.0;
                    if *horizontal {
                        (area.y, area.h) = if unrestricted { (-limit, 2.0 * limit) } else { (0.0, size.height * scale) };
                    } else {
                        (area.x, area.w) = if unrestricted { (-limit, 2.0 * limit) } else { (0.0, size.width * scale) };
                    }
                    chain.push(Some(Clip::push(clip, area, [0.0; 4], spatial)?));
                    continue;
                }
                Item::PopClip => {
                    let min_depth = layers
                        .iter()
                        .rev()
                        .find(|layer| !matches!(layer.kind, LayerKind::Opacity(_)))
                        .map_or(1, |layer| layer.clip_depth + 1);
                    if chain.len() <= min_depth {
                        return None;
                    }
                    chain.pop();
                    continue;
                }
                Item::PopLayer => {
                    let layer = layers.pop()?;
                    if !matches!(layer.kind, LayerKind::Opacity(_)) {
                        chain.truncate(layer.clip_depth);
                    }
                    if matches!(layer.kind, LayerKind::Projection(_)) {
                        projections -= 1;
                    }
                    Entry::Layer(Box::new(layer))
                }
                Item::SkipTransition { mount, revision, .. } => {
                    Entry::History(History { mount: Identity(mount.downgrade()), revision: *revision })
                }
                Item::Native { cut: false, .. } => continue,
                _ => {
                    let bounds = geometry.draw_bounds(placed, clip.as_deref(), projections != 0)?;
                    if bounds.is_empty() {
                        continue;
                    }
                    let live_external = if let Item::ExternalTexture(image) = placed.item {
                        scene.has_external = true;
                        image.texture.frame_revision().is_none()
                    } else {
                        false
                    };
                    let sampled = live_external || is_sampled_effect(placed.item);
                    let blur_radius = match placed.item {
                        Item::Custom(paint) if native_backdrops => match paint.program.downcast_ref::<BackdropEffect>() {
                            Some(BackdropEffect::Builtin(filter)) => filter.device_radius(geometry.scale).ceil(),
                            _ => 0.0,
                        },
                        _ => 0.0,
                    };
                    samples |= sampled;
                    let external_revision = if matches!(placed.item, Item::ExternalTexture(_)) {
                        placed.chunk.map(|chunk| (chunk.id, chunk.content_rev))
                    } else {
                        None
                    };
                    Entry::Draw(Box::new(Draw {
                        state: DrawState {
                            key: DrawIdentity::new(placed.item, native_backdrops),
                            offset: placed.offset,
                            local_offset: placed.local_offset,
                            spatial_offset_px: placed.spatial_offset_px,
                            fade: placed.fade,
                            reveal: placed.reveal,
                            clip,
                            bounds,
                            sampled,
                            blur_radius,
                        },
                        external_revision,
                        #[cfg(debug_assertions)]
                        inspection_source: placed.item.inspection_source(),
                    }))
                }
            };
            if let Some(layer) = layers.last_mut() {
                layer.entries.push(entry);
            } else {
                scene.entries.push(entry);
            }
        }
        if samples {
            scene.sampled = sampled_damage(&scene.entries, Some(window), None);
        }
        (chain.len() == 1 && layers.is_empty()).then_some(scene)
    }
}

fn is_sampled_effect(item: &Item) -> bool {
    let Item::Custom(paint) = item else { return false };
    let program = &paint.program;
    program.downcast_ref::<ShaderMaterial>().is_some_and(|shader| shader.uses_time())
        || program.downcast_ref::<CustomPass>().is_some_and(|pass| pass.mode() == CustomPassMode::Volatile)
        || matches!(program.downcast_ref::<BackdropEffect>(), Some(BackdropEffect::Shader(_)))
}
