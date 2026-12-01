use super::{CustomPaint, GlyphRun, PaintMount, Path, PathStyle, Sample, Transform, TransitionPaint};
use crate::geometry::{Rect, Vec2};
use crate::identity::NodeId;
use crate::native::NativeSlot;
use crate::style::Transform3D;
use crate::theme::{Color, Gradient};

/// A rounded rectangle with an optional fill and border (borders are drawn inside the rect).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Quad {
    pub source: NodeId,
    pub rect: Rect,
    /// Corner radii in top-left, top-right, bottom-right, bottom-left order.
    pub radius: [f32; 4],
    pub fill: Option<Color>,
    /// A gradient fill (instead of `fill`).
    pub gradient: Option<Gradient>,
    /// Border widths: top, right, bottom, left.
    pub border: [f32; 4],
    pub border_color: Color,
}

impl Quad {
    #[doc(hidden)]
    pub fn placed(mut self, offset: Vec2, fade: f32) -> Self {
        translate_rect(&mut self.rect, offset);
        if fade < 1.0 {
            self.fade(fade);
        }
        self
    }

    fn fade(&mut self, k: f32) {
        if let Some(c) = &mut self.fill {
            *c = c.multiply_alpha(k);
        }
        self.border_color = self.border_color.multiply_alpha(k);
        if let Some(g) = &mut self.gradient {
            g.from.0 = g.from.0.multiply_alpha(k);
            g.to.0 = g.to.0.multiply_alpha(k);
        }
    }
}

/// A blurred rounded rectangle under an element (a box shadow), already offset and spread.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shadow {
    pub source: NodeId,
    pub rect: Rect,
    pub radius: [f32; 4],
    pub color: Color,
    /// The CSS blur radius: twice the Gaussian's standard deviation (0: a sharp edge).
    pub blur: f32,
}

impl Shadow {
    #[doc(hidden)]
    pub fn placed(mut self, offset: Vec2, fade: f32) -> Self {
        translate_rect(&mut self.rect, offset);
        if fade < 1.0 {
            self.color = self.color.multiply_alpha(fade);
        }
        self
    }

    /// How far the blur reaches beyond `rect` (three standard deviations).
    pub fn reach(&self) -> f32 {
        1.5 * self.blur
    }
}

/// An image drawn into `rect` (where its fit put it), clipped to `bounds` rounded by `radius`
/// (its element's box).
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePaint {
    pub source: NodeId,
    pub image: Sample,
    pub rect: Rect,
    pub bounds: Rect,
    pub radius: [f32; 4],
    pub opacity: f32,
}

impl ImagePaint {
    #[doc(hidden)]
    pub fn placed(mut self, offset: Vec2, fade: f32) -> Self {
        translate_rect(&mut self.rect, offset);
        translate_rect(&mut self.bounds, offset);
        if fade < 1.0 {
            self.opacity *= fade;
        }
        self
    }
}

fn translate_rect(rect: &mut Rect, offset: Vec2) {
    if offset.x != 0.0 || offset.y != 0.0 {
        rect.x += offset.x;
        rect.y += offset.y;
    }
}

/// A device-resident image with the same fit and clipping geometry as an image.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalTexturePaint {
    pub source: NodeId,
    pub texture: crate::image::ExternalTextureHandle,
    pub rect: Rect,
    pub bounds: Rect,
    pub radius: [f32; 4],
    pub opacity: f32,
}

/// A path filled or stroked with a color or a gradient. `transform` maps the path's
/// coordinates to the window's logical pixels and scales the stroke width.
#[derive(Clone, Debug, PartialEq)]
pub struct PathPaint {
    pub source: NodeId,
    pub path: Path,
    pub transform: Transform,
    pub style: PathStyle,
    pub color: Color,
    /// A gradient (instead of `color`), spanning `bounds`.
    pub gradient: Option<Gradient>,
    /// The box a gradient spans (the element's), in window coordinates.
    pub bounds: Rect,
}

impl PathPaint {
    #[doc(hidden)]
    pub fn placed(mut self, offset: Vec2, fade: f32) -> Self {
        if offset != Vec2::default() {
            self.transform = self.transform.then(&Transform::translate(offset.x, offset.y));
            translate_rect(&mut self.bounds, offset);
        }
        if fade < 1.0 {
            self.multiply_alpha(fade);
        }
        self
    }

    fn multiply_alpha(&mut self, fade: f32) {
        self.color = self.color.multiply_alpha(fade);
        if let Some(gradient) = &mut self.gradient {
            gradient.from.0 = gradient.from.0.multiply_alpha(fade);
            gradient.to.0 = gradient.to.0.multiply_alpha(fade);
        }
    }
}

