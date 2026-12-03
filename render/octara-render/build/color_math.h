#ifndef OCTARA_COLOR_MATH
#define OCTARA_COLOR_MATH

#ifdef __METAL_VERSION__
#define COLOR_INLINE static
#define COLOR_VEC2 float2
#define COLOR_VEC3 float3
#define COLOR_VEC4 float4
#define COLOR_ATAN2 atan2
#else
#define COLOR_INLINE
#define COLOR_VEC2 vec2
#define COLOR_VEC3 vec3
#define COLOR_VEC4 vec4
#define COLOR_ATAN2 atan
#endif

COLOR_INLINE bool in_unit_gamut(COLOR_VEC3 rgb) {
#ifdef __METAL_VERSION__
    return all(rgb >= 0.0f) && all(rgb <= 1.0f);
#else
    return all(greaterThanEqual(rgb, COLOR_VEC3(0.0f))) && all(lessThanEqual(rgb, COLOR_VEC3(1.0f)));
#endif
}

COLOR_INLINE COLOR_VEC3 linear_to_oklab(COLOR_VEC3 rgb) {
    COLOR_VEC3 lms = COLOR_VEC3(dot(rgb, COLOR_VEC3(0.41222146f, 0.53633255f, 0.051445995f)),
        dot(rgb, COLOR_VEC3(0.2119035f, 0.6806995f, 0.10739696f)),
        dot(rgb, COLOR_VEC3(0.08830246f, 0.28171885f, 0.6299787f)));
    lms = sign(lms) * pow(abs(lms), COLOR_VEC3(1.0f / 3.0f));
    return COLOR_VEC3(dot(lms, COLOR_VEC3(0.21045426f, 0.7936178f, -0.004072047f)),
        dot(lms, COLOR_VEC3(1.9779985f, -2.4285922f, 0.4505937f)),
        dot(lms, COLOR_VEC3(0.025904037f, 0.78277177f, -0.80867577f)));
}

COLOR_INLINE COLOR_VEC3 oklab_to_linear(COLOR_VEC3 lab) {
    COLOR_VEC3 lms = COLOR_VEC3(dot(lab, COLOR_VEC3(1.0f, 0.39633778f, 0.21580376f)),
        dot(lab, COLOR_VEC3(1.0f, -0.105561346f, -0.06385417f)),
        dot(lab, COLOR_VEC3(1.0f, -0.08948418f, -1.2914855f)));
    lms = lms * lms * lms;
    return COLOR_VEC3(dot(lms, COLOR_VEC3(4.0767417f, -3.3077116f, 0.23096994f)),
        dot(lms, COLOR_VEC3(-1.268438f, 2.6097574f, -0.34131938f)),
        dot(lms, COLOR_VEC3(-0.0041960863f, -0.7034186f, 1.7076147f)));
}

COLOR_INLINE COLOR_VEC3 linear_to_p3(COLOR_VEC3 rgb) {
    return COLOR_VEC3(dot(rgb, COLOR_VEC3(0.82259287f, 0.17753395f, 0.0f)),
        dot(rgb, COLOR_VEC3(0.03319951f, 0.96678350f, 0.0f)),
        dot(rgb, COLOR_VEC3(0.01708535f, 0.07239572f, 0.91030148f)));
}

COLOR_INLINE COLOR_VEC4 interpolate_ink(COLOR_VEC4 a, COLOR_VEC4 b, float t, uint space) {
    if (t <= 0.0f) { return a; }
    if (t >= 1.0f) { return b; }
    if (space == GRADIENT_SPACE_LINEAR) { return mix(a, b, t); }
    float alpha = a.a + (b.a - a.a) * t;
    if (alpha <= 0.0f) { return COLOR_VEC4(0.0f); }
    COLOR_VEC3 start = linear_to_oklab(a.a > 0.0f ? a.rgb / a.a : COLOR_VEC3(0.0f));
    COLOR_VEC3 end = linear_to_oklab(b.a > 0.0f ? b.rgb / b.a : COLOR_VEC3(0.0f));
    float weight = b.a * t / alpha;
    COLOR_VEC3 lab = mix(start, end, weight);
    if (space == GRADIENT_SPACE_OKLCH) {
        const float pi = 3.141592653589793f;
        COLOR_VEC2 chroma = COLOR_VEC2(length(start.yz), length(end.yz));
        float h0 = chroma.x > 1.e-5f ? COLOR_ATAN2(start.z, start.y) : 0.0f;
        float h1 = chroma.y > 1.e-5f ? COLOR_ATAN2(end.z, end.y) : h0;
        if (chroma.x <= 1.e-5f) { h0 = h1; }
        float delta = h1 - h0;
        delta -= 2.0f * pi * floor((delta + pi) / (2.0f * pi));
        float hue = h0 + delta * t;
        lab.yz = mix(chroma.x, chroma.y, weight) * COLOR_VEC2(cos(hue), sin(hue));
    }
    return COLOR_VEC4(oklab_to_linear(lab) * alpha, alpha);
}

COLOR_INLINE bool within_gamut_jnd(COLOR_VEC3 lab, COLOR_VEC3 clipped) {
    COLOR_VEC3 error = lab - linear_to_oklab(clipped);
    return dot(error, error) <= 0.02f * 0.02f;
}

// Oklab chroma compression with the CSS Color 4 local MINDE threshold.
COLOR_INLINE COLOR_VEC4 sdr_gamut_map(COLOR_VEC4 ink) {
    if (ink.a <= 0.0f) { return COLOR_VEC4(0.0f); }
#ifdef __METAL_VERSION__
    if (all(ink.rgb >= 0.0f) && all(ink.rgb <= ink.a)) { return ink; }
#else
    if (all(greaterThanEqual(ink.rgb, COLOR_VEC3(0.0f))) && all(lessThanEqual(ink.rgb, COLOR_VEC3(ink.a)))) { return ink; }
#endif
    COLOR_VEC3 rgb = ink.rgb / ink.a;
    COLOR_VEC3 lab = linear_to_oklab(rgb);
    if (lab.x <= 0.0f) { return COLOR_VEC4(COLOR_VEC3(0.0f), ink.a); }
    if (lab.x >= 1.0f) { return COLOR_VEC4(ink.a); }
    COLOR_VEC3 clipped = clamp(rgb, 0.0f, 1.0f);
    if (within_gamut_jnd(lab, clipped)) { return COLOR_VEC4(clipped * ink.a, ink.a); }
    float lo = 0.0f;
    float hi = 1.0f;
    for (int step = 0; step < 13; ++step) {
        float mid = (lo + hi) * 0.5f;
        COLOR_VEC3 candidate = COLOR_VEC3(lab.x, lab.yz * mid);
        rgb = oklab_to_linear(candidate);
        if (in_unit_gamut(rgb) || within_gamut_jnd(candidate, clamp(rgb, 0.0f, 1.0f))) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    rgb = clamp(oklab_to_linear(COLOR_VEC3(lab.x, lab.yz * lo)), 0.0f, 1.0f);
    return COLOR_VEC4(rgb * ink.a, ink.a);
}

#undef COLOR_INLINE
#undef COLOR_VEC2
#undef COLOR_VEC3
#undef COLOR_VEC4
#undef COLOR_ATAN2

#endif
