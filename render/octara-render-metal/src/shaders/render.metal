#include "media_render.h"
#include "glyph_data.h"
#include "curves.h"

struct Geometry {
    Primitive prim;
    float4 position;
    float4 rect;
    float2 point;
    float2 difference;
    half2 corner;
    float opacity;
};

static uint stream_reference(device const SceneRoot &root, uint instance, bool opaque)
{
    return reinterpret_cast<device const uint *>(opaque ? root.visible_opaque_ptr : root.visible_alpha_ptr)[instance];
}

static Geometry geometry(device const SceneRoot &root, uint reference, uint vertex_id)
{
    Geometry out = {};
    out.prim = get_primitive(root, reference);
    out.position = float4(-2.0f, -2.0f, 0.0f, 1.0f);
    device const WorldSpatial &world = spatial(root, out.prim);
    out.rect = world_rect(world, rect_for(out.prim));
    out.opacity = world.world_opacity;
    float4 bounds = out.rect;
    uint kind = out.prim.header.kind_and_flags & 15u;
    if (reference & opaque_core_flag) {
        bounds = opaque_core(root, out.prim, bounds);
    } else if (kind == PRIM_AnalyticShadow) {
        bounds += float4(-1.0f, -1.0f, 1.0f, 1.0f) * shadow_outset(out.prim);
    } else if (kind == PRIM_RoundedQuad || kind == PRIM_AnalyticCurve || kind == PRIM_BackdropEffect ||
               (kind == PRIM_GlyphPrim && !(out.prim.header.kind_and_flags & embedded_color_glyph) && !uses_glyph_atlas(root, out.prim))) {
        bounds += float4(-1.0f, -1.0f, 1.0f, 1.0f) * (0.5f / root.scale_factor);
    }

    uint cell = vertex_id / 6u;
    float4 clip = float4(world.world_clip);
    float4 radii = clamp(float4(world.clip_radii), 0.0f, 0.5f * min(clip.z - clip.x, clip.w - clip.y));
    float2 corner_center = 0.0f;
    float2 corner_sign = 0.0f;
    float corner_radius = 0.0f;
    if (any(radii > 0.0f)) {
        // Nine non-overlapping rectangles represent the rounded clip. The corner
        // cells carry normalized offsets from one circle center into the fragment.
        float xs[4] = { clip.x, clip.x + max(radii.x, radii.w), clip.z - max(radii.y, radii.z), clip.z };
        float ys[4] = { clip.y, clip.y + max(radii.x, radii.y), clip.w - max(radii.w, radii.z), clip.w };
        uint column = cell % 3u;
        uint row = cell / 3u;
        if (row != 1u && column != 1u) {
            bool top = row == 0u;
            bool left = column == 0u;
            corner_radius = top ? (left ? radii.x : radii.y) : (left ? radii.w : radii.z);
            corner_sign = float2(left ? -1.0f : 1.0f, top ? -1.0f : 1.0f);
            corner_center = float2(left ? clip.x : clip.z, top ? clip.y : clip.w) - corner_sign * corner_radius;
        }
        clip = float4(xs[column], ys[row], xs[column + 1u], ys[row + 1u]);
    } else if (cell != 0u) {
        return out;
    }
    bounds = float4(max(bounds.xy, clip.xy), min(bounds.zw, clip.zw));
    if (any(bounds.xy >= bounds.zw) || !(world.flags & WORLD_VISIBLE)) {
        return out;
    }
    constexpr uint2 corners[6] = { uint2(0, 0), uint2(1, 0), uint2(0, 1), uint2(0, 1), uint2(1, 0), uint2(1, 1) };
    out.point = mix(bounds.xy, bounds.zw, float2(corners[vertex_id % 6u]));
    out.difference = out.point - (out.rect.xy + out.rect.zw) * 0.5f;
    if (corner_radius > 0.03125f / root.scale_factor) {
        out.corner = half2((out.point - corner_center) * (corner_sign / corner_radius));
    }
    float2 ndc = out.point * (root.scale_factor * float2(root.inv_viewport_px)) * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f);
    device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
    uint total = feedback.scene_primitive_count;
    float depth = float(total - out.prim.order - 1u) / float(max(total, 1u));
    out.position = float4(ndc, depth, 1.0f);
    return out;
}

static half3 srgb_to_linear(half3 rgb)
{
    return select(rgb / 12.92h, pow((rgb + 0.055h) / 1.055h, half3(2.4h)), rgb >= 0.04045h);
}

static half4 color(uint rgba)
{
    half4 result = half4(rgba & 255u, (rgba >> 8) & 255u, (rgba >> 16) & 255u, rgba >> 24) / 255.0h;
    return half4(saturate(srgb_to_linear(result.rgb)) * result.a, result.a);
}

