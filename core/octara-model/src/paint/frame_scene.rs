use super::{ChunkId, ChunkRef, GlyphRun, Item, PaintChunk, Part, PathPaint, PrimitiveBuckets, Quad, ScrollPlacements, SpatialId};
use crate::geometry::{Rect, Size, Vec2};
use crate::identity::NodeId;
use crate::motion::TextRevealSample;
use crate::theme::Color;
use std::borrow::Cow;
use std::slice;
use std::sync::{Arc, LazyLock};

/// An item borrowed from a frame scene, with its drawing's placement in the window.
#[derive(Clone, Copy, Debug)]
pub struct PlacedItem<'a> {
    pub item: &'a Item,
    pub offset: Vec2,
    pub fade: f32,
    pub spatial_id: SpatialId,
    /// The retained operations that contain the item.
    pub chunk: Option<&'a PaintChunk>,
    pub reveal: Option<TextRevealSample>,
    /// The content-space translation to the window, including ancestor scrollports.
    pub spatial_offset: Vec2,
    /// The spatial translation in device pixels, rounded before converting back to logical pixels.
    pub spatial_offset_px: Vec2,
    /// The offset relative to this item's spatial translation.
    pub local_offset: Vec2,
    viewport: Rect,
}

impl<'a> PlacedItem<'a> {
    /// Gets the item in window coordinates, borrowing it when no offset or fade is needed.
    pub fn resolve(self) -> Cow<'a, Item> {
        self.resolve_in(self.viewport)
    }

    /// Resolves a one-axis clip against a projected layer's source plane.
    pub fn resolve_in(self, viewport: Rect) -> Cow<'a, Item> {
        if let Item::PushAxisClip { source, rect, horizontal } = *self.item {
            let plane = Self { viewport, ..self };
            return Cow::Owned(Item::PushClip { source, rect: plane.axis_clip(rect, horizontal), radius: [0.0; 4] });
        }
        if let Item::Glyphs(run) = self.item
            && let Some(reveal) = self.reveal
            && run.glyphs.iter().any(|glyph| reveal.opacity(glyph.source_end) < 1.0)
        {
            let mut resolved = run.clone();
            resolved.origin.x += self.offset.x;
            resolved.origin.y += self.offset.y;
            resolved.colors = Some(
                run.placed_colored_at(Vec2::default(), self.fade).map(|(glyph, color)| reveal.color(glyph.source_end, color)).collect(),
            );
            return Cow::Owned(Item::Glyphs(resolved));
        }
        if self.offset != Vec2::default() || self.fade < 1.0 {
            Cow::Owned(self.item.placed(self.offset, self.fade))
        } else {
            Cow::Borrowed(self.item)
        }
    }

    fn axis_clip(self, rect: Rect, horizontal: bool) -> Rect {
        if horizontal {
            Rect::new(rect.x + self.offset.x, self.viewport.y, rect.w, self.viewport.h)
        } else {
            Rect::new(self.viewport.x, rect.y + self.offset.y, self.viewport.w, rect.h)
        }
    }
}

/// A positioned primitive run or an ordered control operation.
pub enum PlacedDrawing<'a> {
    Primitives(PlacedPrimitives<'a>),
    Control(PlacedItem<'a>),
}

/// Placement shared by every item in one bucketed drawing.
#[derive(Clone, Copy)]
pub struct PlacedPrimitives<'a> {
    pub buckets: &'a PrimitiveBuckets,
    placement: PlacedItem<'a>,
    part: &'a Part,
    following: usize,
}

impl<'a> PlacedPrimitives<'a> {
    /// Identifies the immutable Part containing this drawing within its chunk.
    pub fn part_address(&self) -> usize {
        std::ptr::from_ref(self.part).addr()
    }

    /// Whether this drawing immediately follows the previous drawing in the same span.
    pub fn follows(&self, previous: Self) -> bool {
        previous.following > 0
            && previous.following - 1 == self.following
            && previous.part_address() + size_of::<Part>() == self.part_address()
    }

    pub fn first(&self) -> PlacedItem<'a> {
        self.placement
    }

    pub fn item(&self, item: &'a Item) -> PlacedItem<'a> {
        PlacedItem { item, ..self.placement }
    }
}

