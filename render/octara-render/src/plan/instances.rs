//! Storage-buffer payloads shared with the vertex-pulling shaders.

use super::ChunkHeader;
use super::batch::{NO_CLIP, Paint, Shape, straight};
use super::glyph_instance::GlyphInst;
use super::packing::Region;
use crate::shape::ClipNode;
use bytemuck::{Pod, Zeroable};
use octara_model::theme::{Color, Gradient};
use rustc_hash::FxHashMap;

pub const FRACTIONAL_CLIP: u32 = 1;
pub const SPATIAL_CLIP: u32 = 2;
pub const SPATIAL_SHIFT: u32 = 2;
const EXACT_SHADOW: u32 = u32::MAX;

/// Vertex-pulling geometry. One paint payload can back a core and up to four strips.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct DrawInst {
    pub bounds: [f32; 4],
    pub clip: [f32; 4],
    pub core: [f32; 4],
    pub depth: f32,
    pub payload: u32,
    pub clip_head: u32,
    pub flags: u32,
}

const _: () = assert!(size_of::<DrawInst>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GlyphDraw {
    depth: f32,
    clip: u32,
}

const _: () = assert!(size_of::<GlyphDraw>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GlyphClip {
    rect: [f32; 4],
    head: u32,
    flags: u32,
    pad: [u32; 2],
}

const _: () = assert!(size_of::<GlyphClip>() == 32);

/// Quad payload with compact or exact corner radii and sRGBA8 colors.
#[repr(C, align(64))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct QuadInst {
    rect: [f32; 4],
    border: [f32; 4],
    radii: [u32; 2],
    fill: u32,
    border_color: u32,
    gradient_clip: u32,
    flags: u32,
    radii_tail: [u32; 2],
}

const _: () = assert!(size_of::<QuadInst>() == 64 && align_of::<QuadInst>() == 64);

#[repr(C, align(64))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GradientInst {
    start: [f32; 4],
    end: [f32; 4],
    border_color: [f32; 4],
    params: [f32; 4],
}

const _: () = assert!(size_of::<GradientInst>() == 64 && align_of::<GradientInst>() == 64);

/// Shadow geometry and Gaussian sigma in device pixels.
///
/// Compact records store half-float radii and sRGBA8. An all-ones first radius
/// word marks a second record containing the exact radii and linear color.
#[repr(C, align(32))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ShadowInst {
    rect: [f32; 4],
    radii: [u32; 2],
    color: u32,
    sigma: f32,
}

const _: () = assert!(size_of::<ShadowInst>() == 32 && align_of::<ShadowInst>() == 32);

/// Sampled image, path, layer, or canvas payload. Atlas coordinates are in texels.
#[repr(C, align(64))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ImageInst {
    rect: [f32; 4],
    image_bounds: [f32; 4],
    radius_or_fill: [f32; 4],
    uv: [u32; 2],
    // Layer (16 bits), maximum LOD (8 bits), and kind (8 bits).
    sample: u32,
    opacity_or_gradient: u32,
}

const _: () = assert!(size_of::<ImageInst>() == 64 && align_of::<ImageInst>() == 64);

impl ImageInst {
    /// Places a cropped canvas sample without moving the authored coverage geometry.
    pub fn set_canvas_sampling_rect(&mut self, rect: [f32; 4]) {
        debug_assert_eq!(self.sample >> 24, 3);
        self.image_bounds = rect;
    }

    pub(crate) fn set_texture_index(&mut self, index: u32) {
        debug_assert!(self.sample & 0xffff <= 1 || (self.sample >> 1) & 0x7fff == index);
        self.sample = (self.sample & 0xffff_0001) | (index << super::bindless::TEXTURE_SHIFT);
    }

