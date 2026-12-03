//! Retained node-local paint data. Frame-specific bindings are resolved only during emission.
use super::geometry::{offset, union};
use crate::layout::LayoutKernel;
use crate::text::{TextBand, TextEngine, TextSink};
use octara_core::model::backdrop::BackdropFilter;
use octara_core::model::custom::{BackdropEffect, CustomPass, CustomPassMode};
use octara_core::model::geometry::{Point, Rect, Size, Vec2};
use octara_core::model::image::{ExternalTextureHandle, MediaAsset, ObjectFit};
use octara_core::model::native::NativeSlot;
use octara_core::model::paint::{CanvasOp, GlyphRun, PaintInput, PaintMount, PaintProgram, Path, PathStyle, Transform};
use octara_core::model::text::InlineContent;
use octara_core::model::theme::{Color, ColorToken, Fill, Gradient};
use octara_core::tree::{NodeId, Tree};
use octara_render::curves::CurveBuf;
use octara_render::frame::assets::{CurveChunk, FontInstanceKey, ImageBindingSource};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) struct LocalClip {
    pub(super) rect: Rect,
    pub(super) radii: [f32; 4],
    pub(super) axes: [bool; 2],
}

pub(super) enum PaintOp {
    PushClip(LocalClip),
    PopClip,
    Quad { rect: Rect, radii: [f32; 4], color: Color, border: f32 },
    Gradient { rect: Rect, radii: [f32; 4], gradient: Gradient },
    Shadow { rect: Rect, radii: [f32; 4], color: Color, shift: [f32; 2], sigma: f32, spread: f32 },
    Outline { chunk: Arc<CurveChunk>, color: Color, transient: bool },
    Glyphs { font: FontInstanceKey, run: GlyphRun },
    Image { rect: Rect, asset: ImageBindingSource },
    Cutout { rect: Rect, radii: [f32; 4] },
    Custom { rect: Rect, program: PaintProgram, input: PaintInput, mount: PaintMount },
    Backdrop { rect: Rect, radii: [f32; 4], filter: BackdropFilter },
}

