use super::{BuildOptions, assets::PendingAssets};
use crate::layout::LayoutKernel;
use crate::text::{TextBand, TextEngine, TextSink};
use octara_model::geometry::{Point, Rect, Size, Vec2};
use octara_model::image::{ExternalTextureKind, MediaAsset, ObjectFit};
use octara_model::native::NativeSlot;
use octara_model::paint::{CanvasOp, GlyphRun, Path, PathStyle, Transform};
use octara_model::style::Visual;
use octara_model::theme::{Color, ColorToken, Fill, Gradient};
use octara_render::abi::*;
use octara_render::pages::{GpuScene, PageId, SceneTexture};
use octara_tree::{NodeId, Tree};
use smallvec::SmallVec;
use std::ops::Range;

#[derive(Default)]
pub(super) struct BuildNode {
    pub pages: Vec<NodePage>,
    pub active_pages: usize,
    pub has_geometry: bool,
    pub cutout: bool,
    pub exit: Option<(octara_model::identity::ExitTicket, f64)>,
    pub z: i32,
    pub spatial: SpatialNode,
    pub spatial_extra: Option<SpatialExtra>,
    pub tracks: [Option<MotionTrack>; 2],
    pub reveal: Option<MotionTrack>,
    pub anchor: Option<AnchorConstraint>,
    pub bars: [Option<ScrollbarDesc>; 2],
    pub color_lanes: [Option<DraftColor>; 2],
    pub authored_colors: [u32; 2],
    pub bar_lanes: [Option<(usize, usize)>; 2],
    pub paragraph: Option<ParagraphDesc>,
    pub words: Vec<DraftWord>,
    pub selection: Option<DraftSelection>,
    pub text_band: Option<TextBand>,
    pub effects: super::effects::DraftEffects,
    pub media: Option<super::media::DraftStream>,
}

#[derive(Clone, Copy)]
pub(super) struct DraftColor {
    pub page: usize,
    pub lane: usize,
    pub square: bool,
}

pub(super) struct DraftSelection {
    pub range: Option<Range<usize>>,
    pub color: u32,
    pub page: usize,
    pub lane: usize,
    pub capacity: usize,
}

pub(super) struct DraftWord {
    pub page: usize,
    pub lane: usize,
    pub span: WordSpan,
}

pub(super) struct NodePage {
    pub spatial_id: u32,
    pub bounds: [f32; 4],
    pub primitives: SmallVec<[(PrimHeader, PrimPayload); 4]>,
}

pub(super) struct NodeContext<'a> {
    pub tree: &'a Tree,
    pub layout: &'a LayoutKernel,
    pub node: NodeId,
    pub options: &'a BuildOptions,
}

