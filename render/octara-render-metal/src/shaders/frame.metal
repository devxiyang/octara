#include "frame_assets.h"

struct FrameVertex {
    float4 position [[position]];
    float2 local;
    float2 logical;
    uint draw [[flat]];
    float opacity [[flat]];
};

static float4 gradient(constant FrameStreams &frame, uint offset, float2 point)
{
    GradientParam value = stream<GradientParam>(frame, FRAME_STREAM_Gradient)[offset];
    float4 geometry = float4(value.geometry);
    float2 delta = geometry.zw - geometry.xy;
    float t = value.kind == GRADIENT_RADIAL ? length((point - geometry.xy) / max(geometry.zw, 1e-6f))
                                          : dot(point - geometry.xy, delta) / max(dot(delta, delta), 1e-8f);
    if (value.stop_count == 0u) {
        return 0.0f;
    }
    device const GradientStop *stops = stream<GradientStop>(frame, FRAME_STREAM_GradientStop) + value.first_stop;
    GradientStop a = stops[0];
    for (uint i = 1u; i < value.stop_count; ++i) {
        GradientStop b = stops[i];
        if (t < b.position) {
            return mix(ink(a.color), ink(b.color), saturate((t - a.position) / max(b.position - a.position, 1e-8f)));
        }
        a = b;
    }
    return ink(a.color);
}

static ShadowParam shadow(constant FrameStreams &frame, DrawItem draw)
{
    return stream<ShadowParam>(frame, FRAME_STREAM_Shadow)[octara_draw_quad_param_offset(draw)];
}

static bool has_shadow(DrawItem draw)
{
    return draw.kind == FRAME_DRAW_Quad && (octara_draw_quad_flags(draw) & QUAD_SHADOW) && octara_draw_quad_param_offset(draw) != NO_PARAM;
}

vertex FrameVertex octara_frame_vertex(
    constant FrameStreams &frame [[buffer(0)]], constant FrameTarget &target [[buffer(1)]],
    uint vertex_id [[vertex_id]], uint instance_id [[instance_id]])
{
    constexpr float2 corners[] = { float2(0, 0), float2(0, 1), float2(1, 0), float2(1, 0), float2(0, 1), float2(1, 1) };
    DrawItem draw = stream<DrawItem>(frame, FRAME_STREAM_Draw)[instance_id];
    Transform2D t = stream<Transform2D>(frame, FRAME_STREAM_Transform)[draw.transform_id];
    float4 bounds = float4(draw.bounds);
    if (has_shadow(draw)) {
        ShadowParam value = shadow(frame, draw);
        float extent = value.spread + 3.0f * value.sigma;
        bounds += float4(float2(value.offset), float2(value.offset)) + float4(-extent, -extent, extent, extent);
    }
    float2 local = mix(bounds.xy, bounds.zw, corners[vertex_id]);
    float2 logical = to_target(t, local);
    float2 px = logical * target.scale - float2(target.origin_px);
    float2 clip = px / float2(target.extent_px) * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f);
    float depth = draw.kind == FRAME_DRAW_Cutout ? saturate(octara_draw_cutout_depth(draw)) : 0.0f;
    return { float4(clip, depth, 1.0f), local, logical, instance_id, t.opacity };
}

