//! Write ordered direct frame records from immutable logical geometry.
use super::SampledFrame;
use super::geometry::{NodeGeometry, edges, rect_bounds, union};
use super::glyph::PixelGrid;
use super::observation::{DrawObservation, DrawRole, Observer};
use super::paint::{LocalClip, PaintOp, conservative_glyph_bounds, shadow_bounds};
use super::retire::ExitPaint;
use crate::text::TextBand;
use octara_core::model::geometry::{Point, Rect};
use octara_core::model::identity::EntityMap;
use octara_core::model::theme::{Color, ColorToken, Gradient};
use octara_render::frame::abi::pack_color as pack;
use octara_render::frame::abi::*;
use octara_render::frame::assets::{AssetError, AssetResolver, CurveBinding, GlyphBinding, GlyphRequest};
use octara_render::frame::ops::{CustomPassBinding, PassOp};
use octara_render::frame::writer::{FrameError, FrameWriter, MAX_GROUP_DEPTH};
use smallvec::SmallVec;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmitError {
    Frame(FrameError),
    Asset(AssetError),
}

impl std::fmt::Display for EmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Frame(error) => error.fmt(f),
            Self::Asset(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for EmitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Frame(error) => Some(error),
            Self::Asset(error) => Some(error),
        }
    }
}

