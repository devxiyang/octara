//! Primitive packing in painter order from homogeneous buckets.

use super::*;
use crate::glyphs::BITMAP_SCALE_LIMIT;
use octara_model::paint::{PlacedDrawing, PlacedPrimitives, PrimitiveRun, Shadow};

pub(super) fn push_retained<'a>(
    (pass, resources, table): (&mut Pass, &mut ResourcePlan, &mut CompositorTable),
    (glyphs, cache, validate): (&mut GlyphCache, &mut ChunkPlanCache, &mut super::AtlasValidator<'_>),
    first: PlacedPrimitives<'a>,
    remaining: &mut std::iter::Peekable<impl Iterator<Item = PlacedDrawing<'a>>>,
    mut span: RetainedSpan,
    (scale, clip, visible): (f32, ClipState, Option<Rect>),
) -> usize {
    let cached = span.lookup(cache, validate);
    let mut drawing = first;
    let mut drawings = 0;
    let mut items = 0;
    loop {
        if drawings != 0 {
            items += drawing.buckets.items().len();
        }
        if cached == 0 {
            push_buckets(pass, resources, (glyphs, Some(cache)), table, drawing, scale, clip, visible);
        }
        drawings += 1;
        if (cached != 0 && drawings == cached)
            || !matches!(remaining.peek(), Some(PlacedDrawing::Primitives(next)) if next.follows(drawing) && span.matches(next.first()))
        {
            break;
        }
        let Some(PlacedDrawing::Primitives(next)) = remaining.next() else { unreachable!("peeked primitives") };
        drawing = next;
    }
    debug_assert!(cached == 0 || cached == drawings);
    span.finish(pass, resources, drawings);
    items
}

fn push_quad(
    pass: &mut Pass,
    cache: Option<&mut ChunkPlanCache>,
    placed: PlacedItem<'_>,
    value: Quad,
    scale: f32,
    origin: Vec2,
    base: Paint,
) {
    push_packed(pass, cache, placed, scale, origin, base, Draw::Quad, || quad(&value.placed(origin, placed.fade), scale, NO_CLIP, 0));
}

fn push_shadow(
    pass: &mut Pass,
    cache: Option<&mut ChunkPlanCache>,
    placed: PlacedItem<'_>,
    value: Shadow,
    scale: f32,
    origin: Vec2,
    base: Paint,
) {
    push_packed(pass, cache, placed, scale, origin, base, Draw::Shadow, || shadow(&value.placed(origin, placed.fade), scale, NO_CLIP, 0));
}

#[expect(clippy::too_many_arguments, reason = "packing uses placement and the active pass state")]
fn push_packed(
    pass: &mut Pass,
    cache: Option<&mut ChunkPlanCache>,
    placed: PlacedItem<'_>,
    scale: f32,
    origin: Vec2,
    base: Paint,
    draw: Draw,
    pack: impl FnOnce() -> Paint,
) {
    let (payload, primitive) = if let Some(cache) = cache {
        let packed = cache.primitive(placed, origin, scale, pack);
        let paint = packed.paint;
        pass.primitives.push(packed);
        (paint, pass.primitives.len() as u32)
    } else {
        (pack(), 0)
    };
    pass.push(Paint { primitive, clip: base.clip, clip_head: base.clip_head, spatial: base.spatial, ..payload }, draw);
}

fn push_glyphs(
    (pass, resources): (&mut Pass, &mut ResourcePlan),
    (glyphs, cache): (&mut GlyphCache, Option<&mut ChunkPlanCache>),
    run: &GlyphRun,
    placed: PlacedItem<'_>,
    scale: f32,
    (visible, reveal_slot): (Option<Rect>, u32),
    base: Paint,
) {
    let (offset, shift) = if pass.spatial { (placed.local_offset, Vec2::default()) } else { raster_offsets(placed) };
    let outlines = glyphs.use_outline() && !pass.bitmap_text && (pass.is_projected_source() || scale > BITMAP_SCALE_LIMIT);
    let density = pass.density.max(1.0);
    let shift = Vec2::new(shift.x * density, shift.y * density);
    let geometry = run.placed_colored_at(offset, placed.fade).filter_map(|(g, color)| {
        let color = color.to_rgba8();
        if color.a == 0 {
            return None;
        }
        let color = u32::from_le_bytes([color.r, color.g, color.b, color.a]);
        let glyph = glyphs.place(run, g, scale, outlines)?;
        let rect = glyph.rect;
        let paint = Paint { rect, shape: Shape::Glyph(None), ..Paint::default() };
        let request = GlyphRequest {
            key: glyph.key,
            image: glyph.image.clone(),
            pos: [rect[0], rect[1]],
            vector_scale: glyph.vector_scale,
            outline_size: glyph.outline_size,
            color,
            byte_end: u32::try_from(g.source_end).unwrap_or(u32::MAX),
            reveal_slot: 0,
        };
        Some(ChunkInstance::glyph(paint, request))
    });
    let visible_rect = |paint: Paint| {
        let [x, y, w, h] = paint.rect;
        let rect = Rect::new(x + shift.x, y + shift.y, w, h);
        visible.is_none_or(|visible| !rect.intersect(&visible).is_empty()).then_some(rect)
    };
    if let Some(cache) = cache {
        let instances = cache.get(placed, offset, scale, outlines, || geometry.collect());
        for (index, instance) in instances.iter().enumerate() {
            if let Some(rect) = visible_rect(instance.paint) {
                let sample = append_glyph(pass, resources, instance.glyph.clone(), rect, base, reveal_slot);
                resources.hints.add(sample, index, &instances);
            }
        }
    } else {
        for instance in geometry {
            if let Some(rect) = visible_rect(instance.paint) {
                append_glyph(pass, resources, instance.glyph, rect, base, reveal_slot);
            }
        }
    }
}

