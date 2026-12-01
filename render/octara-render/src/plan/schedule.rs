//! Opaque core extraction and ordering for the four micro-pipelines.

mod compaction;
mod order;
mod scheduler;
mod segment;

pub use scheduler::DrawScheduler;

use super::batch::{Draw, NO_CLIP, Paint, Pass, PlannedBatch, Shape, grow, rect, xywh};
use super::bindless::{TextureIndices, draw_state};
use super::instances::{DrawInst, FRACTIONAL_CLIP, Instances, SPATIAL_CLIP, SPATIAL_SHIFT};
use super::{ChunkHeader, DrawSegment};
use crate::shape::{ClipStack, inner_rect};
use compaction::{DrawCompactor, DrawKey};
use octara_kernel::{ScanRect, Scanline};
use octara_model::geometry::Rect;
use octara_model::paint::ChunkId;
use order::DrawOrder;
use rustc_hash::FxHashMap;
use segment::{Segment, SegmentScratch};
use std::ops::Range;

// Stay comfortably within the depth precision and keep numeric order even on large lists.
pub(super) const MAX_DEPTH_STEPS: usize = 1 << 20;

fn safe_box(rect: Rect, radius: [f32; 4]) -> Rect {
    grow(rect, -radius.into_iter().fold(0.5, f32::max))
}

/// Return a rectangle on pixel boundaries covering exactly the fully covered centers.
fn core_pixels(r: Rect) -> Rect {
    if r.w < 0.0 || r.h < 0.0 {
        return Rect::default();
    }
    let x = (r.x - 0.5).ceil();
    let y = (r.y - 0.5).ceil();
    Rect::new(x, y, ((r.right() - 0.5).floor() + 1.0 - x).max(0.0), ((r.bottom() - 0.5).floor() + 1.0 - y).max(0.0))
}

fn raster_pixels(r: Rect, open_edge: bool) -> Rect {
    if r.is_empty() {
        return Rect::default();
    }
    let first = |edge: f32| if open_edge { (edge - 0.5).floor() + 1.0 } else { (edge - 0.5).ceil() };
    let x = first(r.x);
    let y = first(r.y);
    Rect::new(x, y, (r.right() - 0.5).ceil() - x, (r.bottom() - 0.5).ceil() - y)
}

fn opaque_core(paint: Paint, draw: &Draw, clips: &ClipStack, target: Rect) -> Rect {
    let shape = rect(paint.rect);
    let base = match paint.shape {
        Shape::Quad { fill, gradient, .. }
            if *draw == Draw::Quad
                && gradient.map_or_else(
                    || fill.is_some_and(|c| c.components[3] == 1.0),
                    |g| g.from.0.components[3] == 1.0 && g.to.0.components[3] == 1.0,
                ) =>
        {
            core_pixels(safe_box(shape, paint.radius))
        }
        Shape::Image { bounds, opacity: 1.0, region: Some(region), slices: None } if region.opaque => {
            core_pixels(safe_box(shape, [0.0; 4])).intersect(&core_pixels(safe_box(rect(bounds), paint.radius)))
        }
        _ => return Rect::default(),
    };
    // A rounded or fractional clip can safely occlude only where its coverage is one.
    let clip = if paint.clip == NO_CLIP { target } else { clips.safe_box(paint.clip_head, safe_box(rect(paint.clip), [0.0; 4])) };
    if clip.is_empty() {
        return Rect::default();
    }
    base.intersect(&core_pixels(clip)).intersect(&target)
}

fn quad_hole(paint: Paint, core: Rect) -> Rect {
    let Shape::Quad { border_widths, border_color, .. } = paint.shape else { return core };
    if border_color.components[3] == 0.0 || border_widths == [0.0; 4] {
        return core;
    }
    let [x, y, w, h] = paint.rect;
    let (inner, radius) = inner_rect(x, y, w, h, paint.radius, border_widths);
    if inner.is_empty() {
        return Rect::default();
    }
    core.intersect(&core_pixels(safe_box(inner, radius)))
}

fn transparent_hole(paint: Paint) -> Rect {
    match paint.shape {
        Shape::Quad { fill: None, gradient: None, border_widths, .. }
            if border_widths != [0.0; 4] && border_widths.iter().all(|&width| width >= 0.0) =>
        {
            let [x, y, w, h] = paint.rect;
            let (inner, radius) = inner_rect(x, y, w, h, paint.radius, border_widths);
            grow(safe_box(inner, radius), -0.5)
        }
        Shape::Image { slices: Some(slices), .. } => {
            let [x, y, w, h] = paint.rect;
            let [top, right, bottom, left] = slices.target;
            let x0 = (x + left).ceil();
            let y0 = (y + top).ceil();
            Rect::new(x0, y0, (x + w - right).floor() - x0, (y + h - bottom).floor() - y0)
        }
        _ => Rect::default(),
    }
}

