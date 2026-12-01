//! Identifies stable geometry and computes the scroll and motion offsets for each submission.

use octara_kernel::BitTree64;
use octara_model::geometry::{Size, Vec2};
use octara_model::identity::{EntityMap, NodeId};
use octara_model::motion::{RevealCurve, TextRevealSample};
use octara_model::paint::{ChunkRef, FrameScene, Item, Part, PlacedItem, ScrollPlacements, SpatialId, SpatialPart};
use octara_model::style::Mat4;
use octara_model::theme::Color;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

/// One cache-line-aligned control record consumed by the compositor shaders.
#[repr(C, align(128))]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CompositorSlot {
    pub transform: [[f32; 4]; 4],
    pub clip_rect: [f32; 4],
    pub color_mul: [f32; 4],
    pub reveal_tint: [f32; 4],
    pub clip_radius: f32,
    pub reveal_byte_limit: u32,
    pub flags: u32,
    pub layer_tex_idx: u32,
}

const _: () = assert!(size_of::<CompositorSlot>() == 128 && align_of::<CompositorSlot>() == 128);

impl CompositorSlot {
    pub const IDENTITY: Self = Self {
        transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        clip_rect: [-1.0e6, -1.0e6, 2.0e6, 2.0e6],
        color_mul: [1.0; 4],
        reveal_tint: [0.0; 4],
        clip_radius: 0.0,
        reveal_byte_limit: 0,
        flags: 0,
        layer_tex_idx: 0,
    };

    fn translated(x: f32, y: f32) -> Self {
        let mut slot = Self::IDENTITY;
        slot.transform[3][0] = x;
        slot.transform[3][1] = y;
        slot
    }

    pub fn translation(&self) -> Vec2 {
        Vec2::new(self.transform[3][0], self.transform[3][1])
    }

    fn reveal(sample: TextRevealSample) -> Self {
        let (reveal_flags, frontier, trail, alpha) = match sample.curve {
            RevealCurve::Cutoff => (0, 0.0, 0.0, 1.0),
            RevealCurve::Fade(alpha) => (1, 0.0, 0.0, alpha),
            RevealCurve::Gradient { frontier, trail } => (2, frontier, trail, 1.0),
        };
        Self {
            clip_rect: [frontier, trail, (sample.opaque_through & 0xffff) as f32, (sample.opaque_through >> 16) as f32],
            clip_radius: alpha,
            reveal_byte_limit: sample.byte_limit,
            reveal_tint: sample.tint.map_or([0.0; 4], |tint| tint.components),
            flags: reveal_flags | (u32::from(sample.tint.is_some()) << 2),
            ..Self::IDENTITY
        }
    }

    pub fn projection(transform: Mat4, clip_rect: [f32; 4]) -> Self {
        Self { transform, clip_rect, ..Self::IDENTITY }
    }
}

/// A changed control record in an otherwise retained instance buffer.
pub struct CompositorWrite {
    pub row: usize,
    pub slot: CompositorSlot,
}

/// Dense compositor control records shared by translations and layer projections.
#[derive(Default)]
pub struct CompositorTable {
    retained: Option<RetainedTranslations>,
    slots: Vec<CompositorSlot>,
    reveals: Vec<(NodeId, u32)>,
}

struct RetainedTranslations {
    geometry: Arc<[ChunkRef]>,
    scrolls: ScrollPlacements,
    size: Size,
    background: Color,
    scale: f32,
    translations: Vec<Translation>,
    translation_rows: usize,
    rows_by_space: SpatialRows,
    aliases: Vec<(usize, usize)>,
    has_bounds: bool,
    coverage: Option<Coverage>,
    offsets: Vec<CompositorSlot>,
    cumulative: Vec<(Vec2, Vec2)>,
}

struct Translation {
    tracking: Option<NodeId>,
    frozen: Option<ScrollPlacements>,
    offset: Vec2,
    parent: usize,
    row: usize,
    scrollbars: Option<Scrollbars>,
    needs_integer_offset: bool,
}

struct Scrollbars {
    origin: Vec2,
    parts: [Option<Arc<[Part]>>; 2],
}