fn append_glyph(
    pass: &mut Pass,
    resources: &mut ResourcePlan,
    mut glyph: GlyphRequest,
    rect: Rect,
    base: Paint,
    reveal_slot: u32,
) -> usize {
    let index = resources.samples.len();
    glyph.pos = [rect.x, rect.y];
    glyph.reveal_slot = reveal_slot;
    resources.samples.push(DrawSample::Glyph(glyph));
    pass.push(Paint { rect: xywh(rect), shape: Shape::Glyph(None), ..base }, Draw::Sample(index));
    index
}

fn push_path(pass: &mut Pass, resources: &mut ResourcePlan, paint: &PathPaint, at: paths::Placed, scale: f32, shift: Vec2, base: Paint) {
    let index = resources.samples.len();
    resources.samples.push(DrawSample::Path(paint.clone(), at));
    let Rect { x, y, w, h } = paint.bounds;
    pass.push(
        Paint {
            rect: [at.x as f32, at.y as f32, at.width as f32, at.height as f32],
            shape: Shape::Path {
                bounds: [x * scale + shift.x, y * scale + shift.y, w * scale, h * scale],
                color: paint.color,
                gradient: paint.gradient,
                region: None,
            },
            ..base
        },
        Draw::Sample(index),
    );
}

/// Plans a frame using a reusable glyph raster cache and optional author paint sample time.
fn push_image(pass: &mut Pass, resources: &mut ResourcePlan, image_paint: ImagePaint, scale: f32, base: Paint, visible: Option<Rect>) {
    let frame = image_paint.image.frame();
    if image_paint.opacity <= 0.0 || frame.width == 0 || frame.height == 0 {
        return;
    }
    let mut instance = image(&image_paint, scale, base.clip, base.clip_head);
    if let Some(visible) = visible {
        let Shape::Image { bounds, .. } = instance.shape else { unreachable!("image paint") };
        let crop = visible.intersect(&clip_envelope(batch::rect(bounds)));
        if instance.visible_bounds(&crop).is_empty() {
            return;
        }
    }
    instance.spatial = base.spatial;
    let index = resources.samples.len();
    resources.samples.push(DrawSample::Image(image_paint));
    pass.push(instance, Draw::Sample(index));
}

#[expect(clippy::too_many_arguments, reason = "one batch shares pass, clipping and transform context")]
pub(super) fn push_buckets(
    pass: &mut Pass,
    resources: &mut ResourcePlan,
    (glyphs, mut cache): (&mut GlyphCache, Option<&mut ChunkPlanCache>),
    table: &mut CompositorTable,
    drawing: PlacedPrimitives<'_>,
    scale: f32,
    clip: ClipState,
    visible: Option<Rect>,
) {
    let first = drawing.first();
    let spatial = if pass.spatial {
        let row = table.row(first.spatial_id, first.spatial_offset_px).expect("placed drawing has a compositor row");
        for item in drawing.buckets.items() {
            table.record_coverage(drawing.item(item), row);
        }
        row
    } else {
        0
    };
    pass.active_chunk = first.chunk.map(|chunk| chunk.id);
    let origin = if pass.spatial { first.local_offset } else { first.offset };
    let base = Paint { clip: clip.bounds.map_or(NO_CLIP, xywh), clip_head: clip.head, spatial, ..Paint::default() };
    let glyph_visible = visible.map(|visible| clip.bounds.map_or(visible, |rect| visible.intersect(&clip_envelope(rect))));
    for (items, run) in drawing.buckets.runs() {
        match run {
            PrimitiveRun::Quads(values) => {
                for (item, &value) in items.iter().zip(values) {
                    push_quad(pass, cache.as_deref_mut(), drawing.item(item), value, scale, origin, base);
                }
            }
            PrimitiveRun::Shadows(values) => {
                for (item, &value) in items.iter().zip(values) {
                    push_shadow(pass, cache.as_deref_mut(), drawing.item(item), value, scale, origin, base);
                }
            }
            PrimitiveRun::Images(values) => {
                for value in values {
                    push_image(pass, resources, value.clone().placed(origin, first.fade), scale, base, visible);
                }
            }
            PrimitiveRun::Glyphs(values) => {
                if glyph_visible.is_some_and(|visible| visible.is_empty()) {
                    continue;
                }
                for (item, value) in items.iter().zip(values) {
                    push_glyphs(
                        (pass, resources),
                        (glyphs, cache.as_deref_mut()),
                        value,
                        drawing.item(item),
                        scale,
                        (glyph_visible, table.reveal_row(value.source)),
                        base,
                    );
                }
            }
            PrimitiveRun::Paths(values) => {
                let (offset, shift) = if pass.spatial { (origin, Vec2::default()) } else { raster_offsets(first) };
                let density = pass.density.max(1.0);
                let shift = Vec2::new(shift.x * density, shift.y * density);
                let crop = visible.map_or(super::placement::UNCROPPED, |visible| paths::raster_window(visible, clip.bounds));
                for path in values {
                    let path = if offset == Vec2::default() && first.fade >= 1.0 {
                        Cow::Borrowed(path)
                    } else {
                        Cow::Owned(path.clone().placed(offset, first.fade))
                    };
                    if let Some(at) = paths::place_translated(&path, scale, crop, shift) {
                        push_path(pass, resources, &path, at, scale, shift, base);
                    }
                }
            }
        }
    }
}