/// A frame manifest of shared chunks and sampled spatial placements.
#[derive(Clone, Debug)]
pub struct FrameScene {
    pub size: Size,
    pub background: Color,
    pub chunks: Arc<[ChunkRef]>,
    pub scrolls: ScrollPlacements,
    /// Sampled text reveal controls, sorted by source node.
    pub reveals: Arc<[(NodeId, TextRevealSample)]>,
    /// Direct change information for the compiler publication that produced this sample.
    pub changes: Option<Arc<FrameChanges>>,
}

impl PartialEq for FrameScene {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size
            && self.background == other.background
            && self.chunks == other.chunks
            && self.scrolls == other.scrolls
            && self.reveals == other.reveals
    }
}

/// Sparse upstream invalidations. Sampling can also change placement, effects, and visibility.
#[derive(Debug)]
pub struct FrameChanges {
    pub revision: u64,
    pub previous_revision: Option<u64>,
    /// Retained chunk identities added, removed, or updated since the preceding publication.
    pub dirty_chunks: Arc<[ChunkId]>,
    /// Known logical window coverage of changed chunks. The renderer accounts for sampled motion
    /// and any coverage that depends on the render target.
    pub damage: Arc<[Rect]>,
}

#[derive(Clone)]
struct PlacementGroup<'a> {
    parts: slice::Iter<'a, Part>,
    scroll_offset: Vec2,
    extra_offset: Vec2,
    spatial_id: SpatialId,
    scrolls: &'a ScrollPlacements,
    chunk: Option<&'a PaintChunk>,
}

impl<'a> PlacementGroup<'a> {
    fn child(&self, parts: &'a [Part]) -> Self {
        Self { parts: parts.iter(), ..self.clone() }
    }

    fn spatial_offsets(&self, scale: Option<f32>) -> (Vec2, Vec2) {
        let offset = add(self.scroll_offset, self.extra_offset);
        if let Some(scale) = scale {
            let y = (self.scroll_offset.y * scale).round();
            (Vec2::new(offset.x, y / scale + self.extra_offset.y), Vec2::new(offset.x * scale, y + self.extra_offset.y * scale))
        } else {
            (offset, offset)
        }
    }
}

fn push_chunk<'a>(
    groups: &mut smallvec::SmallVec<[PlacementGroup<'a>; 24]>,
    parent: &PlacementGroup<'a>,
    reference: &'a ChunkRef,
    scale: Option<f32>,
    clip: Option<Rect>,
) {
    let scrolls = reference.placements.as_ref().unwrap_or(parent.scrolls);
    let placement = reference.tracking.and_then(|source| scrolls.get(source));
    let content = PlacementGroup {
        parts: reference.chunk.parts.iter(),
        scroll_offset: placement.map_or(parent.scroll_offset, |p| add(parent.scroll_offset, p.offset)),
        extra_offset: add(parent.extra_offset, reference.offset),
        spatial_id: if reference.spatial_id == SpatialId::Inherited { parent.spatial_id } else { reference.spatial_id },
        scrolls,
        chunk: Some(&reference.chunk),
    };
    if let (Some(origin), Some(source), Some(placement)) = (reference.scrollbar_origin, reference.tracking, placement) {
        for (index, bar) in placement.scrollbars.iter().enumerate().rev() {
            if let Some(bar) = bar {
                groups.push(PlacementGroup {
                    parts: bar.parts.iter(),
                    spatial_id: ScrollPlacements::scrollbar_spatial_id(source, index),
                    extra_offset: add(parent.extra_offset, add(origin, bar.offset)),
                    chunk: None,
                    ..parent.clone()
                });
            }
        }
    }
    if let Some(clip) = clip
        && let Some(bounds) = reference.bounds
        && translated(bounds, content.spatial_offsets(scale).0).intersect(&clip).is_empty()
    {
        return;
    }
    groups.push(content);
}

fn add(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x + b.x, a.y + b.y)
}

fn translated(rect: Rect, offset: Vec2) -> Rect {
    Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
}

impl FrameScene {
    /// Creates a manifest from an ordered sequence of drawing operations.
    pub fn new(size: Size, background: Color, parts: Vec<Part>) -> Self {
        let chunks = if parts.is_empty() { Arc::from([]) } else { Arc::from([ChunkRef::new(parts.into())]) };
        Self::from_chunks(size, background, chunks, ScrollPlacements::default())
    }

