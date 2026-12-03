#pragma once

#include "scene_read.h"
#include "media_render.h"

struct BackdropColor {
    half4 rgba [[color(0), raster_order_group(0)]];
};

#include "backdrop_grade.h"

static BackdropParameters backdrop_parameters(device const SceneRoot &root, Primitive prim)
{
    uint slot = prim.payload.words[7];
    if (slot != 0u) {
        return reinterpret_cast<device const BackdropParameters *>(root.backdrop_parameters_ptr)[slot - 1u];
    }
    BackdropParameters result = {};
    result.saturation = 1.0f;
    result.contrast = 1.0f;
    return result;
}

static BackdropGrade make_backdrop_grade(Primitive prim, BackdropParameters parameters)
{
    uint rgba = prim.payload.words[4];
    half4 tint = half4(rgba & 255u, (rgba >> 8u) & 255u, (rgba >> 16u) & 255u, rgba >> 24u) / 255.0h;
    tint.rgb = select(tint.rgb / 12.92h, pow((tint.rgb + 0.055h) / 1.055h, half3(2.4h)), tint.rgb >= 0.04045h) * tint.a;
    return {
        display_color(tint),
        half4(parameters.saturation, parameters.contrast, parameters.vibrancy, parameters.grain),
        half2(parameters.highlight, parameters.chromatic),
        prim.payload.words[6],
    };
}

static float backdrop_distance(float2 p, float4 rect, float4 radii)
{
    float2 extent = max((rect.zw - rect.xy) * 0.5f, 0.0f);
    p -= (rect.xy + rect.zw) * 0.5f;
    float radius = p.y < 0.0f ? (p.x < 0.0f ? radii.x : radii.y) : (p.x < 0.0f ? radii.w : radii.z);
    radius = clamp(radius, 0.0f, min(extent.x, extent.y));
    float2 q = abs(p) - extent + radius;
    return length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - radius;
}
