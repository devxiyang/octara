#pragma once

#include <metal_stdlib>
using namespace metal;

constant bool output_display_p3 [[function_constant(0)]];

static half4 display_color(half4 rgba)
{
    if (!output_display_p3) {
        return rgba;
    }
    const half3x3 to_p3 = half3x3(
        half3(0.822593h, 0.033200h, 0.017085h),
        half3(0.177534h, 0.966784h, 0.072396h),
        half3(0.0h, 0.0h, 0.910301h));
    return half4(to_p3 * rgba.rgb, rgba.a);
}

static float3 video_eotf(float3 v, uint transfer)
{
    v = max(v, 0.0f);
    if (transfer == 1u) {
        return select(v / 12.92f, pow((v + 0.055f) / 1.055f, float3(2.4f)), v >= 0.04045f);
    }
    if (transfer == 2u) {
        return v;
    }
    if (transfer == 3u) {
        const float3 root = pow(v, float3(1.0f / 78.84375f));
        const float3 ratio = max(root - 0.8359375f, 0.0f) / max(18.8515625f - 18.6875f * root, 1e-6f);
        return pow(ratio, float3(1.0f / 0.1593017578125f)) * (10000.0f / 203.0f);
    }
    if (transfer == 4u) {
        return select(v * v / 3.0f, (exp((v - 0.55991073f) / 0.17883277f) + 0.28466892f) / 12.0f, v >= 0.5f);
    }
    return select(v / 4.5f, pow((v + 0.099f) / 1.099f, float3(1.0f / 0.45f)), v >= 0.081f);
}

static half3 video_rgb(float y, float2 chroma, uint flags)
{
    const bool ten_bit = (flags & 8u) != 0;
    const bool full_range = (flags & 4u) != 0;
    const float code = ten_bit ? 65535.0f / 64.0f : 255.0f;
    const float depth = ten_bit ? 4.0f : 1.0f;
    const float maximum = ten_bit ? 1023.0f : 255.0f;
    y *= code;
    chroma = chroma * code - 128.0f * depth;
    y = full_range ? y / maximum : (y - 16.0f * depth) / (219.0f * depth);
    chroma /= full_range ? maximum : 224.0f * depth;

    const uint matrix = flags & 3u;
    const float kr = matrix == 2u ? 0.2627f : (matrix == 0u ? 0.299f : 0.2126f);
    const float kb = matrix == 2u ? 0.0593f : (matrix == 0u ? 0.114f : 0.0722f);
    const float r = y + 2.0f * (1.0f - kr) * chroma.y;
    const float b = y + 2.0f * (1.0f - kb) * chroma.x;
    const float g = (y - kr * r - kb * b) / (1.0f - kr - kb);
    float3 rgb = video_eotf(float3(r, g, b), (flags >> 4) & 7u);

    const uint primaries = (flags >> 7) & 3u;
    if (primaries == 1u) {
        const float3x3 p3 = float3x3(float3(1.224940f, -0.042056f, -0.019638f),
                                   float3(-0.224940f, 1.042056f, -0.078636f),
                                   float3(0.0f, 0.0f, 1.098274f));
        rgb = p3 * rgb;
    } else if (primaries == 2u) {
        const float3x3 bt2020 = float3x3(float3(1.660491f, -0.124550f, -0.018151f),
                                       float3(-0.587641f, 1.132900f, -0.100579f),
                                       float3(-0.072850f, -0.008349f, 1.118730f));
        rgb = bt2020 * rgb;
    }
    return half3(rgb);
}
