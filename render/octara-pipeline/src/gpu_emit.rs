//! Project Phase 1 paint publications directly into logical GPU primitive pages.

use octara_model::geometry::{Point, Rect};
use octara_model::identity::{NativeId, NodeId};
use octara_model::image::{ExternalTextureHandle, Sample};
use octara_model::paint::{FontId, FrameScene, GlyphRun, Item, PaintChunk, PathPaint, Quad};
use octara_model::theme::{Color, Gradient};
use octara_render::abi::{
    ChunkBounds, CurvePayload, CutoutPayload, GRADIENT_STOP_END_SHIFT, GRADIENT_STOP_MASK, GRADIENT_STOP_START_SHIFT, GlyphPayload,
    NO_SPATIAL_NODE, NO_TRACK, PRIM_LINEAR_GRADIENT, PRIMS_PER_PAGE, PrimHeader, PrimKind, PrimPayload, QuadPayload,
    SCENE_HAS_NATIVE_CUTOUT, SPATIAL_HAS_CLIP, SPATIAL_ROUNDED_CLIP, ShadowPayload, SolidPayload, SpatialNode, WORLD_CLIPPED_OUT,
    WORLD_VISIBLE, WorldSpatial,
};
use octara_render::pages::{GpuScene, PageError, PageId, SceneTexture};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

/// An ordered GPU scene and its host-side source identities for inspection and cutout routing.
pub struct GpuProjection {
    pub scene: GpuScene,
    sources: Vec<[Option<NodeId>; PRIMS_PER_PAGE]>,
    hit_primitives: Vec<HitPrimitive>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeCutoutGeometry {
    pub id: NativeId,
    pub rect: Rect,
    pub radius: [f32; 4],
    pub clip: Rect,
    pub clip_radii: [f32; 4],
    pub opacity: f32,
}

impl GpuProjection {
    pub fn from_draw(draw: &FrameScene) -> Result<Self, PageError> {
        let viewport = Rect::new(0.0, 0.0, draw.size.width, draw.size.height);
        let has_cutout = draw.chunks.iter().any(|chunk| chunk.chunk.feature_mask & PaintChunk::HAS_NATIVE_CUT != 0);
        let mut writer = Writer::new(viewport, has_cutout);
        writer.fill(None, viewport, [0.0; 4], draw.background)?;
        for placed in draw.placed_items() {
            writer.item(placed.resolve().as_ref())?;
        }
        writer.flush()?;
        Ok(writer.projection)
    }

    pub fn page_source(&self, page: PageId, primitive_index: usize) -> Option<NodeId> {
        self.sources.get(page.index() as usize)?.get(primitive_index).copied().flatten()
    }

    /// Native geometry sampled in the same logical coordinate space as the submitted pages.
    ///
    /// Hosts use this when synchronizing moved native layers with the drawable.
    pub fn native_cutout_geometry(&self) -> impl Iterator<Item = NativeCutoutGeometry> + '_ {
        self.hit_primitives.iter().filter_map(|primitive| {
            let id = primitive.native?;
            let spatial = &self.scene.spatial_nodes[primitive.spatial_id as usize];
            Some(NativeCutoutGeometry {
                id,
                rect: primitive.rect,
                radius: primitive.radii,
                clip: from_edges(spatial.local_clip),
                clip_radii: spatial.clip_radii,
                opacity: spatial.base_opacity,
            })
        })
    }