pub(super) fn build(draft: &mut BuildNode, scene: &GpuScene, assets: &mut PendingAssets, text: &mut TextEngine, context: NodeContext<'_>) {
    let NodeContext { tree, layout, node, options } = context;
    let Some(bounds) = layout.geometry(node) else { return };
    if !tree.is_shown(node) {
        return;
    }
    let rect = Rect::new(0.0, 0.0, bounds.rect.w, bounds.rect.h);
    let border = [bounds.border.top, bounds.border.right, bounds.border.bottom, bounds.border.left];
    let client = inset(rect, border);
    let content = inset(client, [bounds.padding.top, bounds.padding.right, bounds.padding.bottom, bounds.padding.left]);
    let visual = tree.visual(node);
    draft.authored_colors = authored_colors(visual);
    let radii = radius(visual, rect);
    let mut writer = Writer { draft, scene, assets, node, offset: Vec2::default(), clips: SmallVec::new() };

    if node == tree.root() && !options.transparent {
        writer.fill(
            Rect::new(0.0, 0.0, options.viewport.size.width, options.viewport.size.height),
            0.0,
            tree.theme().get(ColorToken::Background),
        );
    }
    for shadow in visual.shadow.resolve(tree.theme_at(node)).iter().rev() {
        let spread = shadow.spread_radius;
        let color = packed(shadow.color);
        let shadow_rect = Rect::new(rect.x + shadow.offset.0, rect.y + shadow.offset.1, rect.w, rect.h);
        let sigma = shadow.blur_radius * 0.5;
        let reach = (3.0 * sigma + spread.max(0.0)).max(0.0);
        let payload = ShadowPayload {
            rect: edges(shadow_rect),
            color,
            radius_and_sigma: pack_half2([maximum(radii), sigma]),
            spread: pack_half2([spread, 0.0]),
            ..ShadowPayload::default()
        };
        writer.emit(PrimKind::AnalyticShadow, 0, payload.into(), outset(shadow_rect, reach));
    }
    if let Some(ring) = visual.ring
        && ring.width > 0.0
        && ring.color.components[3] > 0.0
    {
        let extent = ring.width + ring.offset;
        let outer = outset(rect, extent);
        let radius = maximum(radii);
        writer.stroke(outer, if radius > 0.0 { radius + extent } else { 0.0 }, ring.width, ring.color);
    }
    if !super::effects::emit(&mut writer, tree, node, visual, rect, radii) {
        if let Some(gradient) = visual.gradient {
            writer.gradient(rect, maximum(radii), gradient);
        } else if let Some(color) = visual.background {
            let radius = maximum(radii);
            writer.draft.color_lanes[0] =
                writer.fill(rect, radius, color).map(|(page, lane)| DraftColor { page, lane, square: radius == 0.0 });
        }
    }
    writer.draft.color_lanes[1] =
        writer.stroke(rect, maximum(radii), maximum(border), visual.border).map(|(page, lane)| DraftColor { page, lane, square: false });

    if let Some(slot) = tree.image(node) {
        let sample = slot.image.sample();
        let (width, height) = (sample.frame().width, sample.frame().height);
        writer.texture(SceneTexture::Pixels(sample), slot.fit.place(Size::new(width as f32, height as f32), client), maximum(radii));
    } else if let Some(slot) = tree.media_source(node)
        && let Some(asset) = &slot.asset
    {
        if let MediaAsset::External(handle) = asset
            && handle.kind() == ExternalTextureKind::CoreVideo
        {
            // A preview producer replaces the resource in one stable scene slot.
            // Retired Core Video buffers stay leased only by their submitted frames.
            super::media::emit(&mut writer, handle, client, slot.fit, maximum(radii));
        } else {
            let texture = match asset {
                MediaAsset::Pixels(image) => Some(SceneTexture::Pixels(image.sample())),
                MediaAsset::External(handle) => Some(SceneTexture::External(handle.clone())),
                MediaAsset::BrowserUri(_) => None,
            };
            if let Some(texture) = texture
                && let Some((width, height)) = slot.natural_size()
            {
                writer.texture(texture, slot.fit.place(Size::new(width as f32, height as f32), client), maximum(radii));
            }
        }
    }

    if let Some(icon) = tree.icon(node) {
        crate::icon::each_shape(icon, content, |path, style, transform| writer.path(path, style, transform, visual.text));
    }
    if let Some(view) = tree.native(node).filter(|view| view.props.is_some()) {
        if view.slot == NativeSlot::Media {
            if let Some(frame) = tree.native_frame(node) {
                super::media::emit(&mut writer, frame, client, ObjectFit::Contain, maximum(radii));
            }
        } else if view.live {
            writer.emit(
                PrimKind::NativeCutout,
                0,
                CutoutPayload { rect: edges(rect), radii: pack_half4(radii), ..CutoutPayload::default() }.into(),
                rect,
            );
            writer.draft.cutout = true;
        } else {
            writer.fill(rect, maximum(radii), tree.theme_at(node).get(ColorToken::Surface));
        }
    }
    if let Some(ops) = tree.canvas(node) {
        writer.canvas(ops, content, tree, text, visual.text);
    }
    let text_band = text.gpu_band(tree, layout, node);
    writer.draft.text_band.clone_from(&text_band);
    text.emit_text(tree, node, options.window_active, text_band.as_ref(), &mut writer);
    writer.inline_attachments(tree, text, visual.text);
    writer.finish_paragraph(tree, content);
    super::spatial::reserve_scrollbars(&mut writer, tree, layout, options);
}

