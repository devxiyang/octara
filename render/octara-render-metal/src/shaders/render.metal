#include "scene_read.h"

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
    } else if (kind == PRIM_RoundedQuad || kind == PRIM_AnalyticCurve) {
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
    return half4(srgb_to_linear(result.rgb) * result.a, result.a);
}

static half2 uv(Geometry geom)
{
    return half2((geom.point - geom.rect.xy) / max(geom.rect.zw - geom.rect.xy, 1e-6f));
}

static half4 sample_tint(device const TextureTable &table, uint texture_id, half2 coords, half4 ink, uint flags)
{
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear);
    half4 sample = table.textures[texture_id].sample(linear, float2(coords));
    if (flags & glyph_mask) {
        return ink * sample.r;
    }
    if (!(flags & premultiplied)) {
        sample.rgb *= sample.a;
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
        return half4(in.rg_or_uv, as_type<half>(ushort(in.blue_or_texture)), 1.0h);
    }
    return sample_tint(table, in.blue_or_texture, in.rg_or_uv, 1.0h, premultiplied);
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
    float4 radii = as_type<float4>(uint4(data.words[4], data.words[5], data.words[6], data.words[7]));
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
    uint texture_and_flags [[flat]];
};

static_assert(2 * sizeof(half2) + sizeof(half4) + sizeof(uint) + sizeof(float4) <= 36, "glyph varying budget");

vertex GlyphOut octara_glyph_vertex(constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint iid [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, iid, false), vertex_id);
    uint flags = geom.prim.header.kind_and_flags;
    uint texture_and_flags = geom.prim.payload.words[5] | (flags & (glyph_mask | premultiplied));
    half reveal = (flags & PRIM_TEXT_REVEAL) ? half((flags >> PRIM_TEXT_REVEAL_SHIFT) & 255u) / 255.0h : 1.0h;
    return { geom.position, uv(geom), geom.corner, color(geom.prim.payload.words[4]) * (half(geom.opacity) * reveal), texture_and_flags };
}

fragment half4 octara_glyph_fragment(GlyphOut in [[stage_in]], device const TextureTable &table [[buffer(1)]])
{
    return sample_tint(table, in.texture_and_flags & ~(glyph_mask | premultiplied), in.tex_uv, in.ink, in.texture_and_flags)
        * edge_coverage(corner_distance(in.corner));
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
    half4 parameters = half4(half2((geom.rect.zw - geom.rect.xy) * 0.5f), half(as_type<float>(data.words[6])), half(as_type<float>(data.words[7])));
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
            ink = sample_tint(table, in.material, tex_uv, ink, in.flags);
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
    return ink * alpha;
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
    return {
        geom.position, half2(geom.difference), geom.corner, half2((geom.rect.zw - geom.rect.xy) * 0.5f),
        half(as_type<float>(data.words[5])), half(as_type<float>(data.words[6])), half(as_type<float>(data.words[7])),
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
    return in.ink * (falloff * edge_coverage(corner_distance(in.corner)));
}

#include "curves.h"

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
    return {
        geom.position, local, geom.corner, color(data.words[4]) * half(geom.opacity),
        rect_for(geom.prim), data.words[5], data.words[6], data.words[7], as_type<uint2>(root.curve_bands_ptr),
    };
}

fragment half4 octara_curve_fragment(CurveOut in [[stage_in]])
{
    CurvePayload curve = { packed_float4(in.bounds), 0, in.first, in.count, in.flags };
    device const CurveTable &table = *reinterpret_cast<device const CurveTable *>(as_type<ulong>(in.table_address));
    return in.ink * curve_coverage(table, curve, in.local) * edge_coverage(corner_distance(in.corner));
}