#[derive(Clone, Copy, Default)]
struct Context<'a> {
    id: SpatialId,
    translation: usize,
    frozen: Option<&'a ScrollPlacements>,
}

const SPATIAL_PARTS: usize = SpatialPart::VirtualSlot as usize + 1;

#[derive(Clone, Copy, Default)]
struct RowEnds {
    first: Option<NonZeroU32>,
    last: Option<NonZeroU32>,
}

type RowLinks = [RowEnds; SPATIAL_PARTS];

#[derive(Default)]
struct SpatialRows {
    entities: EntityMap<RowLinks>,
    synthetic: RowLinks,
    window: RowEnds,
    runs: BTreeMap<u32, RowEnds>,
    rows: Vec<(SpatialId, Option<NonZeroU32>)>,
}

impl SpatialRows {
    fn insert(&mut self, id: SpatialId) {
        let ends = match id {
            SpatialId::Inherited => &mut self.window,
            SpatialId::Run(run) => self.runs.entry(run).or_default(),
            SpatialId::Entity(node, part) if node.is_synthetic() => &mut self.synthetic[part as usize],
            SpatialId::Entity(node, part) => {
                // Frozen paint can share a manifest with a newer generation of this slot.
                // Keep every occurrence under the same dense slot, and compare its full key.
                let key = self.entities.get_at(node.index()).map_or(node, |(key, _)| key);
                &mut self.entities.entry(key).expect("live spatial entity").or_default()[part as usize]
            }
        };
        self.rows.push((id, None));
        let link = NonZeroU32::new(u32::try_from(self.rows.len()).expect("compositor row capacity"));
        if let Some(last) = ends.last {
            self.rows[(last.get() - 1) as usize].1 = link;
        } else {
            ends.first = link;
        }
        ends.last = link;
    }

    fn row(&self, offsets: &[CompositorSlot], id: SpatialId, position: Vec2) -> Option<usize> {
        let mut next = match id {
            SpatialId::Inherited => self.window.first,
            SpatialId::Run(run) => self.runs.get(&run)?.first,
            SpatialId::Entity(node, part) if node.is_synthetic() => self.synthetic[part as usize].first,
            SpatialId::Entity(node, part) => self.entities.get_at(node.index())?.1[part as usize].first,
        };
        while let Some(link) = next {
            let row = (link.get() - 1) as usize;
            let (key, following) = self.rows[row];
            if key == id && offsets[row].translation() == position {
                return Some(row);
            }
            next = following;
        }
        None
    }
}

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Coverage {
    items: Vec<VisibleItem>,
    entity_slots: BitTree64,
}

#[derive(Clone, Copy, PartialEq)]
struct VisibleItem {
    // The retained manifest and scrollbar slices keep this address live.
    item: usize,
    row: usize,
    local_offset: Vec2,
    fade: f32,
}

impl RetainedTranslations {
    fn row(&self, offsets: &[CompositorSlot], id: SpatialId, position: Vec2) -> Option<usize> {
        self.rows_by_space.row(offsets, id, position)
    }

    fn visible_item(&self, offsets: &[CompositorSlot], placed: PlacedItem<'_>) -> Option<VisibleItem> {
        Some(VisibleItem {
            item: std::ptr::from_ref(placed.item).addr(),
            row: self.row(offsets, placed.spatial_id, placed.spatial_offset_px)?,
            local_offset: placed.local_offset,
            fade: placed.fade,
        })
    }
}

impl CompositorTable {
    /// Whether the geometry can be kept when only sampled placements or reveals change.
    pub fn retains_placement(&self) -> bool {
        self.retained.is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.retained = None;
        self.slots.clear();
        self.reveals.clear();
    }