    pub fn from_chunks(size: Size, background: Color, chunks: Arc<[ChunkRef]>, scrolls: ScrollPlacements) -> Self {
        static EMPTY_REVEALS: LazyLock<Arc<[(NodeId, TextRevealSample)]>> = LazyLock::new(|| Arc::from([]));
        Self { size, background, chunks, scrolls, reveals: EMPTY_REVEALS.clone(), changes: None }
    }

    pub fn with_reveals(mut self, mut reveals: Vec<(NodeId, TextRevealSample)>) -> Self {
        reveals.sort_unstable_by_key(|&(node, _)| node);
        self.reveals = reveals.into();
        self
    }

    pub fn reveals(&self) -> &[(NodeId, TextRevealSample)] {
        &self.reveals
    }

    pub fn reveal(&self, node: NodeId) -> Option<TextRevealSample> {
        let index = self.reveals.binary_search_by_key(&node, |&(node, _)| node).ok()?;
        Some(self.reveals[index].1)
    }

    /// The raw drawing steps in order, descending through shared chunks and groups.
    pub fn parts(&self) -> impl Iterator<Item = &Part> {
        let mut chunks = self.chunks.iter();
        let mut remaining = smallvec::SmallVec::<[_; 8]>::new();
        std::iter::from_fn(move || {
            loop {
                if remaining.is_empty() {
                    remaining.push(chunks.next()?.chunk.parts.iter());
                }
                match remaining.last_mut()?.next() {
                    Some(Part::Group(parts) | Part::CulledGroup { parts, .. }) => remaining.push(parts.iter()),
                    Some(Part::Chunk(chunk)) => remaining.push(chunk.chunk.parts.iter()),
                    Some(part) => return Some(part),
                    None => {
                        remaining.pop();
                    }
                }
            }
        })
    }

