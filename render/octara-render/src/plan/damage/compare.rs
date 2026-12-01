//! Retained damage comparison and sampled paint geometry.

use super::*;

pub(super) struct RefreshedPaints {
    entities: DirtyBitmap,
    synthetic: bool,
}

impl RefreshedPaints {
    pub(super) fn new(nodes: &[NodeId]) -> Self {
        Self { entities: nodes.iter().copied().collect(), synthetic: nodes.contains(&NodeId::SYNTHETIC) }
    }

    fn contains(&self, node: NodeId) -> bool {
        if node.is_synthetic() { self.synthetic } else { self.entities.contains(&node) }
    }
}

pub(super) fn scene_damage(mut old: &[Entry], mut new: &[Entry], plane: Option<Rect>) -> Option<Vec<Rect>> {
    let all_new = new;
    // Insertion/removal changes indices. Keep the shared painter prefix and suffix out of damage.
    while let (Some((a, left)), Some((b, right))) = (old.split_first(), new.split_first())
        && a.same(b)
    {
        (old, new) = (left, right);
    }
    while let (Some((a, left)), Some((b, right))) = (old.split_last(), new.split_last())
        && a.same(b)
    {
        (old, new) = (left, right);
    }
    let mut dirty = Vec::new();
    for index in 0..old.len().max(new.len()) {
        match (old.get(index), new.get(index)) {
            (Some(a), Some(b)) if a.same(b) => {}
            (Some(Entry::Layer(a)), Some(Entry::Layer(b))) if a.kind == b.kind && a.outer_clip == b.outer_clip => {
                let edit = scene_damage(&a.entries, &b.entries, b.source_plane(plane))?;
                if !edit.is_empty() && matches!(a.kind, LayerKind::Projection(_)) {
                    // Cropping and resampling can change the whole transformed allocation.
                    push_damage(&mut dirty, layer_bounds(a, plane)?, plane);
                    push_damage(&mut dirty, layer_bounds(b, plane)?, plane);
                } else {
                    for area in edit {
                        push_damage(&mut dirty, composite(area, b)?, plane);
                    }
                }
            }
            (a, b) => {
                for entry in [a, b].into_iter().flatten() {
                    push_damage(&mut dirty, entry_bounds(entry, plane)?, plane);
                }
            }
        }
    }
    expand_backdrop_damage(all_new, &mut dirty, plane);
    Some(dirty)
}

fn push_damage(dirty: &mut Vec<Rect>, area: Rect, plane: Option<Rect>) {
    let area = within(area, plane);
    if !area.is_empty() {
        dirty.push(area);
    }
}

fn expand_backdrop_damage(entries: &[Entry], dirty: &mut Vec<Rect>, plane: Option<Rect>) {
    if dirty.is_empty() {
        return;
    }
    let contains = |outer: Rect, inner: Rect| {
        outer.x <= inner.x && outer.y <= inner.y && outer.right() >= inner.right() && outer.bottom() >= inner.bottom()
    };
    let mut expanded = Vec::new();
    for entry in entries {
        if let Entry::Draw(draw) = entry
            && draw.state.blur_radius > 0.0
        {
            for &prior in dirty.iter() {
                let area = within(draw.state.bounds.intersect(&grow(prior, draw.state.blur_radius)), plane);
                if !area.is_empty() && !contains(prior, area) {
                    expanded.push(area);
                }
            }
            for area in expanded.drain(..) {
                if !dirty.iter().any(|&prior| contains(prior, area)) {
                    dirty.retain(|&prior| !contains(area, prior));
                    dirty.push(area);
                }
            }
        }
    }
}

pub(super) fn sampled_damage(entries: &[Entry], plane: Option<Rect>, refreshed: Option<&RefreshedPaints>) -> Option<Vec<Rect>> {
    let mut dirty = Vec::new();
    for entry in entries {
        let bounds = match entry {
            Entry::Draw(draw)
                if draw.state.sampled
                    || matches!(&draw.state.key, DrawIdentity::Custom { fallback, .. }
                        if refreshed.is_some_and(|nodes| nodes.contains(fallback.source))) =>
            {
                draw.state.bounds
            }
            Entry::Layer(layer) => match &layer.kind {
                LayerKind::Transition { active: true, .. } => return None,
                LayerKind::Transition { active: false, .. } => {
                    let bounds = within(layer_bounds(layer, plane)?, plane);
                    // An empty settled region still needs to retire its accepted history.
                    if bounds.is_empty() {
                        return None;
                    }
                    bounds
                }
                _ => {
                    let children = sampled_damage(&layer.entries, layer.source_plane(plane), refreshed)?;
                    if !children.is_empty() && matches!(layer.kind, LayerKind::Projection(_)) {
                        push_damage(&mut dirty, layer_bounds(layer, plane)?, plane);
                    } else {
                        for area in children {
                            push_damage(&mut dirty, composite(area, layer)?, plane);
                        }
                    }
                    continue;
                }
            },
            _ => continue,
        };
        push_damage(&mut dirty, bounds, plane);
    }
    expand_backdrop_damage(entries, &mut dirty, plane);
    Some(dirty)
}

