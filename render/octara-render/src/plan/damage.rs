//! Damage from retained chunks and their sampled placements.

mod compare;
#[cfg(debug_assertions)]
mod inspection;
mod scene;

use compare::{RefreshedPaints, sampled_damage, scene_damage};

use super::batch::{clip_envelope, grow, rect};
use super::{FrameProfile, PassBounds, projective, union};
use crate::glyphs::{BITMAP_SCALE_LIMIT, GlyphCache};
use crate::{paths, shape::raster_offsets};
use octara_kernel::{ScanRect, Scanline};
use octara_model::backdrop::BackdropFilter;
use octara_model::custom::{BackdropEffect, CustomPass, CustomPassMode, ShaderMaterial};
use octara_model::geometry::{Point, Rect, Size, Vec2};
use octara_model::identity::{DirtyBitmap, NodeId};
use octara_model::motion::TextRevealSample;
use octara_model::paint::{
    ChunkId, ChunkRef, FontId, FrameChanges, FrameScene, Glyph, GlyphRun, Item, NineSlice, PathPaint, PlacedItem, Quad, Shadow,
};
use octara_model::style::Mat4;
use octara_model::theme::Color;
use rustc_hash::FxHashMap;
use std::any::Any;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

/// Work required to refresh a retained output before presenting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Raster {
    Full,
    Damage(DamageRegion),
    Reuse,
}

impl Raster {
    pub fn for_damage(damage: Option<DamageRegion>, extent: [u32; 2]) -> Self {
        match damage {
            Some(region) if region.rectangles().is_empty() => Self::Reuse,
            Some(region) if region.is_partial(extent) => Self::Damage(region),
            _ => Self::Full,
        }
    }

    pub fn area_ratio(&self, extent: [u32; 2]) -> f64 {
        match self {
            Self::Full => 1.0,
            Self::Damage(region) => region.area_ratio(extent),
            Self::Reuse => 0.0,
        }
    }

    /// Records the raster actually encoded, after validating the retained backing.
    pub fn profile(&self, profile: &mut FrameProfile, extent: [u32; 2]) {
        profile.partial_raster = *self != Self::Full;
        profile.damage_area_ratio = self.area_ratio(extent);
        #[cfg(debug_assertions)]
        {
            profile.inspection_damage = match self {
                Self::Damage(damage) => Some(damage.clone()),
                _ => None,
            };
        }
    }
}

/// The damaged pixel bounds clipped to the output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageRect(PassBounds);

impl DamageRect {
    pub fn from_rect(rect: Rect, extent: [u32; 2]) -> Self {
        Self(PassBounds::from_rect(rect.intersect(&Rect::new(0.0, 0.0, extent[0] as f32, extent[1] as f32))))
    }

    pub fn from_scan_rect(ScanRect { min, max }: ScanRect) -> Self {
        if min[0] >= max[0] || min[1] >= max[1] {
            return Self::default();
        }
        Self(PassBounds { origin: min, size: [max[0].abs_diff(min[0]), max[1].abs_diff(min[1])] })
    }

    pub fn scan_rect(self) -> ScanRect {
        let PassBounds { origin: [x, y], size: [w, h] } = self.0;
        ScanRect::new(x, y, (i64::from(x) + i64::from(w)) as i32, (i64::from(y) + i64::from(h)) as i32)
    }

    pub fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    fn pixels(self) -> u64 {
        u64::from(self.0.size[0]) * u64::from(self.0.size[1])
    }

    /// Pixel bounds as `[x, y, width, height]`.
    pub fn pixels_rect(self) -> [u32; 4] {
        let PassBounds { origin: [x, y], size: [w, h] } = self.0;
        [x as u32, y as u32, w, h]
    }

    pub fn rect(self) -> Rect {
        rect(self.0.rect())
    }
}

/// Disjoint damaged pixels in the retained output. Single-rectangle damage is inline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DamageRegion(DamageStrips);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum DamageStrips {
    #[default]
    Empty,
    Single(DamageRect),
    Pair([DamageRect; 2]),
    Multiple(Box<[DamageRect]>),
}