static half2 uv(Geometry geom)
{
    return half2((geom.point - geom.rect.xy) / max(geom.rect.zw - geom.rect.xy, 1e-6f));
}

static half4 sample_tint(device const TextureTable &table, uint texture_id, half2 coords, half4 ink)
{
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear, mip_filter::linear);
    half4 sample = table.textures[texture_id].sample(linear, float2(coords));
    const MediaSampling media = table.media[texture_id];
    if (media.chroma != NO_TEXTURE) {
        const float2 chroma = float2(table.textures[media.chroma].sample(linear, float2(coords)).rg);
        sample = half4(video_rgb(float(sample.r), chroma, media.flags), 1.0h);
    }
    return ink * sample;
}

static half edge_coverage(float distance)
{
    return half(saturate(0.5f - distance / max(fwidth(distance), 1e-4f)));
}

static float corner_distance(half2 p)
{
    return length(max(float2(p), 0.0f)) - 1.0f;
}

static float rounded_local(float2 point, float2 extent, float radius)
{
    radius = clamp(radius, 0.0f, min(extent.x, extent.y));
    float2 q = abs(point) - extent + radius;
    return length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - radius;
}

struct SolidOut {
    float4 position [[position]];
    half2 rg_or_uv;
    uint blue_or_texture [[flat]];
};

static_assert(sizeof(half2) + sizeof(uint) + sizeof(float4) <= 24, "solid varying budget");

vertex SolidOut octara_solid_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    uint reference = stream_reference(root, iid, true);
    Geometry geom = geometry(root, reference, vertex_id);
    uint material = geom.prim.payload.words[5];
    if (material == NO_TEXTURE || (reference & opaque_core_flag)) {
        half3 ink = color(geom.prim.payload.words[4]).rgb;
        return { geom.position, ink.rg, 0x80000000u | uint(as_type<ushort>(ink.b)) };
    }
    return { geom.position, uv(geom), material };
}

fragment half4 octara_solid_fragment(SolidOut in [[stage_in]], device const TextureTable &table [[buffer(1)]])
{
    if (in.blue_or_texture & 0x80000000u) {
        return display_color(half4(in.rg_or_uv, as_type<half>(ushort(in.blue_or_texture)), 1.0h));
    }
    return display_color(sample_tint(table, in.blue_or_texture, in.rg_or_uv, 1.0h));
}

struct CutoutOut {
    float4 position [[position]];
    half2 local;
    half2 extent [[flat]];
    half4 radii [[flat]];
    half2 corner;
};

vertex CutoutOut octara_cutout_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, true), vertex_id);
    PrimPayload data = geom.prim.payload;
    float4 radii = unpack_visual_half4(uint2(data.words[4], data.words[5]));
    return { geom.position, half2(geom.difference), half2((geom.rect.zw - geom.rect.xy) * 0.5f), half4(radii), geom.corner };
}

fragment half4 octara_cutout_fragment(CutoutOut in [[stage_in]])
{
    half radius = (in.local.y < 0.0h) ? (in.local.x < 0.0h ? in.radii.x : in.radii.y)
                                        : (in.local.x < 0.0h ? in.radii.w : in.radii.z);
    if (rounded_local(float2(in.local), float2(in.extent), float(radius)) > 0.0f || corner_distance(in.corner) > 0.0f) {
        discard_fragment();
    }
    return 0.0h;
}

struct GlyphOut {
    float4 position [[position]];
    half2 tex_uv;
    half2 corner;
    half4 ink [[flat]];
    uint slot [[flat]];
};

static_assert(2 * sizeof(half2) + sizeof(half4) + sizeof(uint) + sizeof(float4) <= 36, "glyph varying budget");

static half glyph_reveal(Primitive glyph)
{
    uint flags = glyph.header.kind_and_flags;
    return (flags & PRIM_TEXT_REVEAL) ? half((flags >> PRIM_TEXT_REVEAL_SHIFT) & 255u) / 255.0h : 1.0h;
}

vertex GlyphOut octara_glyph_vertex(constant SceneRootPush &push [[buffer(0)]],
                                    device const GlyphAtlasEntry *map [[buffer(2)]], constant uint &generation [[buffer(3)]],
                                    uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, false), vertex_id);
    half opacity = half(geom.opacity) * glyph_reveal(geom.prim);
    uint material = geom.prim.payload.words[5];
    if (geom.prim.header.kind_and_flags & embedded_color_glyph) {
        half ink = opacity * half(geom.prim.payload.words[4] >> 24u) / 255.0h;
        return { geom.position, uv(geom), geom.corner, half4(ink), embedded_color_glyph | material };
    }
    device const GlyphAtlasEntry &entry = map[material];
    uint slot = entry.generation == generation ? entry.slot : (analytic_glyph | material);
    return { geom.position, uv(geom), geom.corner, color(geom.prim.payload.words[4]) * opacity, slot };
}