impl From<FrameError> for EmitError {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

impl From<AssetError> for EmitError {
    fn from(error: AssetError) -> Self {
        Self::Asset(error)
    }
}

pub(super) fn frame<'a>(
    sample: &SampledFrame<'_>,
    writer: &'a mut dyn FrameWriter,
    resolver: &'a mut dyn AssetResolver,
    observe: Option<&'a mut dyn FnMut(DrawObservation)>,
) -> Result<(), EmitError> {
    let observer = observe.map(|observe| Observer::new(observe, sample.geometry.viewport));
    let prefs = sample.tree.system_preferences();
    let contrast = if prefs.font_contrast.is_finite() { prefs.font_contrast.clamp(0.0, 2.0) } else { 1.0 };
    let contrast =
        if prefs.high_contrast && (0.0..1.4).contains(&contrast) && contrast != 0.0 { (contrast + 0.2).min(1.4) } else { contrast };
    writer.set_text_contrast(contrast)?;
    let mut emitter = Emitter { writer, resolver, observer, span: None, scale: sample.viewport.scale, hinting: prefs.font_hinting };
    if let Some(background) = sample.background.filter(|_| !sample.geometry.viewport.is_empty()) {
        let transform = emitter.writer.push_transform(Transform2D::IDENTITY)?;
        emitter.draw(sample.geometry.viewport, CLIP_ROOT, transform, pack(background), DrawPayload::Quad(QuadDraw::default()))?;
    }

    // Allocate the owner transforms before the first use of any clip chain.
    let mut clip_transforms = EntityMap::new();
    let mut clip_ids = Vec::with_capacity(sample.geometry.clips.len());
    for clip in &sample.geometry.clips {
        let (node, geometry) = (clip.transform, &sample.geometry.nodes[clip.transform]);
        let transform_id = if let Some(&id) = clip_transforms.get(node) {
            id
        } else {
            let id = emitter.writer.push_transform(geometry.transform)?;
            clip_transforms.insert(node, id);
            id
        };
        let parent_id = resolve_clip(clip.parent, &clip_ids);
        let shape_id = emitter.writer.push_clip_shape(clip.shape())?;
        let id = emitter.writer.push_clip_node(ClipNode { parent_id, shape_id, transform_id, flags: clip.flags() })?;
        clip_ids.push(id);
    }

    let group_bounds = group_bounds(sample);
    let mut exits: Vec<_> = sample.retirement.active().collect();
    exits.sort_unstable_by_key(|exit| exit.order);
    let mut ordered_exits = EntityMap::<SmallVec<[&ExitPaint; 2]>>::new();
    let mut trailing_exits = SmallVec::<[&ExitPaint; 4]>::new();
    for exit in exits {
        if let Some(before) = exit.before.filter(|&node| sample.geometry.nodes.contains_key(node)) {
            ordered_exits.entry(before).expect("valid painter at retirement").or_default().push(exit);
        } else {
            trailing_exits.push(exit);
        }
    }
    let mut groups = SmallVec::<[GroupState; 8]>::new();
    for &(node, leaving) in &sample.geometry.order {
        let geometry = &sample.geometry.nodes[node];
        let inherited = groups.last().copied().unwrap_or(GroupState { depth: 0, alpha: 1.0, outer_alpha: 1.0, isolated: false });
        if leaving {
            let state = groups.pop().expect("sampled painter-order exit has an entry");
            if geometry.total_opacity > 0.0 {
                let color = ColorToken::TextSubtle.alpha(0.55).resolve(sample.tree.theme_at(node)).0;
                let transform = Transform2D { opacity: state.alpha, ..geometry.transform };
                for bar in geometry.bars.into_iter().flatten().filter(|bar| bar.alpha > 0.0) {
                    if let Some(observer) = &mut emitter.observer {
                        observer.node(node, geometry.total_opacity);
                        observer.paint(DrawRole::Scrollbar(bar.key.axis), transform.m, geometry.child_clip_bounds);
                    }
                    let id = emitter.writer.push_transform(transform)?;
                    let radii = [bar.thumb.w.min(bar.thumb.h) * 0.5; 4];
                    emitter.draw(
                        bar.thumb,
                        resolve_clip(geometry.child_clip, &clip_ids),
                        id,
                        pack(color.multiply_alpha(bar.alpha * if bar.engaged { 0.8 / 0.55 } else { 1.0 })),
                        DrawPayload::Quad(QuadDraw { radii, ..QuadDraw::default() }),
                    )?;
                }
            }
            if state.isolated {
                emitter.pass(PassOp::EndGroup)?;
            }
            continue;
        }
        if let Some(exits) = ordered_exits.remove(node) {
            for exit in exits {
                emitter.exit(exit, sample.stamp.sampled_at, inherited.outer_alpha, inherited.depth)?;
            }
        }
        let leaf = &sample.leaves[node];
        let clip = resolve_clip(geometry.clip, &clip_ids);
        let child_clip = resolve_clip(geometry.child_clip, &clip_ids);
        let opacity = geometry.opacity * inherited.alpha;
        let group_bounds = group_bounds
            .get(node)
            .copied()
            .filter(|_| sample.tree.children(node).len() + leaf.ops.len() > 1 && opacity < 1.0 && inherited.depth < MAX_GROUP_DEPTH);
        if let Some(bounds) = group_bounds {
            emitter.pass(PassOp::BeginGroup { rect: edges(bounds), opacity, clip_chain_id: clip, target_format: 0, flags: 0 })?;
        }
        let isolated = group_bounds.is_some();
        let own_alpha = if isolated { 1.0 } else { opacity };
        groups.push(GroupState {
            depth: inherited.depth + u32::from(isolated),
            alpha: own_alpha,
            outer_alpha: inherited.outer_alpha * if isolated { opacity } else { 1.0 },
            isolated,
        });
        if geometry.total_opacity <= 0.0 || geometry.clip_bounds.is_empty() || leaf.ops.is_empty() {
            continue;
        }
        let transform = if own_alpha == 1.0
            && let Some(&id) = clip_transforms.get(node)
        {
            id
        } else {
            emitter.writer.push_transform(Transform2D { opacity: own_alpha, ..geometry.transform })?
        };
        if let Some(observer) = &mut emitter.observer {
            observer.node(node, geometry.total_opacity);
        }
        emitter.paint(geometry, leaf, clip, child_clip, (transform, own_alpha))?;
    }
    for exit in trailing_exits {
        emitter.exit(exit, sample.stamp.sampled_at, 1.0, 0)?;
    }
    emitter.flush()?;
    Ok(())
}

#[derive(Clone, Copy)]
struct GroupState {
    depth: u32,
    alpha: f32,
    outer_alpha: f32,
    isolated: bool,
}

