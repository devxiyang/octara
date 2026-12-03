#pragma once

#include "curve_crossings.h"

static float2 axis_coverage(device const CurveTable &table, CurvePayload shape, float2 p, float pixel, bool vertical)
{
    float4 bounds = float4(shape.rect);
    if (vertical) {
        p = p.yx;
        bounds = bounds.yxwz;
    }
    if (p.y < bounds.y || p.y > bounds.w || shape.band_count == 0u) {
        return float2(0.0f);
    }

    float scale = float(shape.band_count) / max(bounds.w - bounds.y, 1e-7f);
    uint band = min(uint((p.y - bounds.y) * scale), shape.band_count - 1u);
    uint first = shape.first_band + (vertical ? shape.band_count : 0u);
    device const CurveBand &descriptor = reinterpret_cast<device const CurveBand *>(table.bands_ptr)[first + band];
    device const uint *indices = reinterpret_cast<device const uint *>(table.indices_ptr);
    device const QuadraticBezier *curves = reinterpret_cast<device const QuadraticBezier *>(table.curves_ptr);
    float sum = 0.0f;
    float weight = 0.0f;
    for (uint i = 0; i < descriptor.index_count; ++i) {
        device const QuadraticBezier &curve = curves[indices[descriptor.first_index + i]];
        float2 start = float2(curve.start);
        float2 control = float2(curve.control);
        float2 end = float2(curve.end);
        if (vertical) {
            start = start.yx;
            control = control.yx;
            end = end.yx;
        }
        if (max(max(start.x, control.x), end.x) < p.x - 0.5f * pixel) {
            break;
        }
        sum += curve_crossings(p, start, control, end, pixel, weight);
    }
    float absolute = abs(sum);
    float coverage = (shape.flags & 1u) != 0u ? 1.0f - abs(1.0f - fmod(absolute, 2.0f)) : saturate(absolute);
    return float2(coverage, weight);
}

static half curve_coverage(device const CurveTable &table, CurvePayload shape, float2 p)
{
    float2 pixel = max(fwidth(p), 1e-7f);
    float2 horizontal = axis_coverage(table, shape, p, pixel.x, false);
    float2 vertical = axis_coverage(table, shape, p, pixel.y, true);
    float weight = horizontal.y + vertical.y;
    if (weight > 1e-5f) {
        return half((horizontal.x * horizontal.y + vertical.x * vertical.y) / weight);
    }
    return half(0.5f * (horizontal.x + vertical.x));
}
