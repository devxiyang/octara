//! Local item compilation and per-element sampling.

use super::chunk::{Scope, pop_clip, push_clip, retained_chunk, union};
use super::compiler::Compile;
use super::storage::PaintStorage;
use super::tracks::caret_visible;
use crate::icon::paint_icon;
use crate::motion::NodeMotion;
use crate::text::PaintKey;
use octara_model::geometry::{LayoutBox, Point, Rect, Size, Vec2};
use octara_model::image::{ExternalTextureHandle, MediaAsset, ObjectFit};
use octara_model::motion::TextRevealTrack;
use octara_model::native::NativeSlot;
use octara_model::paint::{
    CanvasOp, ChunkRef, ExternalTexturePaint, Image, ImagePaint, Item, Part, PathPaint, Quad, Sample, ScrollPlacements, Transform,
    TransitionPaint,
};
use octara_model::style::{Display, Transform3D, Visual};
use octara_model::text::{InlineAttachment, InlineContent};
use octara_model::theme::{Color, ColorScheme, ColorToken, Fill, Gradient};
use octara_tree::{NodeId, Tree};
use smallvec::SmallVec;
use std::sync::Arc;

mod decoration;
mod element;
pub(super) use decoration::Decoration;
use decoration::ring_rect;

#[derive(PartialEq)]
pub(super) struct DrawKey {
    rev: u32,
    theme: u64,
    visual: Visual,
    material_scheme: Option<ColorScheme>,
    layout: LayoutBox,
    text: Option<PaintKey>,
    window_active: bool,
    pub(super) images: ImageVersions,
    native_snapshot: Option<u64>,
}

pub(super) type ImageVersions = SmallVec<[(u64, u64); 2]>;
pub(super) type ImageSamples = SmallVec<[Sample; 2]>;

pub(super) struct Drawing {
    key: DrawKey,
    decoration: Arc<Decoration>,
    items: Arc<[Item]>,
    content_start: usize,
    scrolling_text: Option<ScrollDrawing>,
}

#[derive(Default)]
pub(super) struct DrawingCache {
    pub(super) settled: Option<Arc<Drawing>>,
    pub(super) completed: Option<Arc<Drawing>>,
}

impl DrawingCache {
    pub(super) fn get(&self, key: &DrawKey) -> Option<Arc<Drawing>> {
        self.drawings().find(|drawing| drawing.key == *key).cloned()
    }

    fn drawings(&self) -> impl Iterator<Item = &Arc<Drawing>> {
        self.settled.iter().chain(&self.completed)
    }
}

#[derive(Debug)]
pub(super) struct Element {
    pub source: NodeId,
    pub visual: Visual,
    pub bounds: Rect,
    child_clip: Option<(Rect, [bool; 2])>,
    pub scroll: bool,
    pub scope: Scope,
    pub overlay_root: bool,
    decoration: Arc<Decoration>,
    pub own: Arc<[Item]>,
    pub(super) settled_own: Option<ChunkRef>,
    pub content_start: usize,
    scrolling_text: Option<ScrollDrawing>,
    pub motion: Option<Arc<NodeMotion>>,
    pub reveal: Option<TextRevealTrack>,
    pub reveal_tint: Option<Color>,
    pub transition: Option<TransitionPaint>,
    pub caret: Option<(Item, f64)>,
}

#[derive(Clone, Debug)]
struct ScrollDrawing {
    clip: Rect,
    items: Arc<[Item]>,
}

