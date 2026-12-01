struct GlyphInst {
    pos: vec2f,
    size: u32,
    atlas_origin: u32,
    color_rgba8: u32,
    layer_flags: u32,
    byte_end: u32,
    reveal_slot: u32,
};

@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var<storage, read> glyphs: array<GlyphInst>;

struct GlyphDraw {
    depth: f32,
    clip: u32,
};

struct GlyphClip {
    rect: vec4f,
    head: u32,
    flags: u32,
};

@group(0) @binding(6) var<storage, read> glyph_draws: array<GlyphDraw>;
@group(0) @binding(7) var<storage, read> glyph_clips: array<GlyphClip>;

const COLOR_GLYPH: u32 = 0x80000000u;
const OUTLINE_GLYPH: u32 = 0x80000000u;

fn unpack_pair(pair: u32) -> vec2u {
    return vec2u(pair & 0xffffu, pair >> 16u);
}

fn glyph_scale(glyph: GlyphInst) -> f32 {
    let bits = (glyph.layer_flags >> 16u) & 0x7fffu;
    let exponent = bits >> 10u;
    let significand = bits & 1023u;
    if exponent == 0u {
        return select(f32(significand) * 0.000000059604644775390625, 1.0, bits == 0u);
    }
    return bitcast<f32>(((exponent + 112u) << 23u) | (significand << 13u));
}

fn glyph_texel(glyph: GlyphInst, texel: vec2i) -> vec4f {
    return textureLoad(atlas, texel, i32(glyph.layer_flags & 0xffffu), 0);
}

fn outline_record(glyph: GlyphInst, origin: vec2i, index: u32) -> vec2u {
    let bytes = vec4u(glyph_texel(glyph, origin + vec2i(i32(index & 31u), i32(index >> 5u))) * 255.0 + 0.5);
    return bytes.xz | (bytes.yw << vec2u(8u));
}

fn outline_bin(y: f32, height: f32) -> u32 {
    return u32(clamp(y / height * 16.0, 0.0, 15.0));
}

// Integrate the portion of a unit horizontal pixel span left of a moving edge.
fn average_edge_area(a: f32, b: f32) -> f32 {
    let low = min(a, b);
    let high = max(a, b);
    if low >= 1.0 { return 1.0; }
    if high <= 0.0 { return 0.0; }
    if low >= 0.0 && high <= 1.0 { return (low + high) * 0.5; }
    let clipped = saturate(vec2f(low, high));
    let trapezoid = (clipped.y + clipped.x) * (clipped.y - clipped.x) * 0.5;
    return (trapezoid + max(0.0, high - 1.0)) / (high - low);
}

fn outline_coverage(glyph: GlyphInst, origin: vec2i, extent: vec2f, p: vec2f) -> f32 {
    let first = outline_bin(p.y - 0.5, extent.y);
    let last = outline_bin(p.y + 0.5, extent.y);
    let units = extent / 65535.0;
    let left = p.x - 0.5;
    let band_height = extent.y / 16.0;
    var area = 0.0;
    for (var bin = first; bin <= last; bin += 1u) {
        let low = max(p.y - 0.5, f32(bin) * band_height);
        let high = min(p.y + 0.5, f32(bin + 1u) * band_height);
        let row = outline_record(glyph, origin, bin);
        for (var edge = 0u; edge < row.y; edge += 1u) {
            let index = row.x + 2u * edge;
            let a = vec2f(outline_record(glyph, origin, index)) * units;
            let b = vec2f(outline_record(glyph, origin, index + 1u)) * units;
            let start_y = max(low, min(a.y, b.y));
            let end_y = min(high, max(a.y, b.y));
            if start_y >= end_y || max(a.x, b.x) <= left { continue; }
            var cover = 1.0;
            if min(a.x, b.x) < left + 1.0 {
                let slope = (b.x - a.x) / (b.y - a.y);
                cover = average_edge_area(a.x - left + (start_y - a.y) * slope, a.x - left + (end_y - a.y) * slope);
            }
            area += select(-cover, cover, b.y > a.y) * (end_y - start_y);
        }
    }
    return saturate(abs(area));
}

fn reveal_glyph(base: vec4f, byte_end: u32, slot: CompositorSlot) -> vec4f {
    if byte_end > slot.reveal_byte_limit {
        return vec4f(0.0);
    }
    let opaque_through = u32(slot.clip_rect.z) | (u32(slot.clip_rect.w) << 16u);
    if byte_end <= opaque_through {
        return base;
    }
    var alpha = slot.clip_radius;
    if (slot.flags & 3u) == 2u {
        let distance = slot.clip_rect.x + f32(slot.reveal_byte_limit - byte_end);
        let trail = slot.clip_rect.y;
        if trail == 0.0 {
            alpha = select(0.0, 1.0, distance >= 0.0);
        } else {
            alpha = saturate(distance / trail);
        }
    }
    var rgb = base.rgb;
    if (slot.flags & 4u) != 0u && alpha < 1.0 {
        rgb = mix(slot.reveal_tint.rgb, rgb, alpha);
    }
    return floor(saturate(vec4f(rgb, base.a * alpha)) * 255.0 + 0.5) / 255.0;
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) id: u32) -> VsOut {
    let draw = glyph_draws[id];
    let glyph = glyphs[id];
    let rect = vec4f(glyph.pos, vec2f(unpack_pair(glyph.size)) * glyph_scale(glyph));
    var clip = GlyphClip(vec4f(-1e6, -1e6, 2e6, 2e6), 0u, 0u);
    if draw.clip != 0u {
        clip = glyph_clips[draw.clip];
    }
    return draw_vertex(vi, id, rect, DrawInst(rect, clip.rect, vec4f(0.0), draw.depth, id, clip.head, clip.flags));
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4f {
    let glyph = glyphs[v.inst_id];
    let p = v.pos.xy + globals.origin;
    let clip_index = glyph_draws[v.inst_id].clip;
    var delta = vec2f(0.0);
    var clip_alpha = 1.0;
    if clip_index != 0u {
        let clip = glyph_clips[clip_index];
        let geometry = DrawInst(vec4f(0.0), clip.rect, vec4f(0.0), 0.0, 0u, clip.head, clip.flags);
        delta = draw_offset(geometry);
        clip_alpha = clip_coverage(p, geometry);
    }
    var color = unpack4x8unorm(glyph.color_rgba8);
    if glyph.reveal_slot != 0u {
        color = reveal_glyph(color, glyph.byte_end, spatials[glyph.reveal_slot]);
    }
    let local = p - delta - glyph.pos;
    let origin = vec2i(unpack_pair(glyph.atlas_origin & ~OUTLINE_GLYPH));
    let scale = glyph_scale(glyph);
    if (glyph.atlas_origin & OUTLINE_GLYPH) != 0u {
        let coverage = outline_coverage(glyph, origin, vec2f(unpack_pair(glyph.size)) * scale, local);
        let alpha = coverage * color.a * clip_alpha;
        return vec4f(srgb_to_linear(color.rgb) * alpha, alpha);
    }
    let texel = origin + vec2i(floor(local / scale));
    let sample = glyph_texel(glyph, texel);
    let alpha = sample.a * color.a * clip_alpha;
    if (glyph.layer_flags & COLOR_GLYPH) != 0u {
        return vec4f(sample.rgb * alpha, alpha);
    }
    return vec4f(srgb_to_linear(color.rgb) * alpha, alpha);
}
