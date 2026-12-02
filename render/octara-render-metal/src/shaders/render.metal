#include <metal_stdlib>
using namespace metal;
#include "gpu_scene_abi.metal.h"

constant uint primitives_per_page = 64u;
constant uint premultiplied = 1u << 30;
constant uint glyph_mask = 1u << 31;

struct TextureTable {
    array<texture2d<half>, 16384> textures;
};

struct VertexOut {
    float4 position [[position]];
    uint primitive [[flat]];
};

struct Primitive {
    PrimHeader header;
    PrimPayload payload;
    uint order;
};

static device const SceneRoot &scene(constant SceneRootPush &push)
{
    return *reinterpret_cast<device const SceneRoot *>(push.scene_root_ptr);
}

static Primitive get_primitive(device const SceneRoot &root, uint reference)
{
    device const PrimPageDesc *pages = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr);
    device const SegmentTable &table = *reinterpret_cast<device const SegmentTable *>(root.segment_table_ptr);
    device const PrimPageDesc &page = pages[reference / primitives_per_page];
    uint slot = reference % primitives_per_page;
    uint segment = (page.segment_and_count >> 8) & 255;
    device const PrimHeader *headers = reinterpret_cast<device const PrimHeader *>(table.header_segments[segment]);
    device const PrimPayload *payloads = reinterpret_cast<device const PrimPayload *>(table.payload_segments[segment]);
    PrimHeader header = headers[page.page_in_segment * primitives_per_page + slot];
    return { header, payloads[page.payload_page_slot * primitives_per_page + header.payload_slot], page.z_base + slot };
}

static device const WorldSpatial &spatial(device const SceneRoot &root, Primitive prim)
{
    return reinterpret_cast<device const WorldSpatial *>(root.world_spatial_ptr)[prim.header.spatial_id];
}

static float4 rect_for(Primitive prim)
{
    return as_type<float4>(uint4(prim.payload.words[0], prim.payload.words[1], prim.payload.words[2], prim.payload.words[3]));
}

static float4 world_rect(device const WorldSpatial &world, float4 local)
{
    return local * float2(world.world_scale).xyxy + float2(world.world_origin).xyxy;
}

static float shadow_outset(Primitive primitive)
{
    return max(as_type<float>(primitive.payload.words[6]), 0.0f) * 3.0f + abs(as_type<float>(primitive.payload.words[7]));
}

static VertexOut vertex_for(device const SceneRoot &root, uint reference, uint corner, bool antialias)
{
    Primitive prim = get_primitive(root, reference);
    device const WorldSpatial &world = spatial(root, prim);
    float4 bounds = world_rect(world, rect_for(prim));
    if (any(bounds.zw <= bounds.xy) || !(world.flags & WORLD_VISIBLE)) {
        return {float4(-2.0, -2.0, 0.0, 1.0), reference};
    }
    uint kind = prim.header.kind_and_flags & 15u;
    if (kind == PRIM_AnalyticShadow) {
        bounds += float4(-1.0, -1.0, 1.0, 1.0) * shadow_outset(prim);
    } else if (antialias && (kind == PRIM_RoundedQuad || kind == PRIM_AnalyticCurve)) {
        bounds += float4(-1.0, -1.0, 1.0, 1.0) * (0.5f / root.scale_factor);
    }
    float4 clip = float4(world.world_clip);
    bounds = float4(max(bounds.xy, clip.xy), min(bounds.zw, clip.zw));
    if (any(bounds.zw <= bounds.xy)) {
        return {float4(-2.0, -2.0, 0.0, 1.0), reference};
    }
    float2 point = float2((corner & 1u) ? bounds.z : bounds.x, (corner & 2u) ? bounds.w : bounds.y);
    float2 ndc = point * (root.scale_factor * float2(root.inv_viewport_px)) * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f);
    device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
    uint total = feedback.visible_opaque_count + feedback.visible_alpha_count;
    float depth = float(total - prim.order - 1u) / float(max(total, 1u));
    return {float4(ndc, depth, 1.0), reference};
}