pub(super) struct Writer<'a> {
    pub draft: &'a mut BuildNode,
    scene: &'a GpuScene,
    assets: &'a mut PendingAssets,
    pub node: NodeId,
    offset: Vec2,
    clips: SmallVec<[Rect; 4]>,
}

impl Writer<'_> {
    pub(super) fn emit(&mut self, kind: PrimKind, flags: u32, payload: PrimPayload, bounds: Rect) -> Option<(usize, usize)> {
        let bounds = self.clips.last().map_or(bounds, |clip| bounds.intersect(clip));
        if bounds.is_empty() {
            return None;
        }
        let spatial_id = self.node.index();
        if self.draft.active_pages == 0 || self.draft.pages[self.draft.active_pages - 1].primitives.len() == PRIMS_PER_PAGE {
            self.new_page();
        }
        let index = self.draft.active_pages - 1;
        let page = &mut self.draft.pages[index];
        let lane = page.primitives.len();
        page.bounds = union(page.bounds, edges(bounds));
        page.primitives.push((PrimHeader::new(kind, flags, spatial_id, self.node.index()), payload));
        Some((index, lane))
    }

    pub(super) fn new_page(&mut self) {
        let spatial_id = self.node.index();
        let bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        if let Some(page) = self.draft.pages.get_mut(self.draft.active_pages) {
            page.spatial_id = spatial_id;
            page.bounds = bounds;
            page.primitives.clear();
        } else {
            self.draft.pages.push(NodePage { spatial_id, bounds, primitives: SmallVec::new() });
        }
        self.draft.active_pages += 1;
    }

    fn fill(&mut self, rect: Rect, radius: f32, color: Color) -> Option<(usize, usize)> {
        let color = packed(color);
        if color >> 24 == 0 {
            return None;
        }
        let (kind, payload) = if radius == 0.0 && color >> 24 == 255 {
            (PrimKind::SolidOpaque, SolidPayload { rect: edges(rect), color, ..SolidPayload::default() }.into())
        } else {
            (
                PrimKind::RoundedQuad,
                QuadPayload { rect: edges(rect), color, radius_and_border: pack_half2([radius, 0.0]), ..QuadPayload::default() }.into(),
            )
        };
        self.emit(kind, 0, payload, rect)
    }

    fn stroke(&mut self, rect: Rect, radius: f32, border: f32, color: Color) -> Option<(usize, usize)> {
        let color = packed(color);
        if border > 0.0 && color >> 24 != 0 {
            let payload =
                QuadPayload { rect: edges(rect), color, radius_and_border: pack_half2([radius, border]), ..QuadPayload::default() };
            self.emit(PrimKind::RoundedQuad, 0, payload.into(), rect)
        } else {
            None
        }
    }

    fn gradient(&mut self, rect: Rect, radius: f32, gradient: Gradient) {
        let stop = |fraction: f32| (fraction.clamp(0.0, 1.0) * GRADIENT_STOP_MASK as f32).round() as u32;
        let flags =
            PRIM_LINEAR_GRADIENT | (stop(gradient.from.1) << GRADIENT_STOP_START_SHIFT) | (stop(gradient.to.1) << GRADIENT_STOP_END_SHIFT);
        let payload = QuadPayload {
            rect: edges(rect),
            color: packed(gradient.from.0),
            texture: packed(gradient.to.0),
            radius_and_border: pack_half2([radius, 0.0]),
            effect: pack_half2([gradient.angle, 0.0]),
        };
        self.emit(PrimKind::RoundedQuad, flags, payload.into(), rect);
    }

    fn texture(&mut self, asset: SceneTexture, rect: Rect, radius: f32) {
        if !rect.is_empty() {
            let texture = self.assets.texture(self.scene, asset);
            let payload =
                QuadPayload { rect: edges(rect), color: u32::MAX, texture, radius_and_border: pack_half2([radius, 0.0]), effect: 0 };
            self.emit(PrimKind::RoundedQuad, 0, payload.into(), rect);
        }
    }

    fn canvas(&mut self, ops: &[CanvasOp], content: Rect, tree: &Tree, text: &mut TextEngine, color: Color) {
        let offset = Vec2::new(content.x, content.y);
        self.offset = offset;
        for op in ops {
            match op {
                CanvasOp::Path { path, style, fill, transform } => {
                    let color = match fill {
                        Fill::Solid(color) => *color,
                        Fill::Linear(gradient) => gradient.from.color,
                    }
                    .resolve(tree.theme_at(self.node))
                    .0;
                    self.path(path, style, *transform, color);
                }
                CanvasOp::Image { image, rect } => self.texture(SceneTexture::Pixels(image.sample()), translated(*rect, offset), 0.0),
                CanvasOp::Text(canvas) => {
                    let color = canvas.color.map_or(color, |color| color.resolve(tree.theme_at(self.node)).0);
                    text.emit_canvas_text(self.node, canvas, tree.text_style(self.node), color, self);
                }
                CanvasOp::PushClip { rect, .. } => self.push_clip(*rect, [true; 2]),
                CanvasOp::PopClip => self.pop_clip(),
            }
        }
        self.clips.clear();
        self.offset = Vec2::default();
    }

    fn inline_attachments(&mut self, tree: &Tree, text: &mut TextEngine, color: Color) {
        let Some(attachments) = tree
            .text(self.node)
            .map(|text| text.attachments.as_slice())
            .or_else(|| tree.editor(self.node).map(|editor| editor.attachments()))
        else {
            return;
        };
        if attachments.is_empty() {
            return;
        }
        let attachments_to_place = text.attachments(self.node, self.draft.text_band.as_ref());
        let clip = attachments_to_place.clip;
        let positions = attachments_to_place.positions;
        if let Some((rect, axes)) = clip {
            self.push_clip(rect, axes);
        }
        for (index, rect) in positions {
            let Some(attachment) = attachments.get(index) else { continue };
            use octara_model::text::InlineContent;
            match &attachment.content {
                InlineContent::Image { image, fit, radius } => {
                    let sample = image.sample();
                    let size = Size::new(sample.frame().width as f32, sample.frame().height as f32);
                    self.texture(SceneTexture::Pixels(sample), fit.place(size, rect), *radius);
                }
                InlineContent::ImageSource { fit, radius, .. } => {
                    let Some(slot) = tree.inline_media_source(self.node, index) else { continue };
                    let Some((width, height)) = slot.natural_size() else { continue };
                    let texture = match &slot.asset {
                        Some(MediaAsset::Pixels(image)) => SceneTexture::Pixels(image.sample()),
                        Some(MediaAsset::External(handle)) => SceneTexture::External(handle.clone()),
                        _ => continue,
                    };
                    self.texture(texture, fit.place(Size::new(width as f32, height as f32), rect), *radius);
                }
                InlineContent::Icon { icon, color: authored } => {
                    let color = authored.map_or(color, |color| color.resolve(tree.theme_at(self.node)).0);
                    crate::icon::each_shape(icon, rect, |path, style, transform| self.path(path, style, transform, color));
                }
                InlineContent::Vector { ops } => self.canvas(ops, rect, tree, text, color),
                InlineContent::Spacer { .. } | InlineContent::Pill(_) => {}
            }
        }
        if clip.is_some() {
            self.pop_clip();
        }
    }
    fn finish_paragraph(&mut self, tree: &Tree, content: Rect) {
        let Some(first) = self.draft.words.first() else { return };
        let start = [content.x, first.span.origin[1]];
        let style = tree.text_style(self.node);
        let alignment = match style.align {
            octara_model::text::TextAlign::Center => PARAGRAPH_CENTER,
            octara_model::text::TextAlign::End | octara_model::text::TextAlign::Right => PARAGRAPH_END,
            octara_model::text::TextAlign::Justify => PARAGRAPH_JUSTIFY,
            _ => PARAGRAPH_START,
        };
        let reflow = self.draft.text_band.is_none()
            && tree.text(self.node).is_some_and(|text| text.text.is_ascii() && text.runs.is_empty() && text.attachments.is_empty())
            && style.wrap == octara_model::text::Wrap::Words;
        self.draft.paragraph = Some(ParagraphDesc {
            flags: if reflow { PARAGRAPH_REFLOW } else { 0 },
            max_width_px: content.w,
            line_height_px: style.line_height.max(1.0),
            alignment,
            origin: start,
            reveal_track_id: NO_TRACK,
            ..ParagraphDesc::default()
        });
        let text = tree.text(self.node).map(|text| text.text.as_ref());
        let words = &mut self.draft.words;
        for index in 0..words.len() {
            let next = words.get(index + 1).map(|word| word.span);
            let prior = index.checked_sub(1).map(|index| words[index].span);
            let span = &mut words[index].span;
            if let Some(next) = next {
                if span.origin[1] == next.origin[1] && next.origin[0] >= span.origin[0] {
                    span.advance_px = next.origin[0] - span.origin[0];
                } else if text.and_then(|text| text.as_bytes().get(span.source_end as usize)).is_some_and(|&byte| byte == b'\n') {
                    span.flags |= WORD_MANDATORY_BREAK;
                }
            }
            let whitespace = |lo: u32, hi: u32| {
                text.and_then(|text| text.as_bytes().get(lo as usize..hi as usize))
                    .is_some_and(|part| part.iter().any(u8::is_ascii_whitespace))
            };
            if let Some(prior) = prior
                && span.origin[1] == prior.origin[1]
                && !whitespace(prior.source_end, span.source_end)
            {
                span.flags |= WORD_CONTINUATION;
            }
            if let Some(prior) = prior
                && whitespace(prior.source_end, span.source_end)
            {
                span.trailing_ws_px = span.advance_px;
                span.advance_px = 0.0;
            }
        }
    }
}

