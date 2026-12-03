// Coverage is integrated along both axes of the banded quadratic outline.
// Root eligibility is classified strictly from shifted endpoint signs (Slug method)
// so adjoining curves sharing a vertex always agree on whether the ray crossed it,
// preventing single-scanline winding leaks at horizontal caps and tangent seams.

static float ray_contribution(float t, float2 p0, float2 a, float2 b, float pixel, float sign_dir, thread float &weight)
{
    t = saturate(t);
    float x = (a.x * t - 2.0f * b.x) * t + p0.x;
    float coverage = saturate(0.5f + x / pixel);
    weight = max(weight, 4.0f * coverage * (1.0f - coverage));
    return sign_dir * coverage;
}

static float curve_crossings(float2 point, float2 start, float2 control, float2 end, float pixel, thread float &weight)
{
    float2 p0 = start - point;
    float2 p1 = control - point;
    float2 p2 = end - point;
    uint code = (p0.y > 0.0f ? 1u : 0u) | (p1.y > 0.0f ? 2u : 0u) | (p2.y > 0.0f ? 4u : 0u);
    if (code == 0u || code == 7u) {
        return 0.0f;
    }
    bool use_t1 = ((0x2Eu >> code) & 1u) != 0u;
    bool use_t2 = ((0x74u >> code) & 1u) != 0u;

    float2 a = p0 - 2.0f * p1 + p2;
    float2 b = p0 - p1;
    float discriminant = p1.y * p1.y - p0.y * p2.y;
    if (use_t1 && use_t2 && discriminant <= 0.0f) {
        return 0.0f;
    }
    float d = sqrt(max(discriminant, 0.0f));
    float t1;
    float t2;
    if (abs(a.y) <= abs(b.y) * 1e-4f) {
        t1 = p0.y / (2.0f * b.y);
        t2 = t1;
    } else if (b.y >= 0.0f) {
        float q = b.y + d;
        t1 = q > 0.0f ? (p0.y / q) : 0.0f;
        t2 = q / a.y;
    } else {
        float q = b.y - d;
        t1 = q / a.y;
        t2 = p0.y / q;
    }

    float sum = 0.0f;
    if (use_t1) {
        sum += ray_contribution(t1, p0, a, b, pixel, -1.0f, weight);
    }
    if (use_t2) {
        sum += ray_contribution(t2, p0, a, b, pixel, 1.0f, weight);
    }
    return sum;
}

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