    /// Builds the identity and translation rows for a scene whose geometry supports translation.
    pub fn new(list: &FrameScene, scale: f32) -> Option<Self> {
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let mut ids = SmallVec::new();
        ids.push(SpatialId::Inherited);
        let mut translations = Vec::new();
        let mut has_bounds = false;
        let mut roots = list.chunks.iter();
        let mut groups = SmallVec::<[_; 24]>::new();
        loop {
            let Some((parts, context)) = groups.last_mut() else {
                let Some(chunk) = roots.next() else { break };
                has_bounds |= chunk.bounds.is_some();
                let context = add_chunk(&mut translations, &mut ids, Context::default(), chunk, &list.scrolls)?;
                groups.push((chunk.chunk.parts.iter(), context));
                continue;
            };
            let context = *context;
            match parts.next() {
                Some(Part::Chunk(chunk)) => {
                    has_bounds |= chunk.bounds.is_some();
                    let context = add_chunk(&mut translations, &mut ids, context, chunk, &list.scrolls)?;
                    groups.push((chunk.chunk.parts.iter(), context));
                }
                Some(Part::Group(parts)) => groups.push((parts.iter(), context)),
                Some(Part::CulledGroup { parts, .. }) => {
                    has_bounds = true;
                    groups.push((parts.iter(), context));
                }
                Some(Part::Primitives { buckets, .. }) if context.translation != 0 => {
                    translations[context.translation - 1].needs_integer_offset |= buckets.has_glyphs() || buckets.has_paths();
                }
                Some(Part::Primitives { .. } | Part::Control { .. }) => {}
                None => {
                    groups.pop();
                }
            }
        }
        if ids.len() == 1 && list.reveals().is_empty() {
            return None;
        }
        let mut offsets = Vec::with_capacity(ids.len());
        let mut cumulative = Vec::with_capacity(translations.len() + 1);
        spatial_offsets(&translations, scale, &list.scrolls, &mut offsets, &mut cumulative)?;
        let mut rows_by_space = SpatialRows::default();
        let mut aliases = Vec::new();
        for (row, id) in ids.into_iter().enumerate() {
            if let Some(first) = rows_by_space.row(&offsets, id, offsets[row].translation()) {
                aliases.push((first, row));
            }
            rows_by_space.insert(id);
        }
        let retained = RetainedTranslations {
            geometry: list.chunks.clone(),
            scrolls: list.scrolls.clone(),
            size: list.size,
            background: list.background,
            scale,
            translations,
            translation_rows: offsets.len(),
            rows_by_space,
            aliases,
            has_bounds,
            coverage: None,
            offsets: Vec::new(),
            cumulative,
        };
        let mut table = Self { retained: Some(retained), slots: offsets, reveals: Vec::new() };
        table.push_reveals(list.reveals());
        Some(table)
    }

    pub(crate) fn row(&self, id: SpatialId, position: Vec2) -> Option<u32> {
        u32::try_from(self.retained.as_ref()?.row(&self.slots, id, position)?).ok()
    }

    /// Records the operations included by the culled planner so an offset-only
    /// update can detect when the retained draw list needs to be rebuilt.
    pub(crate) fn begin_coverage(&mut self) {
        if let Some(retained) = &mut self.retained
            && retained.has_bounds
            && retained.translations.iter().any(|translation| translation.tracking.is_some() && translation.frozen.is_none())
        {
            retained.coverage = Some(Coverage::default());
        }
    }

    pub(crate) fn record_coverage(&mut self, placed: PlacedItem<'_>, row: u32) {
        if let Some(coverage) = self.retained.as_mut().and_then(|retained| retained.coverage.as_mut()) {
            if let SpatialId::Entity(node, _) = placed.spatial_id
                && !node.is_synthetic()
            {
                coverage.entity_slots.insert(node.index() as usize);
            }
            coverage.items.push(VisibleItem {
                item: std::ptr::from_ref(placed.item).addr(),
                row: row as usize,
                local_offset: placed.local_offset,
                fade: placed.fade,
            });
        }
    }

    pub(crate) fn push_reveals(&mut self, reveals: &[(NodeId, TextRevealSample)]) {
        for &(source, sample) in reveals {
            if self.slots.is_empty() {
                self.slots.push(CompositorSlot::IDENTITY);
            }
            self.reveals.push((source, self.slots.len() as u32));
            self.slots.push(CompositorSlot::reveal(sample));
        }
    }

    pub fn has_reveals(&self) -> bool {
        !self.reveals.is_empty()
    }