impl Compile<'_> {
    pub(super) fn geometry(&self, node: NodeId) -> Option<(Rect, LayoutBox)> {
        if !self.tree.is_live(node) || self.tree.layout_style_ref(node).display == Display::None {
            return None;
        }
        let bounds = self.layout.scene_bounds(node)?;
        let layout = self.layout.geometry(node)?;
        let local = LayoutBox { rect: Rect::new(0.0, 0.0, bounds.w, bounds.h), ..layout };
        Some((bounds, local))
    }

    pub(super) fn draw_key(&self, node: NodeId, visual: Visual, local: LayoutBox, images: &[Sample]) -> DrawKey {
        DrawKey {
            rev: self.tree.node(node).expect("shown paint node").paint_rev,
            theme: self.tree.theme_revision_at(node),
            visual,
            material_scheme: visual
                .material
                .filter(|_| !self.tree.reduced_transparency() && self.tree.paint(node).is_none_or(|slot| slot.custom.is_none()))
                .map(|_| self.tree.theme_at(node).scheme),
            layout: local,
            text: self.text.paint_key(node),
            window_active: self.options.window_active,
            images: images.iter().map(|sample| (sample.source().id(), sample.frame().version)).collect(),
            native_snapshot: self.options.native_snapshots.get(node).map(|image| image.source().id()),
        }
    }

    pub(super) fn drawing(&mut self, node: NodeId, key: DrawKey, samples: ImageSamples) -> Drawing {
        let decoration = Decoration::new(self.tree, node, &key, self.owner.cache.get(node));
        let decoration = self.owner.storage.decorations.store(decoration);
        let mut scratch = std::mem::take(&mut self.owner.storage.item_scratch);
        decoration.append_items(key.layout.rect, key.visual, &mut scratch);
        let content_start = scratch.len();
        let scrolling_text = self.content(node, key.layout, key.visual, samples.into_iter(), &mut scratch).map(|(start, clip)| {
            let items = self.owner.storage.items.store_slice(scratch.drain(start..));
            ScrollDrawing { clip, items }
        });
        let items = self.owner.storage.items.store_slice(scratch.drain(..));
        self.owner.storage.item_scratch = scratch;
        Drawing { key, decoration, items, content_start, scrolling_text }
    }

    pub(super) fn element(
        &self,
        node: NodeId,
        bounds: Rect,
        visual: Visual,
        drawing: &Drawing,
        motion: Option<Arc<NodeMotion>>,
    ) -> Element {
        let transition = self.tree.paint(node).and_then(|slot| slot.transition.as_ref()).map(|binding| TransitionPaint {
            source: node,
            mount: binding.mount.clone(),
            run: binding.mount.clone(),
            revision: binding.key,
            program: binding.program.clone(),
            progress: 1.0,
            opacity: visual.opacity,
        });
        let caret = self.owner.blink.filter(|(focus, _, _)| *focus == node).and_then(|(_, _, start)| {
            let local = self.text.local_caret(node)?;
            let rect = Rect::new(bounds.x + local.x, bounds.y + local.y, local.w, local.h);
            Some((Item::Quad(solid(node, rect, visual.text)), start))
        });
        // Layout resolves overflow and paint containment into a single clip in client coordinates.
        let axes = self.layout.clip_axes(node);
        let child_clip = self
            .layout
            .local_client(node)
            .filter(|_| axes != [false; 2])
            .map(|client| (Rect::new(bounds.x + client.x, bounds.y + client.y, client.w, client.h), axes));
        Element {
            source: node,
            bounds,
            child_clip,
            scroll: self.layout.scroll_range(node).is_some(),
            scope: Scope { clip: self.layout.clip_ancestor(node), scroll: self.layout.scroll_ancestor(node) },
            overlay_root: node == self.tree.overlay_root(),
            visual,
            decoration: drawing.decoration.clone(),
            own: drawing.items.clone(),
            settled_own: None,
            content_start: drawing.content_start,
            scrolling_text: drawing.scrolling_text.clone(),
            motion,
            reveal: None,
            reveal_tint: None,
            transition,
            caret,
        }
    }

    fn content(
        &mut self,
        node: NodeId,
        layout: LayoutBox,
        visual: Visual,
        mut images: impl Iterator<Item = Sample>,
        out: &mut Vec<Item>,
    ) -> Option<(usize, Rect)> {
        let rect = layout.rect;
        let content = inset(
            rect,
            [
                layout.border.top + layout.padding.top,
                layout.border.right + layout.padding.right,
                layout.border.bottom + layout.padding.bottom,
                layout.border.left + layout.padding.left,
            ],
        );

        let inner = inset(rect, [layout.border.top, layout.border.right, layout.border.bottom, layout.border.left]);
        if let Some(slot) = self.tree.media_source(node)
            && let Some(MediaAsset::External(texture)) = &slot.asset
        {
            out.extend(fit_external(node, texture, slot.fit, inner, radius(visual, inner)));
        }
        let image_fit = self.tree.image(node).map(|slot| (slot.fit, None)).or_else(|| {
            let slot = self.tree.media_source(node)?;
            matches!(slot.asset, Some(MediaAsset::Pixels(_))).then(|| (slot.fit, slot.natural_size()))
        });
        if let Some((fit, natural_size)) = image_fit {
            let sample = images.next().expect("mounted image sample");
            let (width, height) = natural_size.unwrap_or((sample.frame().width, sample.frame().height));
            let fit = fit.place(Size::new(width as f32, height as f32), inner);
            if !fit.is_empty() {
                out.push(Item::Image(ImagePaint {
                    source: node,
                    image: sample,
                    rect: fit,
                    bounds: inner,
                    radius: radius(visual, inner),
                    opacity: 1.0,
                }));
            }
        }

        if let Some(icon) = self.tree.icon(node) {
            paint_icon(node, icon, content, visual.text, out);
        }

        if let Some(native) = self.tree.native(node)
            && native.props.is_some()
        {
            if !native.live {
                out.push(Item::Quad(solid(node, rect, self.tree.theme_at(node).get(ColorToken::Surface))));
            }
            if let Some(image) = self.options.native_snapshots.get(node) {
                out.push(Item::Image(ImagePaint {
                    source: node,
                    image: image.clone(),
                    rect,
                    bounds: rect,
                    radius: radius(visual, rect),
                    opacity: 1.0,
                }));
            } else {
                out.push(Item::Native {
                    source: node,
                    rect,
                    radius: radius(visual, rect),
                    slot: native.slot,
                    cut: native.live && native.slot == NativeSlot::Underlay,
                });
            }
        }
        if let Some(ops) = self.tree.canvas(node) {
            self.canvas(node, ops, content, visual, &mut images, out);
        }
        let scrolling_text = self.text.scroll_clip(node).map(|clip| (out.len(), clip));
        self.text.append_items(self.tree, node, self.options.window_active, out);
        if !node_attachments(self.tree, node).is_empty() {
            self.inline_attachments(node, visual, images, out);
        }
        scrolling_text
    }

    fn inline_attachments(&mut self, node: NodeId, visual: Visual, mut images: impl Iterator<Item = Sample>, out: &mut Vec<Item>) {
        let (clip, mut positions) = self.text.attachments(node);
        if positions.is_empty() {
            return;
        }
        positions.sort_unstable_by_key(|&(index, _)| index);
        let mut positions = positions.into_iter().peekable();
        let clipped = clip.is_some();
        out.extend(clip);
        for (index, attachment) in node_attachments(self.tree, node).iter().enumerate() {
            let mut samples = images.by_ref().take(attachment_images(self.tree, node, index, attachment).count());
            if positions.peek().is_some_and(|position| position.0 == index) {
                let (_, rect) = positions.next().expect("positioned inline object");
                match &attachment.content {
                    InlineContent::Spacer { .. } | InlineContent::Pill(_) => {}
                    InlineContent::Image { fit, radius, .. } | InlineContent::ImageSource { fit, radius, .. } => {
                        let radii = [radius.max(0.0); 4];
                        if let Some(MediaAsset::External(texture)) =
                            self.tree.inline_media_source(node, index).and_then(|slot| slot.asset.as_ref())
                        {
                            out.extend(fit_external(node, texture, *fit, rect, radii));
                            continue;
                        }
                        let Some(image) = samples.next() else { continue };
                        let size = Size::new(image.frame().width as f32, image.frame().height as f32);
                        let placed = fit.place(size, rect);
                        if !placed.is_empty() {
                            out.push(Item::Image(ImagePaint {
                                source: node,
                                image,
                                rect: placed,
                                bounds: rect,
                                radius: radii,
                                opacity: 1.0,
                            }));
                        }
                    }
                    InlineContent::Icon { icon, color } => {
                        let color = color.map_or(visual.text, |color| color.resolve(self.tree.theme_at(node)).0);
                        paint_icon(node, icon, rect, color, out);
                    }
                    InlineContent::Vector { ops } => self.canvas(node, ops, rect, visual, &mut samples, out),
                }
            }
            samples.for_each(drop);
        }
        if clipped {
            out.push(Item::PopClip);
        }
    }

    fn canvas(
        &mut self,
        node: NodeId,
        ops: &[CanvasOp],
        content: Rect,
        visual: Visual,
        mut images: impl Iterator<Item = Sample>,
        out: &mut Vec<Item>,
    ) {
        let origin = Transform::translate(content.x, content.y);
        let place = |rect: Rect| Rect::new(rect.x + content.x, rect.y + content.y, rect.w, rect.h);
        let color = |value: octara_model::theme::ColorValue| value.resolve(self.tree.theme_at(node)).0;
        out.push(Item::PushClip { source: node, rect: content, radius: [0.0; 4] });
        for op in ops {
            match op {
                CanvasOp::Path { path, style, fill, transform } => {
                    let (color, gradient) = match *fill {
                        Fill::Solid(value) => (color(value), None),
                        Fill::Linear(value) => (
                            Color::TRANSPARENT,
                            Some(Gradient {
                                angle: value.angle,
                                from: (color(value.from.color), value.from.percentage),
                                to: (color(value.to.color), value.to.percentage),
                            }),
                        ),
                    };
                    let transform = transform.then(&origin);
                    let bounds = path.bounds().map_or(content, |bounds| transform_bounds(transform, bounds));
                    out.push(Item::Path(PathPaint {
                        source: node,
                        path: path.clone(),
                        style: style.clone(),
                        color,
                        gradient,
                        transform,
                        bounds,
                    }));
                }
                CanvasOp::Image { rect, .. } => {
                    let rect = place(*rect);
                    out.push(Item::Image(ImagePaint {
                        source: node,
                        image: images.next().expect("canvas image sample"),
                        rect,
                        bounds: rect,
                        radius: [0.0; 4],
                        opacity: 1.0,
                    }));
                }
                CanvasOp::Text(text) => {
                    let text_color = text.color.map_or(visual.text, color);
                    for mut item in self.text.canvas_items(node, text, self.tree.text_style(node), text_color) {
                        item.translate(content.x, content.y);
                        out.push(item);
                    }
                }
                CanvasOp::PushClip { rect, radius } => out.push(Item::PushClip { source: node, rect: place(*rect), radius: [*radius; 4] }),
                CanvasOp::PopClip => out.push(Item::PopClip),
            }
        }
        out.push(Item::PopClip);
    }
}