pub(super) struct Leaf {
    pub(super) ops: Vec<PaintOp>,
    pub(super) geometry: Option<LeafGeometry>,
    pub(super) content_start: usize,
    pub(super) scrolling_text: Option<Range<usize>>,
    pub(super) bounds: Rect,
    pub(super) band: Option<TextBand>,
    pub(super) unsupported_custom: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct LeafGeometry {
    rect: Rect,
    client: Rect,
    content: Rect,
    border: [f32; 4],
}

impl LeafGeometry {
    pub(super) fn read(layout: &LayoutKernel, node: NodeId) -> Option<Self> {
        let bounds = layout.geometry(node)?;
        let rect = Rect::new(0.0, 0.0, bounds.rect.w, bounds.rect.h);
        let border = [bounds.border.top, bounds.border.right, bounds.border.bottom, bounds.border.left];
        let client = layout.local_client(node).unwrap_or(rect);
        let content = layout.local_content(node).unwrap_or(client);
        Some(Self { rect, client, content, border })
    }
}

pub(super) fn pack(color: Color) -> u32 {
    let alpha = color.components[3];
    if alpha <= 0.0 {
        0
    } else {
        let encoded = if alpha >= 1.0 { color } else { color.map_in::<color::LinearSrgb>(|r, g, b, a| [r * a, g * a, b * a, a]) };
        u32::from_le_bytes(encoded.to_rgba8().to_u8_array())
    }
}

pub(super) fn compile(
    tree: &Tree,
    layout: &LayoutKernel,
    text: &mut TextEngine,
    node: NodeId,
    band: Option<TextBand>,
    active: bool,
) -> Leaf {
    let mut builder = Builder { ops: Vec::new(), offset: Vec2::default(), clip_depth: 0, clip_floor: 0, in_canvas: false };
    let mut unsupported_custom = false;
    let mut content_start = 0;
    let mut scrolling_text = None;
    let geometry = LeafGeometry::read(layout, node);
    if let Some(LeafGeometry { rect, client, content, border }) = geometry {
        let visual = tree.visual(node);
        let theme = tree.theme_at(node);
        let radii = rect.corner_radii(visual.radius);
        for shadow in visual.shadow.resolve(theme).iter().rev() {
            builder.ops.push(PaintOp::Shadow {
                rect,
                radii,
                color: shadow.color,
                shift: [shadow.offset.0, shadow.offset.1],
                sigma: shadow.blur_radius * 0.5,
                spread: shadow.spread_radius,
            });
        }
        if let Some(ring) = visual.ring.filter(|ring| ring.width > 0.0) {
            let extent = ring.width + ring.offset;
            let outer = Rect::new(rect.x - extent, rect.y - extent, rect.w + 2.0 * extent, rect.h + 2.0 * extent);
            let radii = radii.map(|radius| if radius > 0.0 { (radius + extent).max(0.0) } else { 0.0 });
            builder.quad(outer, radii, ring.color, ring.width);
        }
        let custom = tree.paint(node).and_then(|slot| slot.custom.as_ref());
        let backdrop = custom.and_then(|custom| custom.program.downcast_ref::<BackdropEffect>()).and_then(|effect| match effect {
            BackdropEffect::Builtin(filter) => Some(*filter),
            BackdropEffect::Shader(_) => None,
        });
        let explicit = custom.filter(|custom| custom.program.downcast_ref::<CustomPass>().is_some());
        unsupported_custom = custom.is_some() && backdrop.is_none() && explicit.is_none();
        let material = visual.material.and_then(|material| material.resolve(theme, tree.reduced_transparency(), false).backdrop);
        if let Some(custom) = explicit {
            builder.ops.push(PaintOp::Custom {
                rect,
                program: custom.program.clone(),
                input: custom.input.clone(),
                mount: custom.mount.clone(),
            });
        } else if let Some(filter) = backdrop.or(material) {
            builder.ops.push(PaintOp::Backdrop { rect, radii, filter });
        } else if let Some(gradient) = visual.gradient {
            builder.ops.push(PaintOp::Gradient { rect, radii, gradient });
        } else if let Some(color) = visual.background {
            builder.quad(rect, radii, color, 0.0);
        }
        let border_width = border.into_iter().fold(0.0, f32::max);
        if border_width > 0.0 {
            builder.quad(rect, radii, visual.border, border_width);
        }

        content_start = builder.ops.len();
        if let Some(slot) = tree.image(node) {
            let sample = slot.image.sample();
            let size = Size::new(sample.frame().width as f32, sample.frame().height as f32);
            builder.image(ImageBindingSource::Pixels(sample), slot.fit.place(size, client), radii);
        } else if let Some(slot) = tree.media_source(node)
            && let Some(asset) = &slot.asset
            && let Some((width, height)) = slot.natural_size()
        {
            let asset = match asset {
                MediaAsset::Pixels(image) => Some(ImageBindingSource::Pixels(image.sample())),
                MediaAsset::External(handle) => Some(ImageBindingSource::External(handle.clone())),
                MediaAsset::BrowserUri(_) => None,
            };
            if let Some(asset) = asset {
                builder.image(asset, slot.fit.place(Size::new(width as f32, height as f32), client), radii);
            }
        }
        if let Some(icon) = tree.icon(node) {
            crate::icon::each_shape(icon, content, |path, style, transform| builder.path(path, style, transform, visual.text));
        }
        if let Some(view) = tree.native(node).filter(|view| view.props.is_some()) {
            if view.slot == NativeSlot::Media {
                if let Some(frame) = tree.native_frame(node) {
                    builder.external(frame, client, ObjectFit::Contain, radii);
                }
            } else if view.live {
                builder.ops.push(PaintOp::Cutout { rect, radii });
            } else {
                builder.quad(rect, radii, theme.get(ColorToken::Surface), 0.0);
            }
        }
        if let Some(ops) = tree.canvas(node) {
            builder.canvas(ops, content, tree, node, text, visual.text);
        }
        let text_start = builder.ops.len();
        text.emit_text(tree, node, active, band.as_ref(), &mut builder);
        builder.attachments(tree, node, text, band.as_ref(), visual.text);
        scrolling_text = text.scroll_clip(node).is_some().then_some(text_start..builder.ops.len());
    }
    let bounds = builder.ops.iter().fold(Rect::default(), |bounds, op| union(bounds, op.bounds()));
    Leaf { ops: builder.ops, geometry, content_start, scrolling_text, bounds, band, unsupported_custom }
}

impl PaintOp {
    pub(super) fn requests_tick(&self) -> bool {
        match self {
            Self::Image { asset: ImageBindingSource::External(texture), .. } => texture.frame_revision().is_none(),
            Self::Custom { program, .. } => {
                program.downcast_ref::<CustomPass>().is_some_and(|pass| pass.mode() == CustomPassMode::Volatile)
            }
            _ => false,
        }
    }