impl TextSink for Writer<'_> {
    fn push_clip(&mut self, rect: Rect, axes: [bool; 2]) {
        let mut rect = translated(rect, self.offset);
        let extent = 1.0e8;
        if !axes[0] {
            rect.x = -extent;
            rect.w = 2.0 * extent;
        }
        if !axes[1] {
            rect.y = -extent;
            rect.h = 2.0 * extent;
        }
        let clip = self.clips.last().map_or(rect, |clip| clip.intersect(&rect));
        self.clips.push(clip);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn box_fill(&mut self, rect: Rect, radii: [f32; 4], fill: Option<Color>, border: Option<Color>) {
        let rect = translated(rect, self.offset);
        let radius = maximum(radii);
        if let Some(fill) = fill {
            self.fill(rect, radius, fill);
        }
        if let Some(border) = border {
            self.stroke(rect, radius, 1.0, border);
        }
    }

    fn path(&mut self, path: &Path, style: &PathStyle, transform: Transform, color: Color) {
        let transform = transform.then(&Transform::translate(self.offset.x, self.offset.y));
        let Some(range) = self.assets.curves.add_path(path, style, transform) else { return };
        let payload = CurvePayload {
            rect: range.bounds,
            color: packed(color),
            first_band: self.scene.curves.bands.len() as u32 + range.first_band,
            band_count: range.band_count,
            flags: range.flags,
        };
        self.emit(PrimKind::AnalyticCurve, 0, payload.into(), from_edges(range.bounds));
    }

    fn glyphs(&mut self, run: GlyphRun) {
        let font_id = self.assets.font(self.scene, &run);
        for (glyph, color) in run.placed_colored() {
            let x = glyph.x + self.offset.x;
            let y = glyph.y + self.offset.y;
            if self.draft.text_band.as_ref().is_some_and(|band| !band.contains_glyph(Point::new(x, y), run.size)) {
                continue;
            }
            let rect = Rect::new(x, y, run.size, run.size);
            let payload = GlyphPayload { rect: edges(rect), color: packed(color), font_id, glyph_id: glyph.id, font_size: run.size };
            if let Some((page, lane)) =
                self.emit(PrimKind::GlyphPrim, 0, payload.into(), Rect::new(x, y - run.size, run.size, 2.0 * run.size))
            {
                self.draft.words.push(DraftWord {
                    page,
                    lane,
                    span: WordSpan {
                        glyph_count: 1,
                        advance_px: run.size,
                        source_end: glyph.source_end as u32,
                        origin: [x, y],
                        ..WordSpan::default()
                    },
                });
            }
        }
    }

    fn selection(&mut self, range: Option<Range<usize>>, color: Color, line_count: usize) {
        if line_count == 0 {
            return;
        }
        let reserved = line_count;
        let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
        let placeholder = QuadPayload { rect: edges(rect), ..QuadPayload::default() };
        let first = self.emit(PrimKind::RoundedQuad, 0, placeholder.into(), rect);
        if let Some((page, lane)) = first {
            for _ in 1..reserved {
                self.emit(PrimKind::RoundedQuad, 0, placeholder.into(), rect);
            }
            self.draft.selection = Some(DraftSelection { range, color: packed(color), page, lane, capacity: reserved });
        }
    }
}