    fn with_region(mut self, region: Region) -> Self {
        // Texel coordinates are exact for the texture dimensions supported by the backends.
        let pack = |[x, y]: [u32; 2]| {
            assert!(u16::try_from(x).is_ok() && u16::try_from(y).is_ok());
            x | (y << 16)
        };
        self.uv = [pack(region.origin), pack(region.size)];
        self.sample |= u32::from(region.layer) | (u32::from(region.max_lod) << 16);
        self
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct MaterialInst {
    rect: [f32; 4],
    radius: [f32; 4],
    params: [f32; 4],
    opacity: f32,
    time: f32,
    pad: [f32; 2],
}

/// Packed instance buffers populated by the scheduler.
#[derive(Default)]
pub struct Instances {
    pub draws: Vec<DrawInst>,
    pub chunk_headers: Vec<ChunkHeader>,
    pub quads: Vec<QuadInst>,
    pub shadows: Vec<ShadowInst>,
    pub images: Vec<ImageInst>,
    pub glyphs: Vec<GlyphInst>,
    pub glyph_draws: Vec<GlyphDraw>,
    pub glyph_clips: Vec<GlyphClip>,
    glyph_clip_index: FxHashMap<[u32; 6], u32>,
    pub materials: Vec<MaterialInst>,
    pub gradients: Vec<GradientInst>,
    gradient_index: FxHashMap<[u32; 16], u32>,
}

#[derive(Clone, Copy)]
pub(crate) enum PrimitivePayload {
    Quad { instance: QuadInst, gradient: Option<GradientInst> },
    Shadow { instance: ShadowInst, exact: Option<ShadowInst> },
}

impl PrimitivePayload {
    pub(crate) fn pack(paint: Paint) -> Self {
        let Paint { rect, radius, shape, .. } = paint;
        match shape {
            Shape::Quad { fill, gradient, border_widths, border_color } => {
                let base = fill.unwrap_or(Color::TRANSPARENT);
                let packed = compact_radii(radius);
                let exact_radii = packed.map(f32::from) != radius;
                let exact_color = |c: Color| {
                    c.components.iter().any(|v| !(0.0..=1.0).contains(v)) || f32::from(c.to_rgba8().a) / 255.0 != c.components[3]
                };
                let color = (gradient.is_some() || exact_radii || exact_color(base) || exact_color(border_color))
                    .then(|| gradient_entry(base, gradient, border_color));
                let (radii, radii_tail) = if exact_radii {
                    let [tl, tr, br, bl] = radius.map(f32::to_bits);
                    ([tl, tr], [br, bl])
                } else {
                    (pack_radii(packed), [0; 2])
                };
                let instance = QuadInst {
                    rect,
                    border: border_widths,
                    radii,
                    fill: pack_rgba8(base),
                    border_color: pack_rgba8(border_color),
                    gradient_clip: 0,
                    flags: u32::from(fill.is_some() || gradient.is_some()) | (u32::from(exact_radii) << 1),
                    radii_tail,
                };
                Self::Quad { instance, gradient: color }
            }
            Shape::Shadow { color, sigma } => {
                let packed = compact_radii(radius);
                let color8 = color.to_rgba8();
                let [r, g, b, a] = [color8.r, color8.g, color8.b, color8.a];
                if packed.map(f32::from) == radius && color.components == Color::from_rgba8(r, g, b, a).components {
                    let instance = ShadowInst { rect, radii: pack_radii(packed), color: u32::from_le_bytes([r, g, b, a]), sigma };
                    Self::Shadow { instance, exact: None }
                } else {
                    let [r, g, b, a] = straight(color);
                    let exact = ShadowInst { rect: radius, radii: [r.to_bits(), g.to_bits()], color: b.to_bits(), sigma: a };
                    let instance = ShadowInst { rect, radii: [EXACT_SHADOW, 0], color: 0, sigma };
                    Self::Shadow { instance, exact: Some(exact) }
                }
            }
            _ => unreachable!("only quad and shadow payloads are independent of backend resources"),
        }
    }
}

fn gradient_entry(base: Color, gradient: Option<Gradient>, border: Color) -> GradientInst {
    let (start, end, params) =
        gradient.map_or((base, Color::TRANSPARENT, [0.0; 4]), |g| (g.from.0, g.to.0, [g.angle, g.from.1, g.to.1, 1.0]));
    GradientInst { start: straight(start), end: straight(end), border_color: straight(border), params }
}

fn compact_radii(radius: [f32; 4]) -> [half::f16; 4] {
    radius.map(|r| half::f16::from_f32(r.clamp(0.0, f32::from(half::f16::MAX))))
}

fn pack_radii(packed: [half::f16; 4]) -> [u32; 2] {
    let [tl, tr, br, bl] = packed.map(|h| u32::from(h.to_bits()));
    [tl | tr << 16, br | bl << 16]
}

fn pack_rgba8(color: Color) -> u32 {
    let c = color.to_rgba8();
    u32::from_le_bytes([c.r, c.g, c.b, c.a])
}

fn append<T>(list: &mut Vec<T>, value: T) -> u32 {
    let index = list.len() as u32;
    list.push(value);
    index
}

impl Instances {
    /// Clears frame data while retaining the packed columns and indexes.
    pub fn clear(&mut self) {
        self.draws.clear();
        self.chunk_headers.clear();
        self.quads.clear();
        self.shadows.clear();
        self.images.clear();
        self.glyphs.clear();
        self.glyph_draws.clear();
        self.glyph_clips.clear();
        self.glyph_clip_index.clear();
        self.materials.clear();
        self.gradients.clear();
        self.gradient_index.clear();
    }

    pub fn needs_fragment_clips(&self) -> bool {
        self.draws.iter().any(|draw| draw.clip_head != 0 || draw.flags & (FRACTIONAL_CLIP | SPATIAL_CLIP) != 0)
            || self.glyph_clips.iter().any(|clip| clip.head != 0 || clip.flags & (FRACTIONAL_CLIP | SPATIAL_CLIP) != 0)
    }

    pub(crate) fn push_chunk(&mut self, header: ChunkHeader) -> u32 {
        if self.chunk_headers.is_empty() {
            self.chunk_headers.push(ChunkHeader::default());
        }
        append(&mut self.chunk_headers, header)
    }

    /// Resolves a packed draw's painter depth through its chunk header.
    pub fn draw_depth(&self, index: u32) -> f32 {
        let draw = &self.draws[index as usize];
        let header = draw.flags >> SPATIAL_SHIFT;
        if header == 0 {
            return draw.depth;
        }
        let header = self.chunk_headers[header as usize];
        if header.flags == 0 { draw.depth } else { (header.rank_base as f32 + draw.depth) / header.flags as f32 }
    }

    fn gradient(&mut self, entry: GradientInst) -> u32 {
        let key: [u32; 16] = bytemuck::cast(entry);
        *self.gradient_index.entry(key).or_insert_with(|| {
            if self.gradients.is_empty() {
                self.gradients.push(GradientInst::zeroed());
            }
            append(&mut self.gradients, entry)
        })
    }

    pub(crate) fn push_draw(&mut self, draw: DrawInst) -> u32 {
        append(&mut self.draws, draw)
    }

    pub(crate) fn push_glyph(&mut self, glyph: GlyphInst, draw: DrawInst) -> u32 {
        let clip = if draw.clip == NO_CLIP && draw.clip_head == 0 && draw.flags == 0 {
            0
        } else {
            let [x, y, w, h] = draw.clip.map(f32::to_bits);
            let key = [x, y, w, h, draw.clip_head, draw.flags];
            *self.glyph_clip_index.entry(key).or_insert_with(|| {
                if self.glyph_clips.is_empty() {
                    self.glyph_clips.push(GlyphClip::zeroed());
                }
                append(&mut self.glyph_clips, GlyphClip { rect: draw.clip, head: draw.clip_head, flags: draw.flags, pad: [0; 2] })
            })
        };
        self.glyph_draws.push(GlyphDraw { depth: draw.depth, clip });
        append(&mut self.glyphs, glyph)
    }

    pub(crate) fn push_primitive(&mut self, packed: PrimitivePayload, clip_head: u32) -> u32 {
        match packed {
            PrimitivePayload::Quad { mut instance, gradient } => {
                let color = gradient.map_or(0, |entry| self.gradient(entry));
                instance.gradient_clip = (color & 0xffff) | (clip_head.min(0xffff) << 16);
                instance.flags |= color & 0xffff_0000;
                append(&mut self.quads, instance)
            }
            PrimitivePayload::Shadow { instance, exact } => {
                let index = append(&mut self.shadows, instance);
                self.shadows.extend(exact);
                index
            }
        }
    }

    pub(crate) fn push_paint(&mut self, paint: Paint, clip_head: u32) -> u32 {
        let Paint { rect, radius, shape, .. } = paint;
        match shape {
            Shape::Quad { .. } | Shape::Shadow { .. } => self.push_primitive(PrimitivePayload::pack(paint), clip_head),
            Shape::Material { opacity, params, time } => {
                append(&mut self.materials, MaterialInst { rect, radius, params, opacity, time, pad: [0.0; 2] })
            }
            Shape::Image { bounds, opacity, region, slices } => {
                let image = ImageInst {
                    rect,
                    image_bounds: bounds,
                    radius_or_fill: radius,
                    sample: if slices.is_some() {
                        5 << 24
                    } else if region.is_some() {
                        0
                    } else {
                        4 << 24
                    },
                    opacity_or_gradient: opacity.to_bits(),
                    ..ImageInst::zeroed()
                };
                let index = append(&mut self.images, region.map_or(image, |region| image.with_region(region)));
                if let Some(slices) = slices {
                    self.images.push(ImageInst { rect: slices.source, image_bounds: slices.target, ..ImageInst::zeroed() });
                }
                index
            }
            Shape::Path { color, gradient, bounds, region: Some(region) } => {
                let gradient = gradient.map_or(0, |g| self.gradient(gradient_entry(color, Some(g), Color::TRANSPARENT)));
                let path = ImageInst {
                    rect,
                    image_bounds: bounds,
                    radius_or_fill: straight(color),
                    sample: 1 << 24,
                    opacity_or_gradient: gradient,
                    ..ImageInst::zeroed()
                };
                append(&mut self.images, path.with_region(region))
            }
            Shape::Layer { slot } => {
                append(&mut self.images, ImageInst { rect, sample: 2 << 24, opacity_or_gradient: slot, ..ImageInst::zeroed() })
            }
            Shape::CustomPass { opacity } => append(
                &mut self.images,
                ImageInst {
                    rect,
                    image_bounds: rect,
                    radius_or_fill: radius,
                    sample: 3 << 24,
                    opacity_or_gradient: opacity.to_bits(),
                    ..ImageInst::zeroed()
                },
            ),
            _ => unreachable!("prepared paint has a resolved sample"),
        }
    }
}

pub(crate) fn payload_bytes(i: &Instances, uniforms: usize, clips: &[ClipNode]) -> u64 {
    (uniforms
        + size_of_val(i.draws.as_slice())
        + size_of_val(i.chunk_headers.as_slice())
        + size_of_val(i.quads.as_slice())
        + size_of_val(i.shadows.as_slice())
        + size_of_val(i.images.as_slice())
        + size_of_val(i.glyphs.as_slice())
        + size_of_val(i.glyph_draws.as_slice())
        + size_of_val(i.glyph_clips.as_slice())
        + size_of_val(i.materials.as_slice())
        + size_of_val(i.gradients.as_slice())
        + size_of_val(clips)) as u64
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Globals {
    pub(crate) size: [f32; 2],
    pub(crate) origin: [f32; 2],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_payloads_keep_their_exact_record_adjacent() {
        let compact = Paint {
            rect: [0.25, 4.75, 20.0, 21.0],
            radius: [f32::from(half::f16::from_bits(1)), 3.0, 6.125, 4.5],
            shape: Shape::Shadow { color: Color::from_rgba8(59, 130, 246, 153), sigma: 2.135 },
            ..Paint::default()
        };
        let color = Color::new([1.1, -0.03, 0.12345, 0.4321]);
        let exact = Paint { radius: [1.12345, 3.0, 6.125, 4.5], shape: Shape::Shadow { color, sigma: 0.1 }, ..compact };

        let mut instances = Instances::default();
        assert_eq!(instances.push_paint(compact, 0), 0);
        assert_eq!(instances.push_paint(exact, 0), 1);
        assert_eq!(instances.push_paint(compact, 0), 3);
        assert_eq!(instances.shadows[0].radii, [0x4200_0001, 0x4480_4620]);
        assert_eq!(instances.shadows[0].color.to_le_bytes(), [59, 130, 246, 153]);
        assert_eq!(instances.shadows[1].radii[0], EXACT_SHADOW);

        let data = instances.shadows[2];
        assert_eq!(data.rect, exact.radius);
        assert_eq!([f32::from_bits(data.radii[0]), f32::from_bits(data.radii[1]), f32::from_bits(data.color), data.sigma], straight(color));
    }
}