    pub(super) fn bounds(&self) -> Rect {
        match self {
            Self::Quad { rect, .. }
            | Self::Gradient { rect, .. }
            | Self::Image { rect, .. }
            | Self::Cutout { rect, .. }
            | Self::Backdrop { rect, .. }
            | Self::Custom { rect, .. } => *rect,
            Self::Shadow { rect, shift, sigma, spread, .. } => shadow_bounds(*rect, *shift, *sigma, *spread),
            Self::Outline { chunk, .. } => {
                let [x, y, right, bottom] = chunk.range.bounds;
                Rect::new(x, y, right - x, bottom - y)
            }
            Self::Glyphs { run, .. } => run
                .placed()
                .fold(Rect::default(), |bounds, glyph| union(bounds, conservative_glyph_bounds(Point::new(glyph.x, glyph.y), run.size))),
            Self::PushClip(_) | Self::PopClip => Rect::default(),
        }
    }
}

pub(super) fn conservative_glyph_bounds(baseline: Point, size: f32) -> Rect {
    Rect::new(baseline.x - 3.0 * size, baseline.y - 3.0 * size, 6.0 * size, 6.0 * size)
}

pub(super) fn shadow_bounds(rect: Rect, shift: [f32; 2], sigma: f32, spread: f32) -> Rect {
    let reach = (3.0 * sigma + spread.max(0.0)).max(0.0);
    Rect::new(rect.x + shift[0] - reach, rect.y + shift[1] - reach, rect.w + 2.0 * reach, rect.h + 2.0 * reach)
}

struct Builder {
    ops: Vec<PaintOp>,
    offset: Vec2,
    clip_depth: usize,
    clip_floor: usize,
    in_canvas: bool,
}

impl Builder {
    fn quad(&mut self, rect: Rect, radii: [f32; 4], color: Color, border: f32) {
        if !rect.is_empty() && color.components[3] > 0.0 {
            self.ops.push(PaintOp::Quad { rect, radii, color, border });
        }
    }

    fn push(&mut self, rect: Rect, radii: [f32; 4], axes: [bool; 2]) {
        self.ops.push(PaintOp::PushClip(LocalClip { rect: offset(rect, self.offset.x, self.offset.y), radii, axes }));
        self.clip_depth += 1;
    }

    fn image(&mut self, asset: ImageBindingSource, rect: Rect, radii: [f32; 4]) {
        if rect.is_empty() {
            return;
        }
        let clipped = radii != [0.0; 4];
        if clipped {
            self.push(rect, rect.corner_radii(radii), [true; 2]);
        }
        self.ops.push(PaintOp::Image { asset, rect });
        if clipped {
            self.pop_clip();
        }
    }

    fn external(&mut self, frame: &ExternalTextureHandle, rect: Rect, fit: ObjectFit, radii: [f32; 4]) {
        let (width, height) = frame.size();
        self.image(ImageBindingSource::External(frame.clone()), fit.place(Size::new(width as f32, height as f32), rect), radii);
    }

    fn canvas(&mut self, ops: &[CanvasOp], rect: Rect, tree: &Tree, node: NodeId, text: &mut TextEngine, color: Color) {
        self.offset = Vec2::new(rect.x, rect.y);
        self.clip_floor = self.clip_depth;
        self.in_canvas = true;
        for op in ops {
            match op {
                CanvasOp::Path { path, style, fill, transform } => {
                    let fill = match fill {
                        Fill::Solid(fill) => *fill,
                        Fill::Linear(gradient) => gradient.from.color,
                    };
                    self.path(path, style, *transform, fill.resolve(tree.theme_at(node)).0);
                }
                CanvasOp::Image { image, rect } => {
                    self.image(ImageBindingSource::Pixels(image.sample()), offset(*rect, self.offset.x, self.offset.y), [0.0; 4]);
                }
                CanvasOp::Text(canvas) => {
                    let color = canvas.color.map_or(color, |color| color.resolve(tree.theme_at(node)).0);
                    text.emit_canvas_text(node, canvas, tree.text_style(node), color, self);
                }
                CanvasOp::PushClip { rect, radius } => self.push(*rect, rect.corner_radii([*radius; 4]), [true; 2]),
                CanvasOp::PopClip => self.pop_clip(),
            }
        }
        while self.clip_depth > self.clip_floor {
            self.pop_clip();
        }
        self.clip_floor = 0;
        self.offset = Vec2::default();
        self.in_canvas = false;
    }