impl DamageRegion {
    pub fn from_rects(rectangles: impl IntoIterator<Item = Rect>, extent: [u32; 2]) -> Self {
        let mut previous = None;
        let mut rectangles = rectangles
            .into_iter()
            .map(|rect| DamageRect::from_rect(rect, extent))
            .filter(|&rect| !rect.is_empty() && previous.replace(rect) != Some(rect));
        let Some(first) = rectangles.next() else { return Self::default() };
        let Some(second) = rectangles.next() else { return Self(DamageStrips::Single(first)) };
        let third = rectangles.next();
        if third.is_none() {
            let [a, b] = [first.scan_rect(), second.scan_rect()];
            if a.contains(b) {
                return Self(DamageStrips::Single(first));
            }
            if b.contains(a) {
                return Self(DamageStrips::Single(second));
            }
            if a.intersection(b).is_empty() {
                let mut pair = [first, second];
                pair.sort_unstable_by_key(|rect| {
                    let [x, y, _, _] = rect.pixels_rect();
                    (y, x)
                });
                return Self(DamageStrips::Pair(pair));
            }
        }
        let input = [first, second].into_iter().chain(third).chain(rectangles).map(DamageRect::scan_rect).collect::<Vec<_>>();
        let mut strips = Vec::new();
        Scanline::default().union(&input, &mut strips);
        if let [strip] = strips.as_slice() {
            Self(DamageStrips::Single(DamageRect::from_scan_rect(*strip)))
        } else {
            Self(DamageStrips::Multiple(strips.into_iter().map(DamageRect::from_scan_rect).collect()))
        }
    }

    pub fn rectangles(&self) -> &[DamageRect] {
        match &self.0 {
            DamageStrips::Empty => &[],
            DamageStrips::Single(rect) => std::slice::from_ref(rect),
            DamageStrips::Pair(rectangles) => rectangles,
            DamageStrips::Multiple(rectangles) => rectangles,
        }
    }

    pub fn bounds(&self) -> DamageRect {
        DamageRect(PassBounds::from_rect(self.rectangles().iter().fold(Rect::default(), |bounds, rect| union(bounds, rect.rect()))))
    }

    fn pixels(&self) -> u128 {
        self.rectangles().iter().map(|rect| u128::from(rect.pixels())).sum()
    }

    fn is_partial(&self, [width, height]: [u32; 2]) -> bool {
        5 * self.pixels() < 3 * u128::from(width) * u128::from(height)
    }

    fn area_ratio(&self, [width, height]: [u32; 2]) -> f64 {
        self.pixels() as f64 / (f64::from(width) * f64::from(height))
    }
}

/// Resource-neutral geometry describing the pixels in a retained output.
#[derive(Clone)]
pub struct SceneSnapshot {
    background: Color,
    size: Size,
    scale: f32,
    extent: [u32; 2],
    spatial: bool,
    native_backdrops: bool,
    manifest: Weak<[ChunkRef]>,
    changes: Option<Arc<FrameChanges>>,
    scrolls: Option<OpaqueIdentity>,
    reveals: Arc<[(NodeId, TextRevealSample)]>,
    scene: Option<Arc<Scene>>,
}

#[derive(PartialEq)]
enum LayerKind {
    Opacity(f32),
    Projection(Box<Mat4>),
    // An accepted image can have different bounds from the current layer.
    Transition { active: bool, opacity: f32, history: History, run: Identity<()>, program: OpaqueIdentity },
}

#[derive(PartialEq)]
struct History {
    mount: Identity<()>,
    revision: u64,
}

struct Layer {
    kind: LayerKind,
    outer_clip: ClipChain,
    clip_depth: usize,
    entries: Vec<Entry>,
}

impl Layer {
    fn source_plane(&self, parent: Option<Rect>) -> Option<Rect> {
        if matches!(self.kind, LayerKind::Projection(_)) { None } else { parent }
    }
}

enum Entry {
    Draw(Box<Draw>),
    Layer(Box<Layer>),
    History(History),
}

