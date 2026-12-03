#ifndef OCTARA_VIDEO_GLSL
#define OCTARA_VIDEO_GLSL
vec3 video_eotf(vec3 v, uint transfer)
{
    v = max(v, 0.0f);
    if (transfer == 1u) {
        return mix(v / 12.92f, pow((v + 0.055f) / 1.055f, vec3(2.4f)), greaterThanEqual(v, vec3(0.04045f)));
    }
    if (transfer == 2u) {
        return v;
    }
    if (transfer == 3u) {
        const vec3 root = pow(v, vec3(1.0f / 78.84375f));
        const vec3 ratio = max(root - 0.8359375f, 0.0f) / max(18.8515625f - 18.6875f * root, 1e-6f);
        return pow(ratio, vec3(1.0f / 0.1593017578125f)) * (10000.0f / 203.0f);
    }
    if (transfer == 4u) {
        return mix(v * v / 3.0f, (exp((v - 0.55991073f) / 0.17883277f) + 0.28466892f) / 12.0f, greaterThanEqual(v, vec3(0.5f)));
    }
    return mix(v / 4.5f, pow((v + 0.099f) / 1.099f, vec3(1.0f / 0.45f)), greaterThanEqual(v, vec3(0.081f)));
}

vec3 video_rgb(float y, vec2 chroma, uint flags)
{
    const bool ten_bit = (flags & 8u) != 0;
    const bool full_range = (flags & 4u) != 0;
    const float code = ten_bit ? 1023.0f : 255.0f;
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
    vec3 rgb = video_eotf(vec3(r, g, b), (flags >> 4) & 7u);

    const uint primaries = (flags >> 7) & 3u;
    if (primaries == 1u) {
        const mat3 p3 = mat3(vec3(1.224940f, -0.042056f, -0.019638f),
                                   vec3(-0.224940f, 1.042056f, -0.078636f),
                                   vec3(0.0f, 0.0f, 1.098274f));
        rgb = p3 * rgb;
    } else if (primaries == 2u) {
        const mat3 bt2020 = mat3(vec3(1.660491f, -0.124550f, -0.018151f),
                                       vec3(-0.587641f, 1.132900f, -0.100579f),
                                       vec3(-0.072850f, -0.008349f, 1.118730f));
        rgb = bt2020 * rgb;
    }
    return rgb;
}

#endif