/// One drawing step.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Shadow(Shadow),
    Quad(Quad),
    Custom(CustomPaint),
    Image(ImagePaint),
    ExternalTexture(ExternalTexturePaint),
    Glyphs(GlyphRun),
    Path(PathPaint),
    /// A native view's position in paint order. Hosts use this item to cut out areas for
    /// underlay views and detect content that overlaps overlay views.
    Native {
        source: NodeId,
        rect: Rect,
        radius: [f32; 4],
        slot: NativeSlot,
        /// The platform shows an underlay view here: the renderer clears the rect (rounded by
        /// `radius`) to transparent, so the view behind the surface shows through.
        cut: bool,
    },
    /// Clip what follows to `rect` (rounded by `radius`) until the matching `PopClip`.
    PushClip {
        source: NodeId,
        rect: Rect,
        radius: [f32; 4],
    },
    /// Clips a single axis. Scene traversal resolves the other axis against the viewport.
    PushAxisClip {
        source: NodeId,
        rect: Rect,
        horizontal: bool,
    },
    PopClip,
    /// Draw into a transparent layer until the matching `PopLayer`, then composite
    /// the entire layer at `opacity`.
    PushLayer {
        source: NodeId,
        opacity: f32,
    },
    /// Composites the content through the transform about the logical border box.
    /// The matching `PopLayer` ends the transformed layer.
    PushTransform {
        source: NodeId,
        rect: Rect,
        transform: Transform3D,
    },
    /// Draw this region through the transition compositor, ending at the matching `PopLayer`.
    PushTransition(TransitionPaint),
    /// This region paints normally. An accepted frame retires any previous image for it.
    SkipTransition {
        source: NodeId,
        mount: PaintMount,
        revision: u64,
    },
    PopLayer,
}

impl Item {
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn inspection_source(&self) -> Option<NodeId> {
        Some(match self {
            Self::Shadow(shadow) => shadow.source,
            Self::Quad(quad) => quad.source,
            Self::Custom(paint) => paint.fallback.source,
            Self::Image(image) => image.source,
            Self::ExternalTexture(image) => image.source,
            Self::Glyphs(run) => run.source,
            Self::Path(path) => path.source,
            Self::Native { source, cut: true, .. } => *source,
            _ => return None,
        })
    }

    /// Opens a clip for the selected axes.
    pub fn clip(source: NodeId, rect: Rect, axes: [bool; 2], radius: [f32; 4]) -> Option<Self> {
        match axes {
            [true, true] => Some(Self::PushClip { source, rect, radius }),
            [true, false] => Some(Self::PushAxisClip { source, rect, horizontal: true }),
            [false, true] => Some(Self::PushAxisClip { source, rect, horizontal: false }),
            [false, false] => None,
        }
    }

    /// Whether the item draws pixels.
    pub fn draws(&self) -> bool {
        matches!(
            self,
            Item::Shadow(_) | Item::Quad(_) | Item::Custom(_) | Item::Image(_) | Item::ExternalTexture(_) | Item::Glyphs(_) | Item::Path(_)
        )
    }

    /// The retained node whose custom drawing or transition produced this item.
    pub fn effect_source(&self) -> Option<NodeId> {
        match self {
            Item::Custom(paint) => Some(paint.fallback.source),
            Item::PushTransition(paint) => Some(paint.source),
            Item::SkipTransition { source, .. } => Some(*source),
            _ => None,
        }
    }

    /// Moves the item by `(dx, dy)`.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let r = |r: &mut Rect| {
            r.x += dx;
            r.y += dy;
        };
        match self {
            Item::Shadow(s) => r(&mut s.rect),
            Item::Quad(q) => r(&mut q.rect),
            Item::Custom(p) => r(&mut p.fallback.rect),
            Item::Image(i) => {
                r(&mut i.rect);
                r(&mut i.bounds);
            }
            Item::ExternalTexture(i) => {
                r(&mut i.rect);
                r(&mut i.bounds);
            }
            Item::Glyphs(g) => {
                g.origin.x += dx;
                g.origin.y += dy;
            }
            Item::Path(p) => {
                p.transform = p.transform.then(&Transform::translate(dx, dy));
                r(&mut p.bounds);
            }
            Item::Native { rect, .. }
            | Item::PushClip { rect, .. }
            | Item::PushAxisClip { rect, .. }
            | Item::PushTransform { rect, .. } => r(rect),
            Item::PopClip | Item::PushLayer { .. } | Item::PushTransition(_) | Item::SkipTransition { .. } | Item::PopLayer => {}
        }
    }

    /// The item shown at `offset` with its colors faded by `fade`.
    pub fn placed(&self, offset: Vec2, fade: f32) -> Item {
        let mut i = self.clone();
        i.translate(offset.x, offset.y);
        if fade < 1.0 {
            i.fade(fade);
        }
        i
    }

    /// Multiplies the item's colors' alpha by `k`.
    pub fn fade(&mut self, k: f32) {
        let f = |c: &mut Color| *c = c.multiply_alpha(k);
        match self {
            Item::Shadow(s) => f(&mut s.color),
            Item::Quad(q) => q.fade(k),
            Item::Custom(p) => {
                p.fallback.fade(k);
                p.opacity *= k;
            }
            Item::Image(i) => i.opacity *= k,
            Item::ExternalTexture(i) => i.opacity *= k,
            Item::Glyphs(g) => f(&mut g.color),
            Item::Path(p) => p.multiply_alpha(k),
            Item::PushClip { .. }
            | Item::PushAxisClip { .. }
            | Item::PushTransform { .. }
            | Item::PopClip
            | Item::PopLayer
            | Item::Native { .. }
            | Item::SkipTransition { .. } => {}
            Item::PushLayer { opacity, .. } => *opacity *= k,
            Item::PushTransition(paint) => paint.opacity *= k,
        }
    }
}