struct GlyphAtlasArguments {
    texture2d_array<half> atlas;
};

fragment half4 octara_glyph_fragment(GlyphOut in [[stage_in]], device const TextureTable &table [[buffer(1)]],
                                     device const GlyphAtlasArguments &args [[buffer(4)]],
                                     device const GlyphOutline *outlines [[buffer(5)]], device const CurveTable &curves [[buffer(6)]])
{
    half clip = edge_coverage(corner_distance(in.corner));
    if (in.slot & embedded_color_glyph) {
        return display_color(sample_tint(table, in.slot & ~embedded_color_glyph, in.tex_uv, in.ink) * clip);
    }
    if (in.slot & analytic_glyph) {
        GlyphOutline outline = outlines[in.slot & ~analytic_glyph];
        float4 bounds = float4(outline.bounds);
        float2 point = mix(bounds.xy, bounds.zw, float2(in.tex_uv));
        CurvePayload shape = { outline.bounds, 0u, outline.first_band, outline.band_count, outline.flags };
        return display_color(in.ink * curve_coverage(curves, shape, point) * clip);
    }
    uint slot = in.slot & 65535u;
    if (slot >= atlas_capacity) {
        return 0.0h;
    }
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear);
    float dimension = float(in.slot >> 16u);
    float2 cell = float2(glyph_cell(slot)) + 1.0f + float2(in.tex_uv) * (dimension - 2.0f);
    half mask = args.atlas.sample(linear, cell / float(atlas_side), slot / atlas_slots_per_slice).r;
    return display_color(in.ink * mask * clip);
}

struct QuadOut {
    float4 position [[position]];
    half2 local;
    half2 corner;
    half4 parameters [[flat]];
    half4 ink [[flat]];
    uint material [[flat]];
    uint flags [[flat]];
};

static_assert(2 * sizeof(half2) + 2 * sizeof(half4) + 2 * sizeof(uint) + sizeof(float4) <= 48, "quad varying budget");

vertex QuadOut octara_quad_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, false), vertex_id);
    uint flags = geom.prim.header.kind_and_flags;
    PrimPayload data = geom.prim.payload;
    uint material = data.words[5];
    if (flags & PRIM_LINEAR_GRADIENT) {
        uint alpha = uint(round(float(material >> 24) * geom.opacity));
        material = (alpha << 24) | (material & 0x00ffffffu);
    }
    half2 visual = as_type<half2>(data.words[6]);
    if (flags & PRIM_LINEAR_GRADIENT) {
        visual.y = as_type<half2>(data.words[7]).x;
    }
    half4 parameters = half4(half2((geom.rect.zw - geom.rect.xy) * 0.5f), visual);
    return { geom.position, half2(geom.difference), geom.corner, parameters, color(data.words[4]) * half(geom.opacity), material, flags };
}

fragment half4 octara_quad_fragment(QuadOut in [[stage_in]], device const TextureTable &table [[buffer(1)]])
{
    float2 p = float2(in.local);
    float2 extent = float2(in.parameters.xy);
    float radius = float(in.parameters.z);
    float edge_distance = rounded_local(p, extent, radius);
    half alpha = edge_coverage(edge_distance) * edge_coverage(corner_distance(in.corner));
    half4 ink = in.ink;
    if (in.flags & PRIM_LINEAR_GRADIENT) {
        float angle = float(in.parameters.w) * (M_PI_F / 180.0f);
        float2 direction = float2(sin(angle), -cos(angle));
        float length = max(dot(abs(direction), extent * 2.0f), 1e-6f);
        float location = 0.5f + dot(p, direction) / length;
        float start = float((in.flags >> GRADIENT_STOP_START_SHIFT) & GRADIENT_STOP_MASK) / float(GRADIENT_STOP_MASK);
        float end = float((in.flags >> GRADIENT_STOP_END_SHIFT) & GRADIENT_STOP_MASK) / float(GRADIENT_STOP_MASK);
        ink = mix(ink, color(in.material), half(saturate((location - start) / max(end - start, 1e-6f))));
    } else {
        if (in.material != NO_TEXTURE) {
            half2 tex_uv = half2(p / max(extent * 2.0f, 1e-6f) + 0.5f);
            ink = sample_tint(table, in.material, tex_uv, ink);
        }
        float border = float(in.parameters.w);
        if (border > 0.0f) {
            alpha *= 1.0h - edge_coverage(edge_distance + border);
        }
    }
    if (in.flags & PRIM_SQUIGGLY_UNDERLINE) {
        float curve = 0.5f * extent.y * sin((p.x + extent.x) * 3.0f);
        alpha *= edge_coverage(abs(p.y - curve) - 0.5f);
    }
    return display_color(ink * alpha);
}

