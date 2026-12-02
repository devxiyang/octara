// Coverage is integrated along both axes of the banded quadratic outline.

static float ray_crossing(float t, float2 p, float2 linear, float2 quadratic, float pixel, thread float &weight)
{
    if (t < 0.0f || t >= 1.0f) {
        return 0.0f;
    }
    float x = p.x + t * (linear.x + t * quadratic.x);
    float direction = linear.y + 2.0f * quadratic.y * t;
    if (abs(direction) < 1e-7f) {
        return 0.0f;
    }
    float coverage = saturate(0.5f + x / pixel);
    weight = max(weight, 4.0f * coverage * (1.0f - coverage));
    return copysign(coverage, direction);
}

static float curve_crossings(float2 point, float2 start, float2 control, float2 end, float pixel, thread float &weight)
{
    float2 relative = start - point;
    float2 linear = 2.0f * (control - start);
    float2 quadratic = start - 2.0f * control + end;
    if (abs(quadratic.y) < 1e-7f) {
        return abs(linear.y) < 1e-7f ? 0.0f : ray_crossing(-relative.y / linear.y, relative, linear, quadratic, pixel, weight);
    }
    float determinant = linear.y * linear.y - 4.0f * quadratic.y * relative.y;
    if (determinant <= 0.0f) {
        return 0.0f;
    }
    float q = -0.5f * (linear.y + copysign(sqrt(determinant), linear.y));
    return ray_crossing(q / quadratic.y, relative, linear, quadratic, pixel, weight)
         + ray_crossing(relative.y / q, relative, linear, quadratic, pixel, weight);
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