pub(crate) fn radius(visual: Visual, rect: Rect) -> [f32; 4] {
    rect.corner_radii(visual.radius)
}

pub(super) fn authored_colors(visual: Visual) -> [u32; 2] {
    [visual.background.map_or(0, packed), packed(visual.border)]
}

pub(super) fn packed(color: Color) -> u32 {
    u32::from_le_bytes(color.to_rgba8().to_u8_array())
}

pub(super) fn edges(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.right(), rect.bottom()]
}

pub(super) fn from_edges([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn maximum(values: [f32; 4]) -> f32 {
    values.into_iter().fold(0.0, f32::max)
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn translated(rect: Rect, offset: Vec2) -> Rect {
    Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
}

fn inset(rect: Rect, [top, right, bottom, left]: [f32; 4]) -> Rect {
    Rect::new(rect.x + left, rect.y + top, (rect.w - left - right).max(0.0), (rect.h - top - bottom).max(0.0))
}

fn outset(rect: Rect, margin: f32) -> Rect {
    Rect::new(rect.x - margin, rect.y - margin, rect.w + 2.0 * margin, rect.h + 2.0 * margin)
}

pub(super) fn page_matches(scene: &GpuScene, id: PageId, page: &NodePage) -> bool {
    let desc = scene.page_descs()[id.index() as usize];
    if desc.primitive_count() != page.primitives.len() || desc.local_bounds != page.bounds || desc.spatial_id != page.spatial_id {
        return false;
    }
    let segment = scene.segment(desc.segment_index()).expect("active page segment");
    let base = desc.page_in_segment as usize * PRIMS_PER_PAGE;
    page.primitives.iter().enumerate().all(|(lane, (header, payload))| {
        let old = segment.headers()[base + lane];
        old == PrimHeader { payload_slot: lane as u32, ..*header }
            && segment.payloads()[desc.payload_page_slot as usize * PRIMS_PER_PAGE + lane] == *payload
    })
}
