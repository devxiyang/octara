#pragma once
#include <metal_stdlib>
using namespace metal;
#include "frame_abi.h"
#include "media_render.h"

struct alignas(16) FrameStreams {
    ulong addresses[11];
    ulong _pad;
};
static_assert(sizeof(FrameStreams) == 96, "direct stream bindings");

struct alignas(16) FrameTarget {
    packed_float2 origin_px;
    packed_float2 extent_px;
    float scale;
    uint clip_stop;
    float text_contrast;
    uint _pad;
};
static_assert(sizeof(FrameTarget) == 32, "direct target uniforms");

template<typename T>
static device const T *stream(constant FrameStreams &frame, uint index)
{
    return reinterpret_cast<device const T *>(frame.addresses[index]);
}

static float2 to_target(Transform2D t, float2 p)
{
    return float2(t.m[0] * p.x + t.m[2] * p.y + t.m[4], t.m[1] * p.x + t.m[3] * p.y + t.m[5]);
}

static float2 to_local(Transform2D t, float2 p)
{
    p -= float2(t.m[4], t.m[5]);
    float inverse = 1.0f / (t.m[0] * t.m[3] - t.m[1] * t.m[2]);
    return float2(t.m[3] * p.x - t.m[2] * p.y, -t.m[1] * p.x + t.m[0] * p.y) * inverse;
}

static float sdf(float2 point, float4 rect, float4 radii)
{
    float2 extent = max((rect.zw - rect.xy) * 0.5f, 0.0f);
    float2 p = point - (rect.xy + rect.zw) * 0.5f;
    float radius = p.y < 0.0f ? (p.x < 0.0f ? radii.x : radii.y) : (p.x < 0.0f ? radii.w : radii.z);
    radius = clamp(radius, 0.0f, min(extent.x, extent.y));
    float2 q = abs(p) - extent + radius;
    return length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - radius;
}

static float coverage(float distance)
{
    return saturate(0.5f - distance / max(fwidth(distance), 1e-6f));
}

static float box_coverage(float2 point, float4 rect, float2 pixel)
{
    const float2 half_pixel = pixel * 0.5f;
    const float2 overlap = max(min(rect.zw, point + half_pixel) - max(rect.xy, point - half_pixel), 0.0f);
    const float2 alpha = saturate(overlap / pixel);
    return alpha.x * alpha.y;
}

static float quad_coverage(float2 point, float4 rect, float4 radii)
{
    const float2 dx = abs(dfdx(point));
    const float2 dy = abs(dfdy(point));
    const bool axis_aligned = (dx.y + dy.x <= 1e-6f) || (dx.x + dy.y <= 1e-6f);
    if (axis_aligned && all(radii == 0.0f)) {
        return box_coverage(point, rect, max(dx + dy, 1e-6f));
    }
    return coverage(sdf(point, rect, radii));
}

static float analytic_clip(constant FrameStreams &frame, uint clip, uint stop, float2 point, uint limit)
{
    device const ClipNode *nodes = stream<ClipNode>(frame, FRAME_STREAM_ClipNode);
    device const ClipShape *shapes = stream<ClipShape>(frame, FRAME_STREAM_ClipShape);
    device const Transform2D *transforms = stream<Transform2D>(frame, FRAME_STREAM_Transform);
    float alpha = 1.0f;
    while (clip != CLIP_ROOT && clip != stop && limit != 0u) {
        --limit;
        ClipNode node = nodes[clip];
        ClipShape shape = shapes[node.shape_id];
        float2 local = to_local(transforms[node.transform_id], point);
        float4 rect = float4(shape.rect);
        float distance;
        if (node.flags & CLIP_X_ONLY) {
            distance = max(rect.x - local.x, local.x - rect.z);
        } else if (node.flags & CLIP_Y_ONLY) {
            distance = max(rect.y - local.y, local.y - rect.w);
        } else {
            distance = sdf(local, rect, float4(shape.radii));
        }
        alpha = min(alpha, coverage(distance));
        const float feather = float(CLIP_FEATHER_WIDTH);
        if (node.flags & CLIP_FEATHER_TOP) { alpha = min(alpha, smoothstep(0.0f, feather, local.y - rect.y)); }
        if (node.flags & CLIP_FEATHER_BOTTOM) { alpha = min(alpha, smoothstep(0.0f, feather, rect.w - local.y)); }
        if (node.flags & CLIP_FEATHER_LEFT) { alpha = min(alpha, smoothstep(0.0f, feather, local.x - rect.x)); }
        if (node.flags & CLIP_FEATHER_RIGHT) { alpha = min(alpha, smoothstep(0.0f, feather, rect.z - local.x)); }
        clip = node.parent_id;
    }
    return alpha;
}

struct alignas(16) FrameMasks {
    ulong table;
    uint count;
    float scale;
};
static_assert(sizeof(FrameMasks) == 16, "frame clip mask bindings");

struct ClipMaskEntry {
    texture2d<half, access::read> texture;
    uint clip;
    uint stop;
};
static_assert(sizeof(ClipMaskEntry) == 16, "clip coverage table stride");

static float clip_coverage(constant FrameStreams &frame, constant FrameMasks &masks, uint clip, uint stop, float2 point)
{
    if (clip == CLIP_ROOT || clip == stop) {
        return 1.0f;
    }
    device const ClipMaskEntry *entries = reinterpret_cast<device const ClipMaskEntry *>(masks.table);
    uint first = 0u;
    uint last = masks.count;
    while (first < last) {
        uint middle = first + (last - first) / 2u;
        if (entries[middle].clip < clip || (entries[middle].clip == clip && entries[middle].stop < stop)) {
            first = middle + 1u;
        } else {
            last = middle;
        }
    }
    if (first < masks.count && entries[first].clip == clip && entries[first].stop == stop) {
        return float(entries[first].texture.read(uint2(max(point * masks.scale, 0.0f))).r);
    }
    return analytic_clip(frame, clip, stop, point, 8u);
}

static float4 ink(uint2 packed)
{
    return float4(float2(as_type<half2>(packed.x)), float2(as_type<half2>(packed.y)));
}