impl Entry {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Draw(a), Self::Draw(b)) => {
                a.state == b.state
                    && !matches!((a.external_revision, b.external_revision), (Some((id, rev)), Some((other, next))) if id == other && rev != next)
            }
            (Self::History(a), Self::History(b)) => a == b,
            _ => false,
        }
    }
}

struct Draw {
    state: DrawState,
    external_revision: Option<(ChunkId, u64)>,
    #[cfg(debug_assertions)]
    inspection_source: Option<NodeId>,
}

#[derive(PartialEq)]
struct DrawState {
    key: DrawIdentity,
    offset: Vec2,
    local_offset: Vec2,
    spatial_offset_px: Vec2,
    fade: f32,
    reveal: Option<TextRevealSample>,
    clip: ClipChain,
    bounds: Rect,
    sampled: bool,
    blur_radius: f32,
}

struct Identity<T: ?Sized>(Weak<T>);

impl<T: ?Sized> Clone for Identity<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: ?Sized> PartialEq for Identity<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

type OpaqueIdentity = Identity<dyn Any + Send + Sync>;

#[derive(PartialEq)]
enum DrawIdentity {
    Quad(Quad),
    Shadow(Shadow),
    Image(ImageKey, u64, u64, Option<NineSlice>),
    External(ImageKey, OpaqueIdentity, Option<std::num::NonZeroU64>),
    Glyphs(GlyphKeyData),
    Path(PathPaint),
    Cutout {
        rect: Rect,
        radius: [f32; 4],
    },
    Material {
        fallback: Quad,
        material: ShaderMaterial,
        params: [u32; 4],
        opacity: f32,
    },
    Backdrop {
        fallback: Quad,
        filter: BackdropFilter,
        opacity: f32,
    },
    Custom {
        fallback: Quad,
        program: OpaqueIdentity,
        mount: Identity<()>,
        params: [u32; 4],
        data: Option<OpaqueIdentity>,
        exiting: bool,
        opacity: f32,
    },
}

#[derive(PartialEq)]
struct GlyphKeyData {
    font: (FontId, u32),
    size: f32,
    coords: Vec<i16>,
    embolden: bool,
    skew: f32,
    color: Color,
    colors: Option<Arc<[Color]>>,
    origin: Point,
    glyphs: Arc<[Glyph]>,
}

impl From<&GlyphRun> for GlyphKeyData {
    fn from(run: &GlyphRun) -> Self {
        Self {
            font: (run.font.id, run.font.index),
            size: run.size,
            coords: run.coords.clone(),
            embolden: run.embolden,
            skew: run.skew,
            color: run.color,
            colors: run.colors.clone(),
            origin: run.origin,
            glyphs: run.glyphs.clone(),
        }
    }
}

#[derive(PartialEq)]
struct ImageKey {
    rect: Rect,
    bounds: Rect,
    radius: [f32; 4],
    opacity: f32,
}

impl DrawIdentity {
    fn new(item: &Item, native_backdrops: bool) -> Self {
        match item {
            Item::Quad(quad) => Self::Quad(*quad),
            Item::Shadow(shadow) => Self::Shadow(*shadow),
            Item::Image(image) => Self::Image(
                ImageKey { rect: image.rect, bounds: image.bounds, radius: image.radius, opacity: image.opacity },
                image.image.source().id(),
                image.image.frame().version,
                image.image.nine_slice_frame(),
            ),
            Item::ExternalTexture(image) => Self::External(
                ImageKey { rect: image.rect, bounds: image.bounds, radius: image.radius, opacity: image.opacity },
                Identity(image.texture.downgrade()),
                image.texture.frame_revision(),
            ),
            Item::Glyphs(run) => Self::Glyphs(run.into()),
            Item::Path(path) => Self::Path(path.clone()),
            Item::Native { rect, radius, .. } => Self::Cutout { rect: *rect, radius: *radius },
            Item::Custom(paint) if let Some(&BackdropEffect::Builtin(filter)) = paint.program.downcast_ref::<BackdropEffect>() => {
                if native_backdrops {
                    Self::Backdrop { fallback: paint.fallback, filter, opacity: paint.opacity }
                } else {
                    Self::Quad(paint.fallback)
                }
            }
            Item::Custom(paint) if let Some(material) = paint.program.downcast_ref::<ShaderMaterial>() => Self::Material {
                fallback: paint.fallback,
                material: material.retain(),
                params: paint.input.params.map(f32::to_bits),
                opacity: paint.opacity,
            },
            Item::Custom(paint) => Self::Custom {
                fallback: paint.fallback,
                program: Identity(paint.program.downgrade()),
                mount: Identity(paint.mount.downgrade()),
                params: paint.input.params.map(f32::to_bits),
                data: paint.input.downgrade_data().map(Identity),
                exiting: paint.exiting,
                opacity: paint.opacity,
            },
            _ => unreachable!("drawing item"),
        }
    }
}