vertex VertexOut octara_opaque_vertex(constant SceneRootPush &push [[buffer(0)]], uint v [[vertex_id]], uint instance [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    uint reference = reinterpret_cast<device const uint *>(root.visible_opaque_ptr)[instance];
    return vertex_for(root, reference, v, false);
}

vertex VertexOut octara_alpha_vertex(constant SceneRootPush &push [[buffer(0)]], uint v [[vertex_id]], uint instance [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    uint reference = reinterpret_cast<device const uint *>(root.visible_alpha_ptr)[instance];
    return vertex_for(root, reference, v, true);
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

static half4 tint(device const SceneRoot &root, Primitive prim, float2 point, float4 rect)
{
    half4 ink = color(prim.payload.words[4]);
    uint flags = prim.header.kind_and_flags;
    uint texture_id = prim.payload.words[5];
    if (flags & PRIM_LINEAR_GRADIENT) {
        float angle = as_type<float>(prim.payload.words[7]) * (M_PI_F / 180.0f);
        float2 direction = float2(sin(angle), -cos(angle));
        float length = max(dot(abs(direction), rect.zw - rect.xy), 1e-6f);
        float location = 0.5f + dot(point - (rect.xy + rect.zw) * 0.5f, direction) / length;
        float start = float((flags >> GRADIENT_STOP_START_SHIFT) & GRADIENT_STOP_MASK) / float(GRADIENT_STOP_MASK);
        float end = float((flags >> GRADIENT_STOP_END_SHIFT) & GRADIENT_STOP_MASK) / float(GRADIENT_STOP_MASK);
        half t = half(saturate((location - start) / max(end - start, 1e-6f)));
        return mix(ink, color(texture_id), t);
    }
    if (texture_id != NO_TEXTURE) {
        device const TextureTable &table = *reinterpret_cast<device const TextureTable *>(root.bindless_textures_ptr);
        constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear);
        float2 uv = (point - rect.xy) / max(rect.zw - rect.xy, 1e-6f);
        half4 sample = table.textures[texture_id].sample(linear, uv);
        if (flags & glyph_mask) {
            return ink * sample.r;
        }
        if (!(flags & premultiplied)) {
            sample.rgb *= sample.a;
        }
        return ink * sample;
    }
    return ink;
}

static float rounded_distance(float2 point, float4 rect, float4 radii)
{
    float2 extent = max((rect.zw - rect.xy) * 0.5f, 0.0f);
    float2 p = point - (rect.xy + rect.zw) * 0.5f;
    float radius = (p.y < 0.0f) ? ((p.x < 0.0f) ? radii.x : radii.y) : ((p.x < 0.0f) ? radii.w : radii.z);
    radius = clamp(radius, 0.0f, min(extent.x, extent.y));
    float2 q = abs(p) - extent + radius;
    return length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - radius;
}

static half coverage(float distance, float scale)
{
    return half(saturate(0.5f - distance * scale));
}

static half clip_coverage(float2 point, device const WorldSpatial &world, float scale)
{
    float4 radii = float4(world.clip_radii);
    if (any(radii > 0.0f)) {
        return coverage(rounded_distance(point, float4(world.world_clip), radii), scale);
    }
    return 1.0h;
}

// Approximate erf(x) with a reciprocal fourth-order polynomial.
static half erf_approx(half x)
{
    half a = abs(x);
    half p = 1.0h + a * (0.278393h + a * (0.230389h + a * (0.000972h + a * 0.078108h)));
    p *= p;
    return copysign(half(1.0h - 1.0h / (p * p)), x);
}

#include "curves.h"

fragment half4 octara_opaque_fragment(VertexOut in [[stage_in]], constant SceneRootPush &push [[buffer(0)]])
{
    device const SceneRoot &root = scene(push);
    Primitive prim = get_primitive(root, in.primitive);
    return tint(root, prim, in.position.xy / root.scale_factor, world_rect(spatial(root, prim), rect_for(prim)));
}

fragment half4 octara_cutout_fragment(VertexOut in [[stage_in]], constant SceneRootPush &push [[buffer(0)]])
{
    device const SceneRoot &root = scene(push);
    Primitive prim = get_primitive(root, in.primitive);
    device const WorldSpatial &world = spatial(root, prim);
    float4 radii = as_type<float4>(uint4(prim.payload.words[4], prim.payload.words[5], prim.payload.words[6], prim.payload.words[7]));
    float2 point = in.position.xy / root.scale_factor;
    if (rounded_distance(point, world_rect(world, rect_for(prim)), radii) > 0.0f ||
        clip_coverage(point, world, root.scale_factor) < 0.5h) {
        discard_fragment();
    }
    return 0.0h;
}

fragment half4 octara_alpha_fragment(VertexOut in [[stage_in]], constant SceneRootPush &push [[buffer(0)]])
{
    device const SceneRoot &root = scene(push);
    Primitive prim = get_primitive(root, in.primitive);
    device const WorldSpatial &world = spatial(root, prim);
    float4 rect = world_rect(world, rect_for(prim));
    float2 point = in.position.xy / root.scale_factor;
    half opacity = half(world.world_opacity) * clip_coverage(point, world, root.scale_factor);
    uint kind = prim.header.kind_and_flags & 15u;
    if (kind == PRIM_AnalyticShadow) {
        float spread = as_type<float>(prim.payload.words[7]);
        float sigma = as_type<float>(prim.payload.words[6]);
        float radius = as_type<float>(prim.payload.words[5]);
        float distance = rounded_distance(point, rect, float4(radius)) - spread;
        half falloff = sigma > 0.0f ? (1.0h - erf_approx(half(distance / (sqrt(2.0f) * sigma)))) * 0.5h
                                   : coverage(distance, root.scale_factor);
        return color(prim.payload.words[4]) * (falloff * opacity);
    }
    if (kind == PRIM_AnalyticCurve) {
        return color(prim.payload.words[4]) * curve_coverage(root, prim, world, point) * opacity;
    }
    if (kind == PRIM_RoundedQuad) {
        float radius = as_type<float>(prim.payload.words[6]);
        float distance = rounded_distance(point, rect, float4(radius));
        half edge = coverage(distance, root.scale_factor);
        if (!(prim.header.kind_and_flags & PRIM_LINEAR_GRADIENT)) {
            float border = as_type<float>(prim.payload.words[7]);
            if (border > 0.0f) {
                edge -= coverage(distance + border, root.scale_factor);
            }
        }
        opacity *= edge;
    }
    if (kind == PRIM_SolidOpaque || kind == PRIM_RoundedQuad || kind == PRIM_GlyphPrim) {
        return tint(root, prim, point, rect) * opacity;
    }
    return 0.0h;
}