    pub(crate) fn reveal_row(&self, source: NodeId) -> u32 {
        self.reveals.binary_search_by_key(&source, |&(node, _)| node).map_or(0, |index| self.reveals[index].1)
    }

    pub(crate) fn push_opacity(&mut self, opacity: f32) -> u32 {
        if opacity == 1.0 {
            return 0;
        }
        if self.slots.is_empty() {
            self.slots.push(CompositorSlot::IDENTITY);
        }
        let row = self.slots.len() as u32;
        self.slots.push(CompositorSlot { color_mul: [1.0, 1.0, 1.0, opacity], ..CompositorSlot::IDENTITY });
        row
    }

    pub(crate) fn push_projection(&mut self, matrix: Mat4) -> usize {
        if self.slots.is_empty() {
            self.slots.push(CompositorSlot::IDENTITY);
        }
        let index = self.slots.len();
        self.slots.push(CompositorSlot { transform: matrix, ..CompositorSlot::IDENTITY });
        index
    }

    pub fn projection(&self, index: usize) -> &Mat4 {
        &self.slots[index].transform
    }

    /// Current control records. Slot zero is the identity.
    pub fn slots(&self) -> &[CompositorSlot] {
        if self.slots.is_empty() { &[CompositorSlot::IDENTITY] } else { &self.slots }
    }

    /// Advances a compatible scene and returns only the rows requiring upload.
    /// Returns `None` on geometry, coverage, or raster phase changes that require replanning.
    pub fn update(&mut self, list: &FrameScene, scale: f32) -> Option<Vec<CompositorWrite>> {
        let mut writes = Vec::new();
        self.update_into(list, scale, &mut writes)?;
        Some(writes)
    }

    /// Advances a compatible scene using the caller's reusable upload list.
    pub fn update_into(&mut self, list: &FrameScene, scale: f32, writes: &mut Vec<CompositorWrite>) -> Option<()> {
        writes.clear();
        let retained = self.retained.as_mut()?;
        if !Arc::ptr_eq(&list.chunks, &retained.geometry)
            || retained.size != list.size
            || retained.background != list.background
            || retained.scale != scale
        {
            return None;
        }
        let reveals = list.reveals();
        if reveals.len() != self.reveals.len() || !reveals.iter().zip(&self.reveals).all(|(new, old)| new.0 == old.0) {
            return None;
        }
        if !list.scrolls.same_snapshot(&retained.scrolls) {
            spatial_offsets(&retained.translations, retained.scale, &list.scrolls, &mut retained.offsets, &mut retained.cumulative)?;
            let offsets = &retained.offsets;
            debug_assert_eq!(offsets.len(), retained.translation_rows);
            // Occurrences with the same ID and starting offset share the first row in
            // the retained draws. Replan if they move independently.
            if retained.aliases.iter().any(|&(first, other)| offsets[first] != offsets[other]) {
                return None;
            }
            if let Some(coverage) = &retained.coverage {
                // Keep the existing overscan until a previously omitted item can reach the
                // viewport. Items leaving the margin do not invalidate a retained draw list.
                let pixel = scale.recip();
                let visible = list.placed_items_with_margin_at(scale, Vec2::new(pixel, pixel));
                let mut planned = coverage.items.iter();
                for placed in visible {
                    if let SpatialId::Entity(node, _) = placed.spatial_id
                        && !node.is_synthetic()
                        && !coverage.entity_slots.contains(node.index() as usize)
                    {
                        return None;
                    }
                    let item = retained.visible_item(offsets, placed)?;
                    if !planned.any(|candidate| *candidate == item) {
                        return None;
                    }
                }
            }
            for (row, (&slot, old)) in offsets.iter().zip(&mut self.slots).enumerate() {
                if slot != *old {
                    *old = slot;
                    writes.push(CompositorWrite { row, slot });
                }
            }
            retained.scrolls = list.scrolls.clone();
        }
        for ((_, sample), &(_, row)) in reveals.iter().zip(&self.reveals) {
            let slot = CompositorSlot::reveal(*sample);
            let row = row as usize;
            if self.slots[row] != slot {
                self.slots[row] = slot;
                writes.push(CompositorWrite { row, slot });
            }
        }
        Some(())
    }
}

