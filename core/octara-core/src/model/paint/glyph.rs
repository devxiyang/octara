use crate::model::geometry::{Point, Vec2};
use crate::model::identity::NodeId;
use crate::model::theme::Color;
use std::sync::Arc;

/// One glyph of a run: its id in the font and its pen position (x, baseline y).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    /// End of the original UTF-8 cluster, or zero for independent attachment glyphs.
    pub source_end: usize,
}

/// Identifies a font face in the producer and renderer's shared font registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontId(pub u64);

/// Immutable font bytes which may be embedded, owned or backed by a read-only file mapping.
#[derive(Clone)]
pub struct FontData(Arc<dyn AsRef<[u8]> + Send + Sync>);

impl FontData {
    /// The backing must expose the same font bytes throughout its lifetime.
    pub fn new(data: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Self {
        Self(data)
    }

    pub fn into_shared(self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        self.0
    }
}

impl From<Arc<[u8]>> for FontData {
    fn from(data: Arc<[u8]>) -> Self {
        Self::new(Arc::new(data))
    }
}

impl From<&'static [u8]> for FontData {
    fn from(data: &'static [u8]) -> Self {
        Self::new(Arc::new(data))
    }
}

impl AsRef<[u8]> for FontData {
    fn as_ref(&self) -> &[u8] {
        self.0.as_ref().as_ref()
    }
}

impl std::ops::Deref for FontData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_ref()
    }
}

impl PartialEq for FontData {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.as_ref() == other.as_ref()
    }
}

/// Immutable bytes and face index shared between shaping and rasterization.
#[derive(Clone, PartialEq)]
pub struct FontFace {
    pub id: FontId,
    pub data: FontData,
    pub index: u32,
}

impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontFace").field("id", &self.id).field("index", &self.index).finish_non_exhaustive()
    }
}

/// Glyphs of one font at one size and color, positioned from `origin`.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    pub source: NodeId,
    pub font: FontFace,
    pub size: f32,
    /// Normalized variation coordinates (variable fonts), as the shaper used them.
    pub coords: Vec<i16>,
    /// Synthetic bold for a family without that weight.
    pub embolden: bool,
    /// Synthetic italic skew in degrees, or zero when the face needs no skew.
    pub skew: f32,
    pub color: Color,
    /// Paint-time color overrides in glyph order.
    pub colors: Option<Arc<[Color]>>,
    /// Where the glyphs' positions start from (moving the run moves only this).
    pub origin: Point,
    pub glyphs: Arc<[Glyph]>,
}

impl GlyphRun {
    /// Each glyph with its position (`origin` added).
    pub fn placed(&self) -> impl Iterator<Item = Glyph> + '_ {
        self.placed_at(self.origin)
    }

    pub fn placed_colored(&self) -> impl Iterator<Item = (Glyph, Color)> + '_ {
        self.placed_colored_at(Vec2::default(), 1.0)
    }

    /// Positions the glyphs and applies the drawing's fade to the run's default color.
    pub fn placed_colored_at(&self, offset: Vec2, fade: f32) -> impl Iterator<Item = (Glyph, Color)> + '_ {
        let mut origin = self.origin;
        if offset != Vec2::default() {
            origin.x += offset.x;
            origin.y += offset.y;
        }
        let color = if fade < 1.0 { self.color.multiply_alpha(fade) } else { self.color };
        self.placed_at(origin)
            .enumerate()
            .map(move |(i, glyph)| (glyph, self.colors.as_ref().and_then(|colors| colors.get(i)).copied().unwrap_or(color)))
    }

    fn placed_at(&self, origin: Point) -> impl Iterator<Item = Glyph> + '_ {
        self.glyphs.iter().map(move |g| Glyph { x: g.x + origin.x, y: g.y + origin.y, ..*g })
    }
}
