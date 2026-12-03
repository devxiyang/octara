#include "frame_assets.h"

struct FrameVertex {
    float4 position [[position]];
    float2 local;
    float2 logical;
    float4 solid_rect [[flat]];
    float4 solid_ink [[flat]];
    float2 solid_pixel [[flat]];
    uint draw [[flat]];
    uint clip [[flat]];
    float opacity [[flat]];
    half text_strength [[flat]];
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
            return interpolate_ink(ink(a.color), ink(b.color),
                saturate((t - a.position) / max(b.position - a.position, 1.e-5f)), value.interpolation);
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

static bool axis_aligned(Transform2D t)
{
    return (t.m[1] == 0.0f && t.m[2] == 0.0f) || (t.m[0] == 0.0f && t.m[3] == 0.0f);
}

static bool whole_pixel_clip(
    constant FrameStreams &frame, uint clip, uint stop, float scale, thread float4 &bounds)
{
    device const ClipNode *nodes = stream<ClipNode>(frame, FRAME_STREAM_ClipNode);
    device const ClipShape *shapes = stream<ClipShape>(frame, FRAME_STREAM_ClipShape);
    device const Transform2D *transforms = stream<Transform2D>(frame, FRAME_STREAM_Transform);
    for (uint depth = 0u; depth < 8u && clip != CLIP_ROOT && clip != stop; ++depth) {
        const ClipNode node = nodes[clip];
        const ClipShape shape = shapes[node.shape_id];
        const Transform2D transform = transforms[node.transform_id];
        const float4 rect = float4(shape.rect);
        if (node.flags != 0u || any(float4(shape.radii) != 0.0f) || !axis_aligned(transform) || any(rect.xy >= rect.zw)) {
            return false;
        }
        const float2 a = to_target(transform, rect.xy);
        const float2 b = to_target(transform, rect.zw);
        const float4 edges = float4(min(a, b), max(a, b));
        const float4 pixels = edges * scale;
        if (any(abs(pixels - round(pixels)) > 1e-4f)) {
            return false;
        }
        bounds = float4(max(bounds.xy, edges.xy), min(bounds.zw, edges.zw));
        clip = node.parent_id;
    }
    return clip == CLIP_ROOT || clip == stop;
}

vertex FrameVertex octara_frame_vertex(
    constant FrameStreams &frame [[buffer(0)]], constant FrameTarget &target [[buffer(1)]],
    uint vertex_id [[vertex_id]], uint instance_id [[instance_id]])
{
    constexpr float2 corners[] = { float2(0, 0), float2(0, 1), float2(1, 0), float2(1, 0), float2(0, 1), float2(1, 1) };
    DrawItem draw = stream<DrawItem>(frame, FRAME_STREAM_Draw)[instance_id];
    Transform2D t = stream<Transform2D>(frame, FRAME_STREAM_Transform)[draw.transform_id];
    float4 bounds = float4(draw.bounds);
    const bool plain_quad = draw.kind == FRAME_DRAW_Quad && octara_draw_quad_flags(draw) == 0u
        && octara_draw_quad_border_width(draw) == 0.0f && all(octara_draw_quad_radii(draw) == 0.0f);
    uint clip_id = draw.clip_chain_id;
    float2 solid_pixel = 0.0f;
    if (plain_quad && axis_aligned(t)) {
        const float2 lengths = float2(abs(t.m[0]) + abs(t.m[1]), abs(t.m[2]) + abs(t.m[3]));
        solid_pixel = max(1.0f / (lengths * target.scale), 1e-6f);
        if (clip_id != CLIP_ROOT && clip_id != target.clip_stop) {
            const float2 a = to_target(t, bounds.xy);
            const float2 b = to_target(t, bounds.zw);
            float4 visible = float4(min(a, b), max(a, b));
            if (whole_pixel_clip(frame, clip_id, target.clip_stop, target.scale, visible)) {
                const float2 lo = to_local(t, visible.xy);
                const float2 hi = to_local(t, visible.zw);
                bounds = any(visible.xy >= visible.zw) ? float4(lo, lo) : float4(min(lo, hi), max(lo, hi));
                clip_id = CLIP_ROOT;
            }
        }
    }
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
    const float4 color = ink(draw.color);
    const uint flags = draw.kind == FRAME_DRAW_Glyph ? octara_draw_glyph_flags(draw) : octara_draw_curve_fill_flags(draw);
    const bool text = (draw.kind == FRAME_DRAW_Glyph && (flags & GLYPH_STEM_DARKEN))
        || (draw.kind == FRAME_DRAW_Curve && (flags & CURVE_TEXT_STEM_DARKEN));
    float strength = 0.0f;
    if (text) {
        float3 rgb = color.rgb / max(color.a, 1e-5f);
        float luma = saturate(dot(rgb, float3(0.2126f, 0.7152f, 0.0722f)));
        const float ppem = float(flags >> TEXT_PPEM_SHIFT) / 256.0f;
        const float fade = 1.0f - smoothstep(14.0f, 42.0f, ppem);
        strength = (1.10f - 1.75f * sqrt(luma)) * target.text_contrast * fade;
    }
    return { float4(clip, depth, 1.0f), local, logical, float4(draw.bounds), color, solid_pixel,
             instance_id, clip_id, t.opacity, half(strength) };
}

static float text_coverage(float coverage, float strength)
{
    return coverage * (1.0f + max(strength, 0.0f)) / (1.0f + max(-strength, 0.0f) + strength * coverage);
}

fragment half4 octara_frame_fragment(FrameVertex in [[stage_in]], constant FrameStreams &frame [[buffer(0)]],
    constant FrameTarget &target [[buffer(1)]], constant FrameResources &assets [[buffer(2)]], constant FrameMasks &masks [[buffer(3)]])
{
    float alpha = in.opacity * clip_coverage(frame, masks, in.clip, target.clip_stop, in.logical);
    if (in.solid_pixel.x > 0.0f) {
        return display_color(in.solid_ink * (alpha * box_coverage(in.local, in.solid_rect, in.solid_pixel)));
    }
    DrawItem draw = stream<DrawItem>(frame, FRAME_STREAM_Draw)[in.draw];
    float4 rect = float4(draw.bounds);
    float4 color = in.solid_ink;
    float2 uv = (in.local - rect.xy) / max(rect.zw - rect.xy, 1e-7f);
    switch (draw.kind) {
    case FRAME_DRAW_Curve: {
        float4 outline = octara_draw_curve_curve_bounds(draw);
        float2 local = mix(outline.xy, outline.zw, uv);
        float coverage = analytic_coverage(frame, assets, draw, local);
        return display_color(color * (alpha * text_coverage(coverage, in.text_strength)));
    }
    case FRAME_DRAW_Glyph: {
        float2 sample = mix(octara_draw_glyph_uv_min(draw), octara_draw_glyph_uv_max(draw), uv);
        float coverage = atlas_coverage(assets, draw, sample);
        return display_color(color * (alpha * text_coverage(coverage, in.text_strength)));
    }
    case FRAME_DRAW_Image: {
        float2 sample = mix(octara_draw_image_uv_min(draw), octara_draw_image_uv_max(draw), uv);
        return display_color(color * image_color(frame, assets, draw, sample) * alpha);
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
        float outer = quad_coverage(in.local, rect, radii);
        float border_width = octara_draw_quad_border_width(draw);
        if (border_width > 0.0f) {
            float4 inner_rect = rect + float4(border_width, border_width, -border_width, -border_width);
            float inner = any(inner_rect.xy >= inner_rect.zw)
                ? 0.0f : min(outer, quad_coverage(in.local, inner_rect, max(radii - border_width, 0.0f)));
            color = color * inner + ink(octara_draw_quad_border_color(draw)) * (outer - inner);
        } else {
            color *= outer;
        }
    }
    return display_color(color * alpha);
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