fragment half4 octara_frame_fragment(FrameVertex in [[stage_in]], constant FrameStreams &frame [[buffer(0)]],
    constant FrameTarget &target [[buffer(1)]], constant FrameResources &assets [[buffer(2)]], constant FrameMasks &masks [[buffer(3)]])
{
    DrawItem draw = stream<DrawItem>(frame, FRAME_STREAM_Draw)[in.draw];
    float4 rect = float4(draw.bounds);
    float4 color = ink(draw.color);
    float alpha = in.opacity * clip_coverage(frame, masks, draw.clip_chain_id, target.clip_stop, in.logical);
    float2 uv = (in.local - rect.xy) / max(rect.zw - rect.xy, 1e-7f);
    switch (draw.kind) {
    case FRAME_DRAW_Curve: {
        float4 outline = octara_draw_curve_curve_bounds(draw);
        float2 local = mix(outline.xy, outline.zw, uv);
        return display_color(half4(color * (alpha * analytic_coverage(frame, assets, draw, local))));
    }
    case FRAME_DRAW_Glyph: {
        float2 sample = mix(octara_draw_glyph_uv_min(draw), octara_draw_glyph_uv_max(draw), uv);
        return display_color(half4(color * (alpha * atlas_coverage(assets, draw, sample))));
    }
    case FRAME_DRAW_Image: {
        float2 sample = mix(octara_draw_image_uv_min(draw), octara_draw_image_uv_max(draw), uv);
        return display_color(half4(color * image_color(frame, assets, draw, sample) * alpha));
    }
    case FRAME_DRAW_Quad:
        break;
    default:
        return half4(0.0h);
    }
    float4 radii = octara_draw_quad_radii(draw);
    if (has_shadow(draw)) {
        ShadowParam value = shadow(frame, draw);
        float distance = sdf(in.local - float2(value.offset), rect, radii) - value.spread;
        float sigma = value.sigma;
        float alpha = sigma > 0.0f ? saturate(0.5f - 0.5f * tanh(distance * 0.79788456f / sigma)) : coverage(distance);
        color = ink(value.color) * alpha;
    } else {
        uint flags = octara_draw_quad_flags(draw);
        uint param = octara_draw_quad_param_offset(draw);
        if ((flags & QUAD_GRADIENT) && param != NO_PARAM) {
            color = gradient(frame, param, in.local);
        }
        float outer = coverage(sdf(in.local, rect, radii));
        float border_width = octara_draw_quad_border_width(draw);
        if (border_width > 0.0f) {
            float4 inner_rect = rect + float4(border_width, border_width, -border_width, -border_width);
            float inner = any(inner_rect.xy >= inner_rect.zw)
                ? 0.0f : min(outer, coverage(sdf(in.local, inner_rect, max(radii - border_width, 0.0f))));
            color = color * inner + ink(octara_draw_quad_border_color(draw)) * (outer - inner);
        } else {
            color *= outer;
        }
    }
    return display_color(half4(color * alpha));
}

struct alignas(16) AtlasRaster {
    DrawItem outline;
    packed_uint4 area;
};
static_assert(sizeof(AtlasRaster) == 80, "atlas raster uniforms");

vertex float4 octara_frame_atlas_vertex(constant AtlasRaster &job [[buffer(1)]], uint vertex_id [[vertex_id]])
{
    constexpr float2 corners[] = { float2(0, 0), float2(0, 1), float2(1, 0), float2(1, 0), float2(0, 1), float2(1, 1) };
    float2 pixel = float2(job.area.x, job.area.y) + corners[vertex_id] * float2(job.area.z, job.area.w);
    return float4(pixel / 2048.0f * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f), 0.0f, 1.0f);
}

fragment half octara_frame_atlas_fragment(
    float4 position [[position]], constant FrameStreams &frame [[buffer(0)]], constant AtlasRaster &job [[buffer(1)]],
    constant FrameResources &assets [[buffer(2)]])
{
    float2 local = position.xy - float2(job.area.x, job.area.y);
    float2 limit = float2(job.area.z, job.area.w) - 1.0f;
    float4 bounds = octara_draw_curve_curve_bounds(job.outline);
    float2 outline = mix(bounds.xy, bounds.zw, (local - 1.0f) / (limit - 1.0f));
    float alpha = analytic_coverage(frame, assets, job.outline, outline);
    return any(local < 1.0f) || any(local >= limit) ? 0.0h : half(alpha);
}

fragment half4 octara_frame_cutout(
    FrameVertex in [[stage_in]], constant FrameStreams &frame [[buffer(0)]], constant FrameTarget &target [[buffer(1)]],
    constant FrameMasks &masks [[buffer(3)]])
{
    DrawItem draw = stream<DrawItem>(frame, FRAME_STREAM_Draw)[in.draw];
    float alpha = coverage(sdf(in.local, float4(draw.bounds), octara_draw_cutout_radii(draw)));
    alpha *= in.opacity * clip_coverage(frame, masks, draw.clip_chain_id, target.clip_stop, in.logical);
    if (alpha <= 0.0f) {
        discard_fragment();
    }
    return half4(half(alpha), 0.0h, 0.0h, half(alpha));
}
