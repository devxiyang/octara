static int crossing(float t, float2 relative, float2 linear, float2 quadratic)
{
    if (t < 0.0f || t >= 1.0f) {
        return 0;
    }
    if (relative.x + t * (linear.x + t * quadratic.x) <= 0.0f) {
        return 0;
    }
    float direction = linear.y + 2.0f * quadratic.y * t;
    return direction > 0.0f ? 1 : (direction < 0.0f ? -1 : 0);
}

static int curve_winding(float2 p, device const QuadraticBezier &curve)
{
    float2 start = float2(curve.start);
    float2 control = float2(curve.control);
    float2 end = float2(curve.end);
    float2 relative = start - p;
    float2 linear = 2.0f * (control - start);
    float2 quadratic = start - 2.0f * control + end;
    if (max(max(start.x, control.x), end.x) <= p.x) {
        return 0;
    }
    if (abs(quadratic.y) < 1e-7f) {
        return abs(linear.y) < 1e-7f ? 0 : crossing(-relative.y / linear.y, relative, linear, quadratic);
    }
    float determinant = linear.y * linear.y - 4.0f * quadratic.y * relative.y;
    if (determinant <= 0.0f) {
        return 0;
    }
    float q = -0.5f * (linear.y + copysign(sqrt(determinant), linear.y));
    return crossing(q / quadratic.y, relative, linear, quadratic) + crossing(relative.y / q, relative, linear, quadratic);
}

static bool inside_curve(device const CurveTable &table, CurvePayload prim, float2 p)
{
    float4 rect = float4(prim.rect);
    if (any(p < rect.xy) || any(p > rect.zw)) {
        return false;
    }
    uint band_index = min(uint(((p.y - rect.y) / (rect.w - rect.y)) * float(prim.band_count)), prim.band_count - 1);
    device const CurveBand &band = reinterpret_cast<device const CurveBand *>(table.bands_ptr)[prim.first_band + band_index];
    device const uint *indices = reinterpret_cast<device const uint *>(table.indices_ptr);
    device const QuadraticBezier *curves = reinterpret_cast<device const QuadraticBezier *>(table.curves_ptr);
    int sum = 0;
    for (uint i = 0; i < band.index_count; ++i) {
        sum += curve_winding(p, curves[indices[band.first_index + i]]);
    }
    return (prim.flags & 1u) ? ((sum & 1) != 0) : (sum != 0);
}

static half curve_coverage(device const SceneRoot &root, Primitive prim, device const WorldSpatial &world, float2 point)
{
    CurvePayload payload = {
        packed_float4(rect_for(prim)), prim.payload.words[4], prim.payload.words[5], prim.payload.words[6], prim.payload.words[7],
    };
    device const CurveTable &table = *reinterpret_cast<device const CurveTable *>(root.curve_bands_ptr);
    float2 p = (point - float2(world.world_origin)) / float2(world.world_scale);
    float2 step = 0.25f / (root.scale_factor * float2(world.world_scale));
    return 0.25h * (
        half(inside_curve(table, payload, p + step)) + half(inside_curve(table, payload, p - step)) +
        half(inside_curve(table, payload, p + float2(step.x, -step.y))) + half(inside_curve(table, payload, p + float2(-step.x, step.y)))
    );
}