fn add_chunk<'a>(
    translations: &mut Vec<Translation>,
    ids: &mut SmallVec<[SpatialId; 16]>,
    parent: Context<'a>,
    chunk: &'a ChunkRef,
    scrolls: &ScrollPlacements,
) -> Option<Context<'a>> {
    let frozen = chunk.placements.as_ref().or(parent.frozen);
    let id = if chunk.spatial_id == SpatialId::Inherited { parent.id } else { chunk.spatial_id };
    if chunk.tracking.is_none() && chunk.offset == Vec2::default() && id == parent.id {
        return Some(Context { frozen, ..parent });
    }
    let row = ids.len();
    ids.push(id);
    let scrollbars = if let (Some(origin), Some(source)) = (chunk.scrollbar_origin, chunk.tracking) {
        let mut parts = [None, None];
        if let Some(placement) = frozen.unwrap_or(scrolls).get(source) {
            for (index, bar) in placement.scrollbars.iter().enumerate() {
                let Some(bar) = bar else { continue };
                // Thumbs translate independently and may land on fractional pixels.
                if !matches!(&*bar.parts, [Part::Primitives { buckets, .. }] if matches!(buckets.items(), [Item::Quad(_)])) {
                    return None;
                }
                ids.push(ScrollPlacements::scrollbar_spatial_id(source, index));
                parts[index] = Some(bar.parts.clone());
            }
        }
        Some(Scrollbars { origin, parts })
    } else {
        None
    };
    translations.push(Translation {
        tracking: chunk.tracking,
        frozen: chunk.tracking.and(frozen).cloned(),
        offset: chunk.offset,
        parent: parent.translation,
        row,
        scrollbars,
        needs_integer_offset: false,
    });
    Some(Context { id, translation: translations.len(), frozen })
}

fn add(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x + b.x, a.y + b.y)
}

fn device_offset(scroll: Vec2, translation: Vec2, scale: f32, needs_integer: bool) -> Option<CompositorSlot> {
    let x = (scroll.x + translation.x) * scale;
    let y = (scroll.y * scale).round() + translation.y * scale;
    // Fractional translation can change the glyph raster phase and path coverage.
    if !x.is_finite() || !y.is_finite() || (needs_integer && (x.fract() != 0.0 || y.fract() != 0.0)) {
        return None;
    }
    Some(CompositorSlot::translated(x, y))
}

fn spatial_offsets(
    translations: &[Translation],
    scale: f32,
    scrolls: &ScrollPlacements,
    offsets: &mut Vec<CompositorSlot>,
    cumulative: &mut Vec<(Vec2, Vec2)>,
) -> Option<()> {
    offsets.clear();
    cumulative.clear();
    offsets.push(CompositorSlot::IDENTITY);
    cumulative.push((Vec2::default(), Vec2::default()));
    for step in translations {
        let placement = step.tracking.and_then(|source| step.frozen.as_ref().unwrap_or(scrolls).get(source));
        let (parent_scroll, parent_translation) = cumulative[step.parent];
        let scroll = placement.map_or(parent_scroll, |placement| add(parent_scroll, placement.offset));
        let translation = add(parent_translation, step.offset);
        cumulative.push((scroll, translation));
        debug_assert_eq!(step.row, offsets.len());
        offsets.push(device_offset(scroll, translation, scale, step.needs_integer_offset)?);
        let Some(bars) = &step.scrollbars else { continue };
        for (index, parts) in bars.parts.iter().enumerate() {
            let bar = placement.and_then(|placement| placement.scrollbars[index].as_ref());
            match (parts, bar) {
                (None, None) => {}
                (Some(parts), Some(bar)) if Arc::ptr_eq(parts, &bar.parts) => {
                    let translation = add(parent_translation, add(bars.origin, bar.offset));
                    offsets.push(device_offset(parent_scroll, translation, scale, false)?);
                }
                _ => return None,
            }
        }
    }
    Some(())
}