/// Disjoint top, bottom, left and right strips. The unsplit shape uses the first slot.
fn hollow_frame(bounds: Rect, hole: Rect) -> [Rect; 4] {
    let hole = bounds.intersect(&hole);
    let Rect { x, y, w, h } = bounds;
    if hole.is_empty() {
        return [bounds, Rect::default(), Rect::default(), Rect::default()];
    }
    [
        Rect::new(x, y, w, hole.y - y),
        Rect::new(x, hole.bottom(), w, y + h - hole.bottom()),
        Rect::new(x, hole.y, hole.x - x, hole.h),
        Rect::new(hole.right(), hole.y, x + w - hole.right(), hole.h),
    ]
}

fn covered_pixels(rect: Rect) -> ScanRect {
    ScanRect::new(rect.x.ceil() as i32, rect.y.ceil() as i32, rect.right().floor() as i32, rect.bottom().floor() as i32)
}

fn candidate_pixels(rect: Rect) -> ScanRect {
    ScanRect::new(rect.x.floor() as i32, rect.y.floor() as i32, rect.right().ceil() as i32, rect.bottom().ceil() as i32)
}

fn strip_rect(ScanRect { min: [x, y], max: [right, bottom] }: ScanRect) -> Rect {
    Rect::new(x as f32, y as f32, right.abs_diff(x) as f32, bottom.abs_diff(y) as f32)
}

struct Geometry {
    bounds: Rect,
    vertex_bounds: Rect,
    clip: Rect,
    head: u32,
    flags: u32,
}

fn shape_bounds(paint: Paint) -> (Rect, bool) {
    let shape = rect(paint.rect);
    let shadow_tail = matches!(paint.shape, Shape::Shadow { sigma, .. } if sigma > 0.0);
    let aa = paint.padding(0.5) != 0.0 && !shadow_tail;
    let mut bounds = if shadow_tail {
        // Match the reference's floor/ceil envelope around the truncated Gaussian.
        let outer = grow(shape, paint.padding(1.0));
        Rect::new(outer.x.floor(), outer.y.floor(), outer.right().ceil() - outer.x.floor(), outer.bottom().ceil() - outer.y.floor())
    } else {
        grow(shape, paint.padding(0.5))
    };
    if let Shape::Image { bounds: image, .. } = paint.shape {
        bounds = bounds.intersect(&grow(rect(image), 0.5));
    }
    (bounds, aa)
}

fn geometry(paint: Paint, clips: &ClipStack, target: Rect) -> Geometry {
    let (bounds, aa) = shape_bounds(paint);
    let authored = rect(paint.clip);
    let mut head = paint.clip_head;
    let mut flags = 0;
    let mut clip = authored;
    if head != 0 {
        let safe = clips.safe_box(head, safe_box(authored, [0.0; 4]));
        if !safe.is_empty() && bounds.x > safe.x && bounds.y > safe.y && bounds.right() < safe.right() && bounds.bottom() < safe.bottom() {
            head = 0;
            clip = rect(NO_CLIP);
        } else {
            clip = grow(authored, 0.5);
        }
    } else if paint.clip != NO_CLIP && [authored.x, authored.y, authored.right(), authored.bottom()].iter().any(|x| x.fract() != 0.0) {
        flags = FRACTIONAL_CLIP;
    }
    let envelope = if flags == FRACTIONAL_CLIP { grow(clip, 0.5) } else { clip };
    let vertex_bounds = if authored.is_empty() || (matches!(paint.shape, Shape::Image { .. }) && rect(paint.rect).is_empty()) {
        Rect::default()
    } else {
        raster_pixels(bounds, aa).intersect(&target)
    };
    let bounds = vertex_bounds.intersect(&raster_pixels(envelope, flags == FRACTIONAL_CLIP));
    Geometry { bounds, vertex_bounds, clip, head, flags }
}

#[derive(Clone, Copy)]
struct Entry {
    key: DrawKey,
    draw_index: usize,
    inst: DrawInst,
    mesh: bool,
}

struct BoundPaint {
    paint: Paint,
    draw: Draw,
}

