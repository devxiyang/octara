
struct CrossfadeParams {
    float4 output; // world origin, old/current scale ratio, progress
    float4 old_rect;
    float4 new_rect;
};

static float4 crossfade_sample(texture2d<float> source, sampler filtering, float2 world, float4 rect) {
    const float2 local = world - rect.xy;
    if (any(local < 0.0f) || any(local >= rect.zw)) {
        return float4(0.0f);
    }
    return source.sample(filtering, local / rect.zw, level(0));
}

fragment float4 crossfade_fragment(
    float4 position [[position]], constant CrossfadeParams& params [[buffer(0)]],
    texture2d<float> old_image [[texture(0)]], texture2d<float> new_image [[texture(1)]], sampler filtering [[sampler(3)]]
) {
    const float2 world = position.xy + params.output.xy;
    const float4 old_color = crossfade_sample(old_image, filtering, world * params.output.z, params.old_rect);
    const float4 new_color = crossfade_sample(new_image, filtering, world, params.new_rect);
    return mix(old_color, new_color, params.output.w);
}