struct Scene {
    entries: Vec<Entry>,
    sampled: Option<Vec<Rect>>,
    glyph_ink: GlyphInk,
    has_external: bool,
}

type ClipChain = Option<Arc<Clip>>;

#[derive(PartialEq)]
struct Clip {
    parent: ClipChain,
    rect: Rect,
    radius: [f32; 4],
    bounds: Rect,
    spatial: bool,
}

impl Clip {
    fn push(parent: ClipChain, rect: Rect, radius: [f32; 4], spatial: bool) -> Option<Arc<Self>> {
        finite(rect)?;
        // Spatial rounded/axis nodes can intersect only in their AA fringes.
        let area = if spatial { clip_envelope(rect) } else { rect };
        let bounds = parent.as_ref().map_or(area, |outer| outer.bounds.intersect(&area));
        Some(Arc::new(Self { parent, rect, radius, bounds, spatial }))
    }

    fn apply(&self, area: Rect) -> Rect {
        let bounds = if self.spatial { self.bounds } else { clip_envelope(self.bounds) };
        area.intersect(&bounds)
    }
}

type GlyphInk = FxHashMap<GlyphInkKey, Rect>;

#[derive(PartialEq, Eq, Hash)]
struct GlyphInkKey {
    glyphs: GlyphIdentity,
    font: (FontId, u32),
    origin: [u32; 2],
    offset: [u32; 2],
    size: u32,
    coords: Vec<i16>,
    embolden: bool,
    skew: u32,
    projected: bool,
}

impl GlyphInkKey {
    fn new(run: &GlyphRun, offset: Vec2, projected: bool) -> Self {
        Self {
            glyphs: GlyphIdentity(run.glyphs.clone()),
            font: (run.font.id, run.font.index),
            origin: [run.origin.x.to_bits(), run.origin.y.to_bits()],
            offset: [offset.x.to_bits(), offset.y.to_bits()],
            size: run.size.to_bits(),
            coords: run.coords.clone(),
            embolden: run.embolden,
            skew: run.skew.to_bits(),
            projected,
        }
    }
}

struct GlyphIdentity(Arc<[Glyph]>);

impl PartialEq for GlyphIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for GlyphIdentity {}

impl Hash for GlyphIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ptr().hash(state);
    }
}

struct Geometry<'a> {
    scale: f32,
    spatial: bool,
    glyphs: &'a mut GlyphCache,
    prior_ink: Option<&'a GlyphInk>,
    glyph_ink: GlyphInk,
}

fn within(area: Rect, plane: Option<Rect>) -> Rect {
    plane.map_or(area, |bounds| area.intersect(&bounds))
}

fn finite(r: Rect) -> Option<()> {
    [r.x, r.y, r.right(), r.bottom()].into_iter().all(f32::is_finite).then_some(())
}

fn translated(rect: Rect, offset: Vec2) -> Rect {
    Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
}

fn scaled(rect: Rect, offset: Vec2, scale: f32) -> Rect {
    Rect::new((rect.x + offset.x) * scale, (rect.y + offset.y) * scale, rect.w * scale, rect.h * scale)
}

#[cfg(test)]
mod tests;