fn fit_external(source: NodeId, texture: &ExternalTextureHandle, fit: ObjectFit, bounds: Rect, radius: [f32; 4]) -> Option<Item> {
    let (width, height) = texture.size();
    let rect = fit.place(Size::new(width as f32, height as f32), bounds);
    if rect.is_empty() {
        return None;
    }
    Some(Item::ExternalTexture(ExternalTexturePaint { source, texture: texture.clone(), rect, bounds, radius, opacity: 1.0 }))
}

fn node_images(tree: &Tree, node: NodeId) -> impl Iterator<Item = &Image> {
    tree.image(node)
        .map(|slot| &slot.image)
        .into_iter()
        .chain(tree.media_source(node).and_then(|slot| match slot.asset.as_ref()? {
            MediaAsset::Pixels(image) => Some(image),
            MediaAsset::BrowserUri(_) | MediaAsset::External(_) => None,
        }))
        .chain(canvas_images(tree.canvas(node).unwrap_or_default()))
        .chain(
            node_attachments(tree, node)
                .iter()
                .enumerate()
                .flat_map(move |(index, attachment)| attachment_images(tree, node, index, attachment)),
        )
}

fn node_attachments(tree: &Tree, node: NodeId) -> &[InlineAttachment] {
    tree.text(node).map_or_else(|| tree.editor(node).map_or(&[][..], |editor| editor.attachments()), |text| &text.attachments)
}