fn group_bounds(sample: &SampledFrame<'_>) -> EntityMap<Rect> {
    let mut result = EntityMap::new();
    if !sample.geometry.has_translucency {
        return result;
    }

    // Walk child paint before its parent to accumulate overflow in the isolation region.
    let mut stack = SmallVec::<[Rect; 8]>::new();
    for &(node, leaving) in sample.geometry.order.iter().rev() {
        if leaving {
            stack.push(Rect::default());
            continue;
        }
        let children = stack.pop().expect("sampled painter-order entry has an exit");
        let geometry = &sample.geometry.nodes[node];
        let mut extent = Rect::default();
        if geometry.total_opacity > 0.0 {
            let own = &sample.leaves[node];
            if !own.bounds.is_empty() {
                extent = rect_bounds(geometry.transform.m, own.bounds).intersect(&geometry.clip_bounds);
            }
            for bar in geometry.bars.into_iter().flatten().filter(|bar| bar.alpha > 0.0) {
                extent = union(extent, rect_bounds(geometry.transform.m, bar.thumb).intersect(&geometry.child_clip_bounds));
            }
            extent = union(extent, children);
            if !extent.is_empty() {
                result.insert(node, extent.intersect(&sample.geometry.viewport));
            }
        }
        if let Some(parent) = stack.last_mut() {
            *parent = union(*parent, extent);
        }
    }
    result
}

fn resolve_clip(id: u32, clips: &[u32]) -> u32 {
    if id == CLIP_ROOT { CLIP_ROOT } else { clips[id as usize] }
}

struct Emitter<'a> {
    writer: &'a mut dyn FrameWriter,
    resolver: &'a mut dyn AssetResolver,
    observer: Option<Observer<'a>>,
    span: Option<Range<u32>>,
    scale: f32,
    hinting: octara_core::model::window::TextHintingPreference,
}

