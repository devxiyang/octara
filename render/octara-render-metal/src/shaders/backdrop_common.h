#pragma once

#include "scene_read.h"
#include "media_render.h"

struct BackdropColor {
    half4 rgba [[color(0), raster_order_group(0)]];
};

struct BackdropGrade {
    half4 tint;
    half4 levels;
    half2 detail;
    uint blend;
};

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

static half3 backdrop_blend(half3 backdrop, half3 tint, uint mode)
{
    switch (mode) {
    case 1u:
        return backdrop * tint;
    case 2u:
        return select(1.0h - 2.0h * (1.0h - backdrop) * (1.0h - tint), 2.0h * backdrop * tint, backdrop <= 0.5h);
    case 3u:
        return min(backdrop / max(1.0h - tint, 0.0005h), 1.0h);
    default:
        return tint;
    }
}

static half backdrop_noise(float2 pixel)
{
    uint2 coordinate = uint2(pixel);
    uint hash = coordinate.x * 1597334677u ^ coordinate.y * 3812015801u;
    hash = (hash ^ (hash >> 16u)) * 0x7feb352du;
    return half(float(hash & 65535u) / 65535.0f - 0.5f);
}

static half4 grade_backdrop(half4 source, BackdropGrade grade, float2 pixel, float2 uv, float distance)
{
    half3 straight = source.a > 0.0h ? source.rgb / source.a : half3(0.0h);
    half luma = dot(straight, half3(0.2126h, 0.7152h, 0.0722h));
    straight = mix(half3(luma), straight, grade.levels.x);
    straight = (straight - 0.5h) * grade.levels.y + 0.5h + grade.levels.z;
    straight += backdrop_noise(pixel) * grade.levels.w;
    half3 tint = grade.tint.a > 0.0h ? grade.tint.rgb / grade.tint.a : half3(0.0h);
    tint = mix(tint, backdrop_blend(straight, tint, grade.blend), source.a);
    half4 mixed = half4(straight * source.a, source.a) * (1.0h - grade.tint.a) + half4(tint, 1.0h) * grade.tint.a;
    half rim = half(exp2(-abs(distance) * 1.3f) * (1.0f - dot(uv, float2(0.35f, 0.65f)))) * grade.detail.x;
    return mix(mixed, half4(1.0h), saturate(rim));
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