    fn attachments(&mut self, tree: &Tree, node: NodeId, text: &mut TextEngine, band: Option<&TextBand>, color: Color) {
        let Some(attachments) =
            tree.text(node).map(|text| text.attachments.as_slice()).or_else(|| tree.editor(node).map(|editor| editor.attachments()))
        else {
            return;
        };
        if attachments.is_empty() {
            return;
        }
        let placement = text.attachments(node, band);
        if let Some((clip, axes)) = placement.clip {
            self.push_clip(clip, axes);
        }
        for (index, rect) in placement.positions {
            let Some(attachment) = attachments.get(index) else { continue };
            match &attachment.content {
                InlineContent::Image { image, fit, radius } => {
                    let sample = image.sample();
                    let size = Size::new(sample.frame().width as f32, sample.frame().height as f32);
                    self.image(ImageBindingSource::Pixels(sample), fit.place(size, rect), [*radius; 4]);
                }
                InlineContent::ImageSource { fit, radius, .. } => {
                    let Some(slot) = tree.inline_media_source(node, index) else { continue };
                    let Some((width, height)) = slot.natural_size() else { continue };
                    let asset = match &slot.asset {
                        Some(MediaAsset::Pixels(image)) => ImageBindingSource::Pixels(image.sample()),
                        Some(MediaAsset::External(handle)) => ImageBindingSource::External(handle.clone()),
                        _ => continue,
                    };
                    self.image(asset, fit.place(Size::new(width as f32, height as f32), rect), [*radius; 4]);
                }
                InlineContent::Icon { icon, color: authored } => {
                    let color = authored.map_or(color, |color| color.resolve(tree.theme_at(node)).0);
                    crate::icon::each_shape(icon, rect, |path, style, transform| self.path(path, style, transform, color));
                }
                InlineContent::Vector { ops } => self.canvas(ops, rect, tree, node, text, color),
                InlineContent::Spacer { .. } | InlineContent::Pill(_) => {}
            }
        }
        if placement.clip.is_some() {
            self.pop_clip();
        }
    }
}

impl TextSink for Builder {
    fn push_clip(&mut self, rect: Rect, axes: [bool; 2]) {
        self.push(rect, [0.0; 4], axes);
    }

    fn pop_clip(&mut self) {
        if self.clip_depth > self.clip_floor {
            self.clip_depth -= 1;
            self.ops.push(PaintOp::PopClip);
        }
    }

    fn box_fill(&mut self, rect: Rect, radii: [f32; 4], fill: Option<Color>, border: Option<Color>) {
        let rect = offset(rect, self.offset.x, self.offset.y);
        if let Some(fill) = fill {
            self.quad(rect, radii, fill, 0.0);
        }
        if let Some(border) = border {
            self.quad(rect, radii, border, 1.0);
        }
    }

    fn path(&mut self, path: &Path, style: &PathStyle, transform: Transform, color: Color) {
        let transform = transform.then(&Transform::translate(self.offset.x, self.offset.y));
        let mut curves = CurveBuf::default();
        if let Some(range) = curves.add_path(path, style, transform) {
            self.ops.push(PaintOp::Outline { chunk: Arc::new(CurveChunk { curves, range }), color, transient: self.in_canvas });
        }
    }

    fn glyphs(&mut self, mut run: GlyphRun) {
        run.origin = Point::new(run.origin.x + self.offset.x, run.origin.y + self.offset.y);
        let font = FontInstanceKey { face: run.font.clone(), coords: run.coords.clone(), embolden: run.embolden, skew: run.skew };
        self.ops.push(PaintOp::Glyphs { font, run });
    }

    fn selection(&mut self, _: Option<Range<usize>>, _: Color, _: usize) {}

    fn paints_selection_rects(&self) -> bool {
        true
    }
}