impl Emitter<'_> {
    fn draw(&mut self, rect: Rect, clip: u32, transform: u32, color: PackedColor, payload: DrawPayload) -> Result<(), FrameError> {
        let item = DrawItem::new(edges(rect), clip, transform, color, payload);
        let id = self.writer.push_draw(item)?;
        if let Some(observer) = &mut self.observer {
            observer.draw(id, item);
        }
        let end = id.checked_add(1).ok_or(FrameError::SizeOverflow)?;
        self.span.get_or_insert(id..end).end = end;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), FrameError> {
        if let Some(span) = self.span.take() {
            self.writer.push_pass_op(PassOp::DrawSpan(span))?;
        }
        Ok(())
    }

    fn pass(&mut self, op: PassOp) -> Result<(), FrameError> {
        self.flush()?;
        self.writer.push_pass_op(op)?;
        Ok(())
    }

    fn clip(&mut self, clip: LocalClip, transform_id: u32, parent_id: u32) -> Result<u32, FrameError> {
        let flags = match clip.axes {
            [true, false] => CLIP_X_ONLY,
            [false, true] => CLIP_Y_ONLY,
            _ => 0,
        };
        let shape_id = self.writer.push_clip_shape(ClipShape { rect: edges(clip.rect), radii: clip.radii })?;
        self.writer.push_clip_node(ClipNode { parent_id, shape_id, transform_id, flags })
    }

    fn exit(&mut self, exit: &ExitPaint, now: std::time::Duration, outer_alpha: f32, depth: u32) -> Result<(), EmitError> {
        let opacity = exit.opacity(now);
        if opacity <= 0.0 || outer_alpha <= 0.0 {
            return Ok(());
        }
        let group = exit.layers.len() > 1 && depth < MAX_GROUP_DEPTH;
        if group {
            self.pass(PassOp::BeginGroup { rect: edges(exit.bounds), opacity, clip_chain_id: CLIP_ROOT, target_format: 0, flags: 0 })?;
        }
        for layer in &exit.layers {
            if let Some(observer) = &mut self.observer {
                observer.node(layer.node, opacity * layer.geometry.total_opacity);
            }
            let relative_alpha = (layer.geometry.total_opacity / outer_alpha).clamp(0.0, 1.0);
            let alpha = if group { relative_alpha } else { opacity * relative_alpha };
            let transform = self.writer.push_transform(Transform2D { opacity: alpha, ..layer.geometry.transform })?;
            let clip = self.frozen_clip(&layer.clip)?;
            let child_clip = self.frozen_clip(&layer.child_clip)?;
            self.paint(&layer.geometry, &layer.leaf, clip, child_clip, (transform, alpha))?;
        }
        if group {
            self.pass(PassOp::EndGroup)?;
        }
        Ok(())
    }

    fn frozen_clip(&mut self, clips: &[super::retire::FrozenClip]) -> Result<u32, FrameError> {
        let mut parent_id = CLIP_ROOT;
        for clip in clips {
            let transform_id = self.writer.push_transform(clip.transform)?;
            let shape_id = self.writer.push_clip_shape(clip.shape)?;
            parent_id = self.writer.push_clip_node(ClipNode { parent_id, shape_id, transform_id, flags: clip.flags })?;
        }
        Ok(parent_id)
    }

    fn paint(
        &mut self,
        geometry: &NodeGeometry,
        leaf: &super::paint::Leaf,
        parent_clip: u32,
        child_clip: u32,
        draw_transform: (u32, f32),
    ) -> Result<(), EmitError> {
        let (transform, opacity) = draw_transform;
        let text_transform = if leaf.scrolling_text.is_some() && geometry.scroll_offset != octara_core::model::geometry::Vec2::default() {
            let shifted = Transform2D { opacity, ..geometry.text_transform() };
            Some((self.writer.push_transform(shifted)?, shifted.m))
        } else {
            None
        };
        let mut clips = SmallVec::<[u32; 4]>::new();
        for (index, op) in leaf.ops.iter().enumerate() {
            let (transform, matrix) = if leaf.scrolling_text.as_ref().is_some_and(|range| range.contains(&index)) {
                text_transform.unwrap_or((transform, geometry.transform.m))
            } else {
                (transform, geometry.transform.m)
            };
            let (root, viewport) =
                if index >= leaf.content_start { (child_clip, geometry.child_clip_bounds) } else { (parent_clip, geometry.clip_bounds) };
            let clip = clips.last().copied().unwrap_or(root);
            let visible = |rect: Rect| !rect_bounds(matrix, rect).intersect(&viewport).is_empty();
            if let Some(observer) = &mut self.observer {
                let role = match op {
                    PaintOp::Quad { .. } => DrawRole::Quad,
                    PaintOp::Gradient { .. } => DrawRole::Gradient,
                    PaintOp::Shadow { .. } => DrawRole::Shadow,
                    PaintOp::Outline { .. } => DrawRole::Outline,
                    PaintOp::Image { .. } => DrawRole::Image,
                    PaintOp::Cutout { .. } => DrawRole::Cutout,
                    _ => DrawRole::Quad,
                };
                observer.paint(role, matrix, viewport);
            }
            match op {
                PaintOp::PushClip(clip_shape) => clips.push(self.clip(*clip_shape, transform, clip)?),
                PaintOp::PopClip => {
                    clips.pop();
                }
                PaintOp::Quad { rect, radii, color, border } if visible(*rect) => {
                    self.draw(
                        *rect,
                        clip,
                        transform,
                        if *border == 0.0 { pack(*color) } else { [0; 2] },
                        DrawPayload::Quad(QuadDraw {
                            radii: *radii,
                            border_width: *border,
                            border_color: pack(*color),
                            ..QuadDraw::default()
                        }),
                    )?;
                }
                PaintOp::Gradient { rect, radii, gradient } if visible(*rect) => {
                    let param_offset = self.gradient(*rect, *gradient)?;
                    self.draw(
                        *rect,
                        clip,
                        transform,
                        [0; 2],
                        DrawPayload::Quad(QuadDraw { radii: *radii, flags: QUAD_GRADIENT, param_offset, ..QuadDraw::default() }),
                    )?;
                }
                PaintOp::Shadow { rect, radii, color, shift, sigma, spread } => {
                    let extent = shadow_bounds(*rect, *shift, *sigma, *spread);
                    if visible(extent) {
                        let color = pack(*color);
                        let param_offset = self.writer.push_param(ParamRecord::Shadow(ShadowParam {
                            offset: *shift,
                            sigma: *sigma,
                            spread: *spread,
                            color,
                            ..ShadowParam::default()
                        }))?;
                        self.draw(
                            *rect,
                            clip,
                            transform,
                            color,
                            DrawPayload::Quad(QuadDraw {
                                radii: *radii,
                                flags: QUAD_SHADOW,
                                param_offset,
                                blur_sigma: *sigma,
                                ..QuadDraw::default()
                            }),
                        )?;
                    }
                }
                PaintOp::Outline { chunk, color, transient } => {
                    let rect = from_edges(chunk.range.bounds);
                    if visible(rect) {
                        let binding = if *transient {
                            let data = &chunk.curves;
                            let bands = self.writer.push_transient_curves(&data.curves, &data.bands, &data.indices)?;
                            CurveBinding {
                                space_id: CurveSpaceId::TRANSIENT,
                                first_band: bands.start + chunk.range.first_band,
                                band_count: chunk.range.band_count,
                                bounds: chunk.range.bounds,
                                flags: chunk.range.flags,
                            }
                        } else {
                            self.resolver.resolve_curve(chunk.clone())?
                        };
                        self.draw(rect, clip, transform, pack(*color), DrawPayload::Curve(binding.into()))?;
                    }
                }
                PaintOp::Glyphs { font, run } => {
                    let [xx, yx, xy, yy, _, _] = matrix;
                    let size = run.size * self.scale * xx.hypot(yx).max(xy.hypot(yy));
                    let pixel_grid = PixelGrid::for_glyph_run(matrix, self.scale, run.size, geometry.animated_transform, self.hinting);
                    for (glyph, color) in run.placed_colored() {
                        let point = Point::new(glyph.x, glyph.y);
                        if !glyph_visible(leaf.band.as_ref(), point, run.size, visible) {
                            continue;
                        }
                        let ink = geometry.reveal.map_or(color, |reveal| reveal.color(glyph.source_end, color));
                        let color = pack(ink);
                        if color[1] >> 16 == 0 {
                            continue;
                        }
                        let pixel = pixel_grid.map(|grid| grid.spec(point));
                        let request =
                            GlyphRequest { glyph_id: glyph.id, physical_size: size, pixel, foreground: ink.to_rgba8().to_u8_array() };
                        let binding = self.resolver.resolve_glyph(font, request)?;
                        if let Some(observer) = &mut self.observer {
                            observer.glyph(DrawRole::Glyph {
                                font: run.font.id,
                                glyph: glyph.id,
                                baseline: point,
                                size: run.size,
                                source_end: glyph.source_end,
                            });
                        }
                        match binding {
                            GlyphBinding::Missing => {}
                            GlyphBinding::Image { texture_slot, bounds, color_glyph } => {
                                let rect = glyph_bounds(point, run.size, bounds);
                                if visible(rect) {
                                    let alpha = ink.components[3];
                                    self.draw(
                                        rect,
                                        clip,
                                        transform,
                                        pack(Color::WHITE.multiply_alpha(alpha)),
                                        DrawPayload::Image(ImageDraw {
                                            texture_slot,
                                            uv_min: [0.0; 2],
                                            uv_max: [1.0; 2],
                                            sampler_flags: if color_glyph { IMAGE_COLOR_GLYPH } else { 0 },
                                            ..ImageDraw::default()
                                        }),
                                    )?;
                                }
                            }
                            GlyphBinding::Outline(binding) => {
                                let rect = glyph_bounds(point, run.size, binding.bounds);
                                if visible(rect) {
                                    let mut curve: CurveDraw = binding.into();
                                    curve.fill_flags |= CURVE_TEXT_STEM_DARKEN | text_ppem_flags(size);
                                    self.draw(rect, clip, transform, color, DrawPayload::Curve(curve))?;
                                }
                            }
                            GlyphBinding::Atlas { page, uv: [u0, v0, u1, v1], bounds, pixel } => {
                                let snapped = pixel_grid.map(|grid| grid.rect(point, pixel));
                                let rect = snapped.unwrap_or_else(|| glyph_bounds(point, run.size, bounds));
                                if visible(rect) {
                                    self.draw(
                                        rect,
                                        clip,
                                        transform,
                                        color,
                                        DrawPayload::Glyph(GlyphDraw {
                                            atlas_page: page,
                                            uv_min: [u0, v0],
                                            uv_max: [u1, v1],
                                            flags: GLYPH_STEM_DARKEN | text_ppem_flags(size),
                                        }),
                                    )?;
                                }
                            }
                        }
                    }
                }
                PaintOp::Image { rect, asset } if visible(*rect) => {
                    if let Some(texture_slot) = self.resolver.resolve_image(asset)? {
                        self.draw(
                            *rect,
                            clip,
                            transform,
                            pack(Color::WHITE),
                            DrawPayload::Image(ImageDraw { texture_slot, uv_min: [0.0; 2], uv_max: [1.0; 2], ..ImageDraw::default() }),
                        )?;
                    }
                }
                PaintOp::Cutout { rect, radii } if visible(*rect) => {
                    self.draw(*rect, clip, transform, [0; 2], DrawPayload::Cutout(CutoutDraw { radii: *radii, depth: 0.0, flags: 0 }))?;
                }
                PaintOp::Custom { rect, program, input, mount } if visible(*rect) => {
                    let binding = CustomPassBinding {
                        program: program.clone(),
                        input: input.clone(),
                        mount: mount.clone(),
                        rect: edges(*rect),
                        transform_id: transform,
                        clip_chain_id: clip,
                    };
                    if let Some(pass_id) = self.resolver.resolve_custom_pass(binding)? {
                        self.pass(PassOp::CustomPass { pass_id })?;
                    }
                }
                PaintOp::Backdrop { rect, radii, filter } if visible(*rect) => {
                    let local_clip = self.clip(LocalClip { rect: *rect, radii: *radii, axes: [true; 2] }, transform, clip)?;
                    let rect = rect_bounds(matrix, *rect).intersect(&viewport);
                    self.pass(PassOp::BackdropBlur {
                        rect: edges(rect),
                        sigma_px: filter.device_radius(self.scale) / 3.0,
                        clip_chain_id: local_clip,
                        tint: pack(filter.tint),
                        style: (*filter).into(),
                        flags: 0,
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn gradient(&mut self, rect: Rect, gradient: Gradient) -> Result<u32, FrameError> {
        let first_stop = self.writer.push_param(ParamRecord::GradientStop(GradientStop {
            position: gradient.from.1.clamp(0.0, 1.0),
            color: pack(gradient.from.0),
            ..GradientStop::default()
        }))?;
        self.writer.push_param(ParamRecord::GradientStop(GradientStop {
            position: gradient.to.1.clamp(0.0, 1.0),
            color: pack(gradient.to.0),
            ..GradientStop::default()
        }))?;
        let (x, y) = gradient.angle.to_radians().sin_cos();
        let y = -y;
        let half = 0.5 * (x.abs() * rect.w + y.abs() * rect.h);
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        self.writer.push_param(ParamRecord::Gradient(GradientParam {
            geometry: [cx - x * half, cy - y * half, cx + x * half, cy + y * half],
            kind: GRADIENT_LINEAR,
            first_stop,
            stop_count: 2,
            interpolation: gradient.space as u32,
        }))
    }
}

fn from_edges([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn glyph_visible(band: Option<&TextBand>, baseline: Point, size: f32, visible: impl Fn(Rect) -> bool) -> bool {
    // The band is a bounded overscan window. Ink bounds are resolved from the actual
    // outline before culling, since outline overhang can exceed the nominal em box.
    size.is_finite()
        && size > 0.0
        && band.is_none_or(|band| band.contains_glyph(baseline, size))
        && visible(conservative_glyph_bounds(baseline, size))
}

fn glyph_bounds(baseline: Point, size: f32, [x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::new(baseline.x + x0 * size, baseline.y + y0 * size, (x1 - x0) * size, (y1 - y0) * size)
}
