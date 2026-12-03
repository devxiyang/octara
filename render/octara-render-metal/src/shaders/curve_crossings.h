#pragma once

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