    /// Resolve the frontmost cutout at a logical point using the completed frame's spatial data.
    pub fn native_cutout_at(&self, world: &[WorldSpatial], position: Point) -> Option<NativeId> {
        self.hit_primitives.iter().rev().find_map(|primitive| {
            let spatial = world.get(primitive.spatial_id as usize)?;
            primitive.contains(spatial, position).then_some(primitive.native)
        })?
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Clip {
    rect: Rect,
    radii: [f32; 4],
}

#[derive(Clone, Copy)]
struct HitPrimitive {
    spatial_id: u32,
    rect: Rect,
    radii: [f32; 4],
    border: f32,
    native: Option<NativeId>,
}

impl HitPrimitive {
    fn contains(self, spatial: &WorldSpatial, position: Point) -> bool {
        if spatial.flags & WORLD_VISIBLE == 0
            || spatial.flags & WORLD_CLIPPED_OUT != 0
            || spatial.world_opacity <= 0.0
            || !from_edges(spatial.world_clip).contains_rounded(position, spatial.clip_radii)
        {
            return false;
        }
        let [sx, sy] = spatial.world_scale;
        if sx == 0.0 || sy == 0.0 {
            return false;
        }
        let [x, y] = spatial.world_origin;
        let position = Point::new((position.x - x) / sx, (position.y - y) / sy);
        if !self.rect.contains_rounded(position, self.radii) {
            return false;
        }
        let width = self.border;
        if width <= 0.0 {
            return true;
        }
        let inner = Rect::new(self.rect.x + width, self.rect.y + width, self.rect.w - 2.0 * width, self.rect.h - 2.0 * width);
        !inner.contains_rounded(position, self.radii.map(|radius| (radius - width).max(0.0)))
    }
}

struct Writer {
    projection: GpuProjection,
    pending: SmallVec<[(PrimHeader, PrimPayload); PRIMS_PER_PAGE]>,
    sources: [Option<NodeId>; PRIMS_PER_PAGE],
    local_bounds: Rect,
    clips: SmallVec<[Clip; 8]>,
    layers: SmallVec<[f32; 8]>,
    spatial: Option<(Clip, f32, u32)>,
    texture_samples: FxHashMap<(u64, u64), u32>,
    external_textures: FxHashMap<ExternalTextureHandle, u32>,
    fonts: FxHashMap<FontId, u32>,
    track_hits: bool,
}

impl Writer {
    fn new(viewport: Rect, track_hits: bool) -> Self {
        Self {
            projection: GpuProjection { scene: GpuScene::default(), sources: Vec::new(), hit_primitives: Vec::new() },
            pending: SmallVec::new(),
            sources: [None; PRIMS_PER_PAGE],
            local_bounds: Rect::default(),
            clips: SmallVec::from_buf_and_len([Clip { rect: viewport, radii: [0.0; 4] }; 8], 1),
            layers: SmallVec::from_buf_and_len([1.0; 8], 1),
            spatial: None,
            texture_samples: FxHashMap::default(),
            external_textures: FxHashMap::default(),
            fonts: FxHashMap::default(),
            track_hits,
        }
    }

    fn item(&mut self, item: &Item) -> Result<(), PageError> {
        match item {
            Item::Quad(quad) => self.quad(quad)?,
            Item::Custom(paint) => self.quad(&paint.fallback)?,
            Item::Shadow(shadow) => {
                let color = packed(shadow.color);
                if color >> 24 != 0 {
                    let payload = ShadowPayload {
                        rect: edges(shadow.rect),
                        color,
                        radius: max_corner(shadow.rect, shadow.radius),
                        sigma: shadow.blur * 0.5,
                        spread: 0.0,
                    };
                    let reach = shadow.reach();
                    let bounds =
                        Rect::new(shadow.rect.x - reach, shadow.rect.y - reach, shadow.rect.w + 2.0 * reach, shadow.rect.h + 2.0 * reach);
                    self.primitive(Some(shadow.source), PrimKind::AnalyticShadow, 0, payload.into(), bounds, None)?;
                }
            }
            Item::Image(image) => {
                let texture = self.sample_texture(&image.image);
                self.texture(image.source, image.rect, Clip { rect: image.bounds, radii: image.radius }, image.opacity, texture)?;
            }
            Item::ExternalTexture(image) => {
                let texture = self.external_texture(&image.texture);
                self.texture(image.source, image.rect, Clip { rect: image.bounds, radii: image.radius }, image.opacity, texture)?;
            }
            Item::Glyphs(run) => self.glyphs(run)?,
            Item::Path(path) => self.path(path)?,
            Item::Native { source, rect, radius, cut: true, .. } => {
                let radii = rect.corner_radii(*radius);
                let payload = CutoutPayload { rect: edges(*rect), radii };
                let hit = self.hit(*rect, radii, 0.0, Some(NativeId::from(*source)));
                if self.primitive(Some(*source), PrimKind::NativeCutout, 0, payload.into(), *rect, hit)? {
                    self.projection.scene.flags |= SCENE_HAS_NATIVE_CUTOUT;
                }
            }
            Item::PushClip { rect, radius, .. } => self.push_clip(Clip { rect: *rect, radii: *radius }),
            Item::PopClip => {
                if self.clips.len() > 1 {
                    self.clips.pop();
                }
            }
            Item::PushLayer { opacity, .. } => self.push_opacity(*opacity),
            Item::PushTransition(paint) => self.push_opacity(paint.opacity),
            Item::PushTransform { .. } => self.push_opacity(1.0),
            Item::PopLayer => {
                if self.layers.len() > 1 {
                    self.layers.pop();
                }
            }
            Item::Native { .. } | Item::PushAxisClip { .. } | Item::SkipTransition { .. } => {}
        }
        Ok(())
    }

    fn push_clip(&mut self, clip: Clip) {
        let parent = self.clips.last().expect("viewport clip");
        let intersection = parent.rect.intersect(&clip.rect);
        let radii = if intersection == clip.rect {
            clip.radii
        } else if intersection == parent.rect {
            parent.radii
        } else {
            [0.0; 4]
        };
        self.clips.push(Clip { rect: intersection, radii });
    }

    fn push_opacity(&mut self, opacity: f32) {
        self.layers.push(self.layers.last().expect("root opacity") * opacity);
    }

    fn quad(&mut self, quad: &Quad) -> Result<(), PageError> {
        let source = Some(quad.source);
        let radius = max_corner(quad.rect, quad.radius);
        if let Some(gradient) = quad.gradient {
            self.gradient(quad, gradient)?;
        } else if let Some(color) = quad.fill {
            self.fill(source, quad.rect, quad.radius, color)?;
        }
        let border = quad.border.into_iter().fold(0.0, f32::max);
        let color = packed(quad.border_color);
        if border > 0.0 && color >> 24 != 0 {
            let payload = QuadPayload { rect: edges(quad.rect), color, radius, border, ..Default::default() };
            let hit = self.hit(quad.rect, [radius; 4], border, None);
            self.primitive(source, PrimKind::RoundedQuad, 0, payload.into(), quad.rect, hit)?;
        }
        Ok(())
    }

    fn gradient(&mut self, quad: &Quad, gradient: Gradient) -> Result<(), PageError> {
        let color = packed(gradient.from.0);
        let end_color = packed(gradient.to.0);
        if (color | end_color) >> 24 == 0 {
            return Ok(());
        }
        let stop = |position: f32| (position.clamp(0.0, 1.0) * GRADIENT_STOP_MASK as f32).round() as u32;
        let flags =
            PRIM_LINEAR_GRADIENT | stop(gradient.from.1) << GRADIENT_STOP_START_SHIFT | stop(gradient.to.1) << GRADIENT_STOP_END_SHIFT;
        let radius = max_corner(quad.rect, quad.radius);
        let payload = QuadPayload { rect: edges(quad.rect), color, texture: end_color, radius, border: gradient.angle };
        let hit = self.hit(quad.rect, [radius; 4], 0.0, None);
        self.primitive(Some(quad.source), PrimKind::RoundedQuad, flags, payload.into(), quad.rect, hit)?;
        Ok(())
    }

    fn fill(&mut self, source: Option<NodeId>, rect: Rect, radii: [f32; 4], color: Color) -> Result<(), PageError> {
        let color = packed(color);
        if color >> 24 == 0 {
            return Ok(());
        }
        let radius = max_corner(rect, radii);
        let rectangular_clip = self.clips.last().is_some_and(|clip| clip.radii == [0.0; 4]);
        let (kind, payload) = if radius == 0.0 && color >> 24 == 255 && self.layers.last() == Some(&1.0) && rectangular_clip {
            (PrimKind::SolidOpaque, SolidPayload { rect: edges(rect), color, ..Default::default() }.into())
        } else {
            (PrimKind::RoundedQuad, QuadPayload { rect: edges(rect), color, radius, ..Default::default() }.into())
        };
        let hit = self.hit(rect, [radius; 4], 0.0, None);
        self.primitive(source, kind, 0, payload, rect, hit)?;
        Ok(())
    }

    fn sample_texture(&mut self, sample: &Sample) -> u32 {
        *self.texture_samples.entry((sample.source().id(), sample.frame().version)).or_insert_with(|| {
            let index = self.projection.scene.textures.len() as u32;
            self.projection.scene.textures.push(SceneTexture::Pixels(sample.clone()));
            index
        })
    }

    fn external_texture(&mut self, texture: &ExternalTextureHandle) -> u32 {
        *self.external_textures.entry(texture.clone()).or_insert_with(|| {
            let index = self.projection.scene.textures.len() as u32;
            self.projection.scene.textures.push(SceneTexture::External(texture.clone()));
            index
        })
    }

    fn texture(&mut self, source: NodeId, rect: Rect, clip: Clip, opacity: f32, texture: u32) -> Result<(), PageError> {
        let color = packed(Color::new([1.0, 1.0, 1.0, opacity]));
        if color >> 24 == 0 {
            return Ok(());
        }
        let payload = QuadPayload { rect: edges(rect), color, texture, radius: 0.0, border: 0.0 };
        let needs_clip = clip.radii != [0.0; 4] || rect.intersect(&clip.rect) != rect;
        if needs_clip {
            self.push_clip(clip);
        }
        let hit = self.hit(rect, [0.0; 4], 0.0, None);
        self.primitive(Some(source), PrimKind::RoundedQuad, 0, payload.into(), rect, hit)?;
        if needs_clip {
            self.clips.pop();
        }
        Ok(())
    }

    fn path(&mut self, path: &PathPaint) -> Result<(), PageError> {
        let color = packed(path.gradient.map_or(path.color, |gradient| gradient.from.0));
        if color >> 24 == 0 {
            return Ok(());
        }
        let Some(range) = self.projection.scene.curves.add_path(&path.path, &path.style, path.transform) else { return Ok(()) };
        let payload =
            CurvePayload { rect: range.bounds, color, first_band: range.first_band, band_count: range.band_count, flags: range.flags };
        let bounds = from_edges(range.bounds);
        let hit = self.hit(bounds, [0.0; 4], 0.0, None);
        self.primitive(Some(path.source), PrimKind::AnalyticCurve, 0, payload.into(), bounds, hit)?;
        Ok(())
    }

    fn glyphs(&mut self, run: &GlyphRun) -> Result<(), PageError> {
        let font_id = *self.fonts.entry(run.font.id).or_insert_with(|| {
            let index = self.projection.scene.fonts.len() as u32;
            self.projection.scene.fonts.push(run.font.clone());
            index
        });
        for (glyph, color) in run.placed_colored() {
            let color = packed(color);
            if color >> 24 == 0 {
                continue;
            }
            let glyph_origin = Rect::new(glyph.x, glyph.y, run.size, run.size);
            let bounds = Rect::new(glyph.x - run.size, glyph.y - run.size, 2.0 * run.size, 2.0 * run.size);
            let payload = GlyphPayload { rect: edges(glyph_origin), color, glyph_id: glyph.id, font_id, font_size: run.size };
            self.primitive(Some(run.source), PrimKind::GlyphPrim, 0, payload.into(), bounds, None)?;
        }
        Ok(())
    }

    fn hit(&self, rect: Rect, radii: [f32; 4], border: f32, native: Option<NativeId>) -> Option<HitPrimitive> {
        self.track_hits.then_some(HitPrimitive { spatial_id: 0, rect, radii, border, native })
    }

    fn primitive(
        &mut self,
        source: Option<NodeId>,
        kind: PrimKind,
        flags: u32,
        payload: PrimPayload,
        bounds: Rect,
        hit: Option<HitPrimitive>,
    ) -> Result<bool, PageError> {
        let clip = *self.clips.last().expect("viewport clip");
        let opacity = *self.layers.last().expect("root opacity");
        if bounds.is_empty() || clip.rect.is_empty() || opacity <= 0.0 {
            return Ok(false);
        }
        let spatial_id = match self.spatial {
            Some((current_clip, current_opacity, id)) if current_clip == clip && current_opacity == opacity => id,
            _ => {
                self.flush()?;
                let spatial_id = self.projection.scene.spatial_nodes.len() as u32;
                self.projection.scene.spatial_nodes.push(SpatialNode {
                    parent: NO_SPATIAL_NODE,
                    track_offset_id: NO_TRACK,
                    track_opacity_id: NO_TRACK,
                    flags: SPATIAL_HAS_CLIP | if clip.radii != [0.0; 4] { SPATIAL_ROUNDED_CLIP } else { 0 },
                    local_clip: edges(clip.rect),
                    clip_radii: clip.rect.corner_radii(clip.radii),
                    base_opacity: opacity,
                    ..Default::default()
                });
                self.spatial = Some((clip, opacity, spatial_id));
                spatial_id
            }
        };
        if self.pending.len() == PRIMS_PER_PAGE {
            self.flush()?;
        }
        let index = self.pending.len();
        self.local_bounds = if index == 0 { bounds } else { union(self.local_bounds, bounds) };
        self.sources[index] = source;
        let header = PrimHeader::new(kind, flags, spatial_id, source.map_or(u32::MAX, NodeId::index));
        self.pending.push((header, payload));
        if let Some(hit) = hit {
            self.projection.hit_primitives.push(HitPrimitive { spatial_id, ..hit });
        }
        Ok(true)
    }

    fn flush(&mut self) -> Result<(), PageError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let spatial_id = self.pending[0].0.spatial_id;
        let local_bounds = edges(self.local_bounds);
        let scene = &mut self.projection.scene;
        let chunk_id = scene.chunk_bounds.len() as u32;
        scene.chunk_bounds.push(ChunkBounds { spatial_id, local_bounds, ..Default::default() });
        let page = scene.alloc_page(spatial_id, chunk_id, local_bounds, &self.pending)?;
        debug_assert_eq!(page.index() as usize, self.projection.sources.len());
        self.projection.sources.push(self.sources);
        self.sources.fill(None);
        self.pending.clear();
        Ok(())
    }
}

fn max_corner(rect: Rect, radii: [f32; 4]) -> f32 {
    rect.corner_radii(radii).into_iter().fold(0.0, f32::max)
}

fn packed(color: Color) -> u32 {
    u32::from_le_bytes(color.to_rgba8().to_u8_array())
}

fn edges(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.right(), rect.bottom()]
}

fn from_edges([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn union(a: Rect, b: Rect) -> Rect {
    from_edges([a.x.min(b.x), a.y.min(b.y), a.right().max(b.right()), a.bottom().max(b.bottom())])
}