fn entry_bounds(entry: &Entry, plane: Option<Rect>) -> Option<Rect> {
    let area = match entry {
        Entry::Draw(draw) => Some(draw.state.bounds),
        Entry::Layer(layer) => layer_bounds(layer, plane),
        Entry::History(_) => None,
    }?;
    Some(within(area, plane))
}

fn layer_bounds(layer: &Layer, plane: Option<Rect>) -> Option<Rect> {
    let mut bounds = Rect::default();
    let source = layer.source_plane(plane);
    for child in &layer.entries {
        bounds = union(bounds, entry_bounds(child, source)?);
    }
    composite(bounds, layer)
}

pub(super) fn composite(bounds: Rect, layer: &Layer) -> Option<Rect> {
    let area = match &layer.kind {
        LayerKind::Transition { active: true, .. } => return None,
        LayerKind::Projection(matrix) if !bounds.is_empty() => {
            let projected = projective::bounds(grow(bounds, 2.0), matrix);
            if projected.is_empty() {
                return Some(projected);
            }
            grow(projected, 1.0)
        }
        LayerKind::Transition { active: false, .. } => bounds,
        LayerKind::Opacity(_) | LayerKind::Projection(_) => return Some(bounds),
    };
    finite(area)?;
    Some(layer.outer_clip.as_deref().map_or(area, |clip| clip.apply(area)))
}

impl Geometry<'_> {
    fn glyph_bounds(&mut self, run: &GlyphRun, offset: Vec2, projected: bool) -> Rect {
        let key = GlyphInkKey::new(run, offset, projected);
        *self.glyph_ink.entry(key).or_insert_with_key(|key| {
            if let Some(ink) = self.prior_ink.and_then(|prior| prior.get(key)) {
                return *ink;
            }
            let scale = self.scale;
            let mut ink = Rect::default();
            for (glyph, _) in run.placed_colored_at(offset, 1.0) {
                if let Some(glyph) = self.glyphs.place(run, glyph, scale, projected || scale > BITMAP_SCALE_LIMIT) {
                    let [x, y, w, h] = glyph.rect;
                    ink = union(ink, Rect::new(x, y, w, h));
                }
            }
            ink
        })
    }

    pub(super) fn draw_bounds(&mut self, placed: PlacedItem<'_>, clip: Option<&Clip>, projected: bool) -> Option<Rect> {
        let scale = self.scale;
        let (offset, shift) = if self.spatial {
            (placed.local_offset, placed.spatial_offset_px)
        } else if matches!(placed.item, Item::Glyphs(_) | Item::Path(_)) {
            raster_offsets(placed)
        } else {
            (placed.offset, Vec2::default())
        };
        let pixels = |bounds| translated(scaled(bounds, offset, scale), shift);
        let image_bounds = |placement, bounds| grow(pixels(placement), 0.5).intersect(&grow(pixels(bounds), 0.5));
        let bounds = match placed.item {
            Item::Quad(quad) => pixels(quad.rect),
            Item::Shadow(shadow) => grow(pixels(shadow.rect), shadow.reach() * scale),
            Item::Image(image) => image_bounds(image.rect, image.bounds),
            Item::ExternalTexture(image) => image_bounds(image.rect, image.bounds),
            Item::Custom(paint) => {
                // Author backdrops may read any pixel in their cropped canvas. The extra pixel
                // covers the floor of its origin and ceil of its extent before the scissor rounds.
                grow(pixels(paint.fallback.rect), 1.0)
            }
            Item::Native { rect, .. } => pixels(*rect),
            Item::Glyphs(run) => translated(self.glyph_bounds(run, offset, projected), shift),
            Item::Path(_) => {
                let item = placed.item.placed(offset, placed.fade);
                let Item::Path(path) = &item else { unreachable!("path paint") };
                let limit = f32::MAX / 4.0;
                paths::place_translated(path, scale, (-limit, -limit, limit, limit), shift)
                    .map_or_else(Rect::default, |p| Rect::new(p.x as f32, p.y as f32, p.width as f32, p.height as f32))
            }
            _ => unreachable!("drawing item"),
        };
        finite(bounds)?;
        if bounds.is_empty() {
            return Some(Rect::default());
        }
        let area = grow(bounds, 1.0);
        Some(clip.map_or(area, |clip| clip.apply(area)))
    }
}