struct ShadowOut {
    float4 position [[position]];
    half2 local;
    half2 corner;
    half2 extent [[flat]];
    half radius [[flat]];
    half sigma [[flat]];
    half spread [[flat]];
    half4 ink [[flat]];
};

vertex ShadowOut octara_shadow_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, false), vertex_id);
    PrimPayload data = geom.prim.payload;
    half2 radius_sigma = as_type<half2>(data.words[5]);
    return {
        geom.position, half2(geom.difference), geom.corner, half2((geom.rect.zw - geom.rect.xy) * 0.5f),
        radius_sigma.x, radius_sigma.y, as_type<half2>(data.words[6]).x,
        color(data.words[4]) * half(geom.opacity),
    };
}

static half erf_approx(half x)
{
    half a = abs(x);
    half p = 1.0h + a * (0.278393h + a * (0.230389h + a * (0.000972h + a * 0.078108h)));
    p *= p;
    return copysign(half(1.0h - 1.0h / (p * p)), x);
}

fragment half4 octara_shadow_fragment(ShadowOut in [[stage_in]])
{
    float distance = rounded_local(float2(in.local), float2(in.extent), float(in.radius)) - float(in.spread);
    half falloff = in.sigma > 0.0h ? (1.0h - erf_approx(half(distance / (sqrt(2.0f) * float(in.sigma))))) * 0.5h : edge_coverage(distance);
    return display_color(in.ink * (falloff * edge_coverage(corner_distance(in.corner))));
}


struct CurveOut {
    float4 position [[position]];
    float2 local;
    half2 corner;
    half4 ink [[flat]];
    float4 bounds [[flat]];
    uint first [[flat]];
    uint count [[flat]];
    uint flags [[flat]];
    uint2 table_address [[flat]];
};

vertex CurveOut octara_curve_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, false), vertex_id);
    device const WorldSpatial &world = spatial(root, geom.prim);
    float2 local = (geom.point - float2(world.world_origin)) / float2(world.world_scale);
    PrimPayload data = geom.prim.payload;
    if ((geom.prim.header.kind_and_flags & 15u) == PRIM_GlyphPrim) {
        device const OutlineTable &table = glyph_outlines(root);
        GlyphOutline outline = glyph_outline(table, data.words[5]);
        float4 bounds = float4(outline.bounds);
        float4 rect = rect_for(geom.prim);
        float2 ratio = (local - rect.xy) / max(rect.zw - rect.xy, 1e-5f);
        half opacity = half(geom.opacity) * glyph_reveal(geom.prim);
        return {
            geom.position, mix(bounds.xy, bounds.zw, ratio), geom.corner, color(data.words[4]) * opacity,
            bounds, outline.first_band, outline.band_count, outline.flags, as_type<uint2>(table.curves),
        };
    }
    return {
        geom.position, local, geom.corner, color(data.words[4]) * half(geom.opacity),
        rect_for(geom.prim), data.words[5], data.words[6], data.words[7], as_type<uint2>(root.curve_bands_ptr),
    };
}

fragment half4 octara_curve_fragment(CurveOut in [[stage_in]])
{
    CurvePayload curve = { packed_float4(in.bounds), 0, in.first, in.count, in.flags };
    device const CurveTable &table = *reinterpret_cast<device const CurveTable *>(as_type<ulong>(in.table_address));
    return display_color(in.ink * curve_coverage(table, curve, in.local) * edge_coverage(corner_distance(in.corner)));
}

#include "backdrop_render.h"

#include "extension_material.metal.h"

vertex OctaraMaterialInput octara_extension_vertex(constant SceneRootPush &push [[buffer(0)]],
                                                    uint vertex_id [[vertex_id]],
                                                    uint instance [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, instance, false), vertex_id);
    ulong slot = ulong(geom.prim.payload.words[6]) | (ulong(geom.prim.payload.words[7]) << 32);
    float4 parameters = 0.0f;
    if (slot != 0 && root.extension_parameters_ptr != 0) {
        parameters = reinterpret_cast<device const float4 *>(root.extension_parameters_ptr)[slot - 1];
    }
    return {geom.position, uv(geom), geom.corner, parameters, half(geom.opacity)};
}
