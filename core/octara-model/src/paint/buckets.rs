//! Homogeneous payload columns indexed by painter-order runs.

use super::{GlyphRun, ImagePaint, Item, Part, PathPaint, Quad, Shadow, SnapshotPool};
use crate::geometry::Vec2;
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

/// Retained primitive data for a drawing with no intervening controls.
#[derive(Clone, Debug, PartialEq)]
pub struct PrimitiveBuckets {
    contents: Contents,
}

#[derive(Clone, Debug, PartialEq)]
enum Contents {
    Inline(Item),
    Columns(Arc<Columns>),
}

#[derive(Debug)]
struct Columns {
    items: Arc<[Item]>,
    span: Range<usize>,
    runs: Arc<[Run]>,
    quad: Option<Arc<[Quad]>>,
    glyph: Option<Arc<[GlyphRun]>>,
    image: Option<Arc<[ImagePaint]>>,
    shadow: Option<Arc<[Shadow]>>,
    path: Option<Arc<[PathPaint]>>,
}

impl PartialEq for Columns {
    fn eq(&self, other: &Self) -> bool {
        self.items[self.span.clone()] == other.items[other.span.clone()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Quad,
    Glyph,
    Image,
    Shadow,
    Path,
}

#[derive(Clone, Debug, PartialEq)]
struct Run {
    kind: Kind,
    start: usize,
    len: usize,
}

impl Run {
    fn range(&self) -> Range<usize> {
        self.start..self.start + self.len
    }
}

/// One contiguous painter-order run. The planner dispatches once per run.
pub enum PrimitiveRun<'a> {
    Quads(&'a [Quad]),
    Glyphs(&'a [GlyphRun]),
    Images(&'a [ImagePaint]),
    Shadows(&'a [Shadow]),
    Paths(&'a [PathPaint]),
}

impl PrimitiveBuckets {
    pub(super) fn is_primitive(item: &Item) -> bool {
        matches!(item, Item::Quad(_) | Item::Glyphs(_) | Item::Image(_) | Item::Shadow(_) | Item::Path(_))
    }

    pub(super) fn inline(item: Item) -> Self {
        Self { contents: Contents::Inline(item) }
    }

    /// Accesses authored values in painter order for CPU replay and stable source identity.
    pub fn items(&self) -> &[Item] {
        match &self.contents {
            Contents::Inline(item) => std::slice::from_ref(item),
            Contents::Columns(cols) => &cols.items[cols.span.clone()],
        }
    }

    pub fn has_glyphs(&self) -> bool {
        match &self.contents {
            Contents::Inline(item) => matches!(item, Item::Glyphs(_)),
            Contents::Columns(cols) => cols.glyph.is_some(),
        }
    }

    pub fn has_paths(&self) -> bool {
        match &self.contents {
            Contents::Inline(item) => matches!(item, Item::Path(_)),
            Contents::Columns(cols) => cols.path.is_some(),
        }
    }

    /// Iterates typed slices with the corresponding original span for stable cache keys.
    pub fn runs(&self) -> impl Iterator<Item = (&[Item], PrimitiveRun<'_>)> {
        let (inline, columns) = match &self.contents {
            Contents::Inline(item) => {
                let run = match item {
                    Item::Quad(value) => PrimitiveRun::Quads(std::slice::from_ref(value)),
                    Item::Glyphs(value) => PrimitiveRun::Glyphs(std::slice::from_ref(value)),
                    Item::Image(value) => PrimitiveRun::Images(std::slice::from_ref(value)),
                    Item::Shadow(value) => PrimitiveRun::Shadows(std::slice::from_ref(value)),
                    Item::Path(value) => PrimitiveRun::Paths(std::slice::from_ref(value)),
                    _ => unreachable!("primitive bucket contains a control operation"),
                };
                (Some((std::slice::from_ref(item), run)), None)
            }
            Contents::Columns(cols) => (None, Some(cols)),
        };
        inline.into_iter().chain(columns.into_iter().flat_map(|cols| {
            let mut offset = cols.span.start;
            cols.runs.iter().map(move |run| {
                let original = &cols.items[offset..offset + run.len];
                offset += run.len;
                let range = run.range();
                let payload = match run.kind {
                    Kind::Quad => PrimitiveRun::Quads(&cols.quad.as_deref().expect("populated primitive column")[range]),
                    Kind::Glyph => PrimitiveRun::Glyphs(&cols.glyph.as_deref().expect("populated primitive column")[range]),
                    Kind::Image => PrimitiveRun::Images(&cols.image.as_deref().expect("populated primitive column")[range]),
                    Kind::Shadow => PrimitiveRun::Shadows(&cols.shadow.as_deref().expect("populated primitive column")[range]),
                    Kind::Path => PrimitiveRun::Paths(&cols.path.as_deref().expect("populated primitive column")[range]),
                };
                (original, payload)
            })
        }))
    }
}

/// Recycled backing storage for dirty paint chunks.
#[doc(hidden)]
#[derive(Default)]
pub struct PrimitiveBucketPool {
    batches: SnapshotPool<Columns>,
    runs: SnapshotPool<[Run]>,
    quad: SnapshotPool<[Quad]>,
    quad_scratch: Vec<Quad>,
    glyph: SnapshotPool<[GlyphRun]>,
    glyph_scratch: Vec<GlyphRun>,
    image: SnapshotPool<[ImagePaint]>,
    image_scratch: Vec<ImagePaint>,
    shadow: SnapshotPool<[Shadow]>,
    shadow_scratch: Vec<Shadow>,
    path: SnapshotPool<[PathPaint]>,
    path_scratch: Vec<PathPaint>,
    order: Vec<Run>,
}

impl PrimitiveBucketPool {
    pub fn drawing(&mut self, items: Arc<[Item]>, offset: Vec2, fade: f32, groups: &mut SnapshotPool<[Part]>) -> Part {
        if items.len() == 1 {
            return Part::placed_item(items[0].clone(), offset, fade);
        }
        if !items.is_empty() && items.iter().all(PrimitiveBuckets::is_primitive) {
            return Part::Primitives { offset, fade, buckets: self.build(&items, 0..items.len()) };
        }
        let mut parts = SmallVec::<[Part; 4]>::new();
        let mut start = 0;
        for (end, control) in items.iter().enumerate().filter(|(_, item)| !PrimitiveBuckets::is_primitive(item)) {
            if start < end {
                parts.push(Part::Primitives { offset, fade, buckets: self.build(&items, start..end) });
            }
            parts.push(Part::placed_item(control.clone(), offset, fade));
            start = end + 1;
        }
        if start < items.len() {
            parts.push(Part::Primitives { offset, fade, buckets: self.build(&items, start..items.len()) });
        }
        Part::Group(groups.store_slice(parts.into_iter()))
    }

    fn build(&mut self, items: &Arc<[Item]>, span: Range<usize>) -> PrimitiveBuckets {
        if span.len() == 1 {
            return PrimitiveBuckets::inline(items[span.start].clone());
        }
        self.order.clear();
        self.quad_scratch.clear();
        self.glyph_scratch.clear();
        self.image_scratch.clear();
        self.shadow_scratch.clear();
        self.path_scratch.clear();
        for item in &items[span.clone()] {
            let (kind, count) = match item {
                Item::Quad(value) => (Kind::Quad, push(&mut self.quad_scratch, *value)),
                Item::Glyphs(value) => (Kind::Glyph, push(&mut self.glyph_scratch, value.clone())),
                Item::Image(value) => (Kind::Image, push(&mut self.image_scratch, value.clone())),
                Item::Shadow(value) => (Kind::Shadow, push(&mut self.shadow_scratch, *value)),
                Item::Path(value) => (Kind::Path, push(&mut self.path_scratch, value.clone())),
                _ => unreachable!("primitive bucket contains a control operation"),
            };
            if let Some(run) = self.order.last_mut().filter(|run| run.kind == kind) {
                run.len += 1;
            } else {
                self.order.push(Run { kind, start: count, len: 1 });
            }
        }
        let columns = self.batches.store(Columns {
            items: items.clone(),
            span,
            runs: self.runs.store_slice(self.order.drain(..)),
            quad: column(&mut self.quad, &mut self.quad_scratch),
            glyph: column(&mut self.glyph, &mut self.glyph_scratch),
            image: column(&mut self.image, &mut self.image_scratch),
            shadow: column(&mut self.shadow, &mut self.shadow_scratch),
            path: column(&mut self.path, &mut self.path_scratch),
        });
        PrimitiveBuckets { contents: Contents::Columns(columns) }
    }
}

fn push<T>(column: &mut Vec<T>, value: T) -> usize {
    let index = column.len();
    column.push(value);
    index
}

fn column<T>(pool: &mut SnapshotPool<[T]>, values: &mut Vec<T>) -> Option<Arc<[T]>> {
    (!values.is_empty()).then(|| pool.store_slice(values.drain(..)))
}