fn canvas_images(ops: &[CanvasOp]) -> impl Iterator<Item = &Image> {
    ops.iter().filter_map(|op| match op {
        CanvasOp::Image { image, .. } => Some(image),
        _ => None,
    })
}

fn attachment_images<'a>(tree: &'a Tree, node: NodeId, index: usize, attachment: &'a InlineAttachment) -> impl Iterator<Item = &'a Image> {
    let (image, ops) = match &attachment.content {
        InlineContent::Image { image, .. } => (Some(image), &[][..]),
        InlineContent::ImageSource { .. } => {
            let image = tree.inline_media_source(node, index).and_then(|slot| match slot.asset.as_ref()? {
                MediaAsset::Pixels(image) => Some(image),
                MediaAsset::BrowserUri(_) | MediaAsset::External(_) => None,
            });
            (image, &[][..])
        }
        InlineContent::Vector { ops } => (None, ops.as_ref()),
        _ => (None, &[][..]),
    };
    image.into_iter().chain(canvas_images(ops))
}

pub(super) fn image_samples(tree: &Tree, node: NodeId) -> ImageSamples {
    node_images(tree, node).map(Image::sample).collect()
}

pub(super) fn image_versions(tree: &Tree, node: NodeId) -> ImageVersions {
    node_images(tree, node).map(|image| (image.id(), image.frame().version)).collect()
}

fn solid(source: NodeId, rect: Rect, color: Color) -> Quad {
    Quad { source, rect, radius: [0.0; 4], fill: Some(color), gradient: None, border: [0.0; 4], border_color: Color::TRANSPARENT }
}

fn inset(rect: Rect, [top, right, bottom, left]: [f32; 4]) -> Rect {
    Rect::new(rect.x + left, rect.y + top, (rect.w - left - right).max(0.0), (rect.h - top - bottom).max(0.0))
}

pub(crate) fn radius(visual: Visual, rect: Rect) -> [f32; 4] {
    rect.corner_radii(visual.radius)
}

fn transform_bounds(transform: Transform, rect: Rect) -> Rect {
    let points = [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y),
        Point::new(rect.x, rect.bottom()),
        Point::new(rect.right(), rect.bottom()),
    ]
    .map(|point| transform.apply(point));
    let x = points.iter().map(|point| point.x).fold(f32::INFINITY, f32::min);
    let y = points.iter().map(|point| point.y).fold(f32::INFINITY, f32::min);
    let right = points.iter().map(|point| point.x).fold(f32::NEG_INFINITY, f32::max);
    let bottom = points.iter().map(|point| point.y).fold(f32::NEG_INFINITY, f32::max);
    Rect::new(x, y, right - x, bottom - y)
}