    /// Iterates visible shared items in drawing order with their window placement.
    pub fn placed_items(&self) -> impl Iterator<Item = PlacedItem<'_>> {
        self.walk_items(None, true, Vec2::default())
    }

    /// Positions the drawings for a device scale, aligning cumulative vertical scroll to pixels.
    pub fn placed_items_at(&self, scale: f32) -> impl Iterator<Item = PlacedItem<'_>> {
        self.walk_items(Some(scale), true, Vec2::default())
    }

    /// Streams the full retained structure, including spans outside the viewport.
    pub fn placed_items_unculled_at(&self, scale: f32) -> impl Iterator<Item = PlacedItem<'_>> {
        self.walk_items(Some(scale), false, Vec2::default())
    }

    /// Includes chunk coverage just outside the current clip for retained scrolling.
    pub fn placed_items_with_margin_at(&self, scale: f32, margin: Vec2) -> impl Iterator<Item = PlacedItem<'_>> {
        self.walk_items(Some(scale), true, margin)
    }

    /// Traverses positioned primitive runs without decoding the original item enum.
    pub fn placed_drawings_at(&self, scale: f32, margin: Vec2) -> impl Iterator<Item = PlacedDrawing<'_>> {
        self.walk(Some(scale), true, margin)
    }

    fn walk_items(&self, scale: Option<f32>, cull: bool, margin: Vec2) -> impl Iterator<Item = PlacedItem<'_>> {
        self.walk(scale, cull, margin).flat_map(move |drawing| {
            let (items, placement) = match drawing {
                PlacedDrawing::Primitives(drawing) => (drawing.buckets.items(), drawing.placement),
                PlacedDrawing::Control(placed) => (slice::from_ref(placed.item), placed),
            };
            items.iter().map(move |item| {
                let reveal = match item {
                    Item::Glyphs(run) => self.reveal(run.source),
                    _ => None,
                };
                PlacedItem { item, reveal, ..placement }
            })
        })
    }

    fn walk<'a>(&'a self, scale: Option<f32>, cull: bool, margin: Vec2) -> impl Iterator<Item = PlacedDrawing<'a>> {
        let viewport = Rect::new(0.0, 0.0, self.size.width, self.size.height);
        let cull_window = move |rect: Rect| {
            if rect.is_empty() {
                rect
            } else {
                Rect::new(rect.x - margin.x, rect.y - margin.y, rect.w + margin.x * 2.0, rect.h + margin.y * 2.0)
            }
        };
        let root = PlacementGroup {
            parts: [].iter(),
            scroll_offset: Vec2::default(),
            extra_offset: Vec2::default(),
            spatial_id: SpatialId::Inherited,
            scrolls: &self.scrolls,
            chunk: None,
        };
        let mut roots = self.chunks.iter();
        let mut groups = smallvec::SmallVec::<[_; 24]>::new();
        let mut clips = smallvec::SmallVec::<[Rect; 8]>::new();
        let mut layers = smallvec::SmallVec::<[bool; 8]>::new();
        let mut transforms = 0;
        std::iter::from_fn(move || {
            loop {
                if groups.is_empty() {
                    let chunk = roots.next()?;
                    push_chunk(
                        &mut groups,
                        &root,
                        chunk,
                        scale,
                        (cull && transforms == 0).then(|| cull_window(clips.last().copied().unwrap_or(viewport))),
                    );
                    continue;
                }
                let group = groups.last_mut()?;
                let Some(part) = group.parts.next() else {
                    groups.pop();
                    continue;
                };
                let (spatial, spatial_px) = group.spatial_offsets(scale);
                let place = |item: &'a Item, local: Vec2, fade| PlacedItem {
                    item,
                    offset: add(local, spatial),
                    fade,
                    spatial_id: group.spatial_id,
                    chunk: group.chunk,
                    reveal: None,
                    spatial_offset: spatial,
                    spatial_offset_px: spatial_px,
                    local_offset: local,
                    viewport,
                };
                match part {
                    Part::Group(parts) => {
                        let child = group.child(parts);
                        groups.push(child);
                    }
                    Part::CulledGroup { bounds, parts } => {
                        let clip = clips.last().copied().unwrap_or(viewport);
                        // Coverage in a transform layer is in the source plane.
                        if !cull || transforms != 0 || !translated(*bounds, spatial).intersect(&cull_window(clip)).is_empty() {
                            let child = group.child(parts);
                            groups.push(child);
                        }
                    }
                    Part::Chunk(chunk) => {
                        let parent = group.clone();
                        let clip = (cull && transforms == 0).then(|| cull_window(clips.last().copied().unwrap_or(viewport)));
                        push_chunk(&mut groups, &parent, chunk, scale, clip);
                    }
                    Part::Primitives { offset, fade, buckets } => {
                        return Some(PlacedDrawing::Primitives(PlacedPrimitives {
                            buckets,
                            placement: place(&buckets.items()[0], *offset, *fade),
                            part,
                            following: group.parts.len(),
                        }));
                    }
                    Part::Control { offset, fade, control } => {
                        let item = control.item();
                        let placed = place(item, *offset, *fade);
                        if cull {
                            let clip = clips.last().copied().unwrap_or(viewport);
                            match *item {
                                Item::PushClip { rect, .. } => clips.push(clip.intersect(&translated(rect, placed.offset))),
                                Item::PushAxisClip { rect, horizontal, .. } => {
                                    clips.push(clip.intersect(&placed.axis_clip(rect, horizontal)));
                                }
                                Item::PopClip => {
                                    clips.pop();
                                }
                                Item::PushLayer { .. } | Item::PushTransition(_) => layers.push(false),
                                Item::PushTransform { .. } => {
                                    layers.push(true);
                                    transforms += 1;
                                }
                                Item::PopLayer if layers.pop() == Some(true) => transforms -= 1,
                                _ => {}
                            }
                        }
                        return Some(PlacedDrawing::Control(placed));
                    }
                }
            }
        })
    }

    /// Clones every item in drawing order, in window coordinates. Use [`Self::placed_items`]
    /// to stream the shared items with their placement.
    pub fn items(&self) -> Vec<Item> {
        self.placed_items().map(|placed| placed.resolve().into_owned()).collect()
    }

    /// Calls `f` with every item in drawing order, in window coordinates.
    pub fn each_item(&self, mut f: impl FnMut(Item)) {
        for placed in self.placed_items() {
            f(placed.resolve().into_owned());
        }
    }
    pub fn quads(&self) -> impl Iterator<Item = Quad> {
        self.items().into_iter().filter_map(|i| if let Item::Quad(q) = i { Some(q) } else { None })
    }
    pub fn paths(&self) -> impl Iterator<Item = PathPaint> {
        self.items().into_iter().filter_map(|i| if let Item::Path(p) = i { Some(p) } else { None })
    }
    pub fn glyph_runs(&self) -> impl Iterator<Item = GlyphRun> {
        self.items().into_iter().filter_map(|i| if let Item::Glyphs(g) = i { Some(g) } else { None })
    }
}