enum SegmentInput {
    Original { paint: usize, batch: usize },
    Bound(usize),
}

#[derive(Clone, Copy)]
struct SegmentDraws<'a> {
    pass: &'a Pass,
    inputs: &'a [SegmentInput],
    bindings: &'a [BoundPaint],
}

impl<'a> SegmentDraws<'a> {
    fn get(self, index: usize) -> (&'a Paint, &'a Draw) {
        match self.inputs[index] {
            SegmentInput::Original { paint, batch } => (&self.pass.paints[paint], &self.pass.batches[batch].draw),
            SegmentInput::Bound(index) => (&self.bindings[index].paint, &self.bindings[index].draw),
        }
    }

    fn iter(self) -> impl Iterator<Item = (&'a Paint, &'a Draw)> {
        (0..self.inputs.len()).map(move |index| self.get(index))
    }
}

struct BatchOutput<'a> {
    draws: SegmentDraws<'a>,
    instances: &'a mut Instances,
    batches: &'a mut Vec<PlannedBatch>,
    spare_batches: &'a mut Vec<PlannedBatch>,
    start: usize,
    textures: Option<&'a TextureIndices>,
}

impl<'a> BatchOutput<'a> {
    fn new(
        draws: SegmentDraws<'a>,
        instances: &'a mut Instances,
        batches: &'a mut Vec<PlannedBatch>,
        spare_batches: &'a mut Vec<PlannedBatch>,
        textures: Option<&'a TextureIndices>,
    ) -> Self {
        let start = batches.len();
        Self { draws, instances, batches, spare_batches, start, textures }
    }

    fn push(&mut self, entry: Entry) {
        let (_, draw) = self.draws.get(entry.draw_index);
        let state = draw_state(draw, self.textures);
        let texture_index = |array| self.textures.and_then(|textures| textures.get(array));
        let index = match *draw {
            Draw::Glyph(array) => {
                let Shape::Glyph(Some(mut glyph)) = self.draws.get(entry.draw_index).0.shape else { unreachable!("resolved glyph") };
                if *state != *draw {
                    glyph = glyph.with_texture_index(texture_index(array).expect("scheduled texture"));
                }
                self.instances.push_glyph(glyph, entry.inst)
            }
            _ => {
                if let Draw::Image(array) = *draw
                    && *state != *draw
                {
                    self.instances.images[entry.inst.payload as usize].set_texture_index(texture_index(array).expect("scheduled texture"));
                }
                self.instances.push_draw(entry.inst)
            }
        };
        if self.batches[self.start..].last().is_none_or(|last| last.draw != *state || last.mesh != entry.mesh) {
            let mut batch = self.spare_batches.pop().unwrap_or_else(|| PlannedBatch::new(Draw::Quad, 0));
            batch.reset(state.clone(), index);
            batch.mesh = entry.mesh;
            self.batches.push(batch);
        }
        let batch = self.batches.last_mut().expect("the batch is present");
        let header = entry.inst.flags >> SPATIAL_SHIFT;
        let spatial = self.instances.chunk_headers.get(header as usize).map_or(0, |header| header.spatial_slot);
        batch.extend(index, rect(entry.inst.bounds), spatial);
    }

    fn finish(self) -> Range<usize> {
        self.start..self.batches.len()
    }
}

pub fn fallback_draw(paint: Paint, target: Rect, depth: f32, clips: &ClipStack, instances: &mut Instances) -> u32 {
    let Geometry { vertex_bounds, clip, head, flags, .. } = geometry(paint, clips, target);
    let payload = instances.push_paint(paint, head);
    instances.push_draw(DrawInst { bounds: xywh(vertex_bounds), clip: xywh(clip), core: [0.0; 4], depth, payload, clip_head: head, flags })
}

#[derive(Default)]
struct ChunkRun {
    key: Option<(Option<ChunkId>, u32, u32)>,
    index: u32,
    base: usize,
}

impl ChunkRun {
    fn header(&mut self, paint: Paint, index: usize, ancestor: u32, rank_count: u32, instances: &mut Instances) -> u32 {
        let key = (paint.chunk, paint.spatial, ancestor);
        if self.key != Some(key) {
            self.key = Some(key);
            self.base = index;
            self.index = instances.push_chunk(ChunkHeader {
                rank_base: index as u32,
                spatial_slot: paint.spatial,
                ancestor_clip: ancestor,
                flags: rank_count,
                clip_rect: NO_CLIP,
            });
        }
        self.index
    }
}

#[cfg(test)]
mod tests;
