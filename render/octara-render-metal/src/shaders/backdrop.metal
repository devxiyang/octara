struct GlassInst {
    float4 rect;
    float4 radius;
    float4 unused;
    float opacity;
};

static_assert(sizeof(GlassInst) == 64, "MaterialInst stride");

struct GlassOptions {
    float4 tint;
    float4 grade; // saturation, contrast, vibrancy, grain
    float4 rim;   // highlight, chromatic fringe, tint blend mode, radius
};

struct GlassColor {
    half4 value [[color(0), raster_order_group(0)]];
};

struct GlassPixel {
    float2 local;
    float4 rect;
    float distance;
    float coverage;
};

static GlassPixel glass_pixel(
    DrawVertex v, constant Globals& globals, device const GlassInst* instances,
    device const ClipNode* clips, device const DrawInst* draws,
    constant CompositorSlot* spatials, device const ChunkHeader* chunks
) {
    DrawInst draw = draws[v.instance];
    GlassInst paint = instances[draw.payload];
    float2 world = v.position.xy + globals.origin;
    float2 local = world - draw_offset(draw, spatials, chunks);
    float distance = sd_round_rect(local, paint.rect, paint.radius);
    float mask = coverage(distance) * clip_coverage(world, draw, clips, spatials, chunks);
    return {local, paint.rect, distance, paint.opacity * mask};
}

static float noise_at(float2 pixel) {
    uint2 p = as_type<uint2>(int2(floor(pixel)));
    uint hash = p.x * 1597334677u ^ p.y * 3812015801u;
    hash = (hash ^ (hash >> 16u)) * 0x7feb352du;
    return float(hash & 0xffffu) * (1.0f / 65535.0f) - 0.5f;
}

static float3 glass_tint(float3 source, float3 tint, uint blend) {
    switch (blend) {
        case 1: return source * tint;
        case 2: return select(1.0f - 2.0f * (1.0f - source) * (1.0f - tint), 2.0f * source * tint, source <= 0.5f);
        case 3: return min(source / max(1.0f - tint, 0.0001f), 1.0f);
        default: return tint;
    }
}

static half4 shade_glass(
    half4 destination, float4 source, GlassPixel pixel, float2 world, constant GlassOptions& options
) {
    float3 straight = source.a > 0.0f ? source.rgb / source.a : float3(0.0f);
    float luma = dot(straight, float3(0.2126f, 0.7152f, 0.0722f));
    straight = mix(float3(luma), straight, options.grade.x);
    straight = (straight - 0.5f) * options.grade.y + (0.5f + options.grade.z);
    straight += noise_at(world) * options.grade.w;

    float tint_alpha = options.tint.a;
    uint blend = uint(options.rim.z);
    float3 tint = mix(options.tint.rgb, glass_tint(straight, options.tint.rgb, blend), source.a);
    float4 graded = float4(straight * source.a, source.a) * (1.0f - tint_alpha) + float4(tint, 1.0f) * tint_alpha;

    float2 uv = quad_uv(pixel.local, pixel.rect);
    float rim = exp2(-abs(pixel.distance) * 1.3f) * (1.0f - dot(uv, float2(0.35f, 0.65f))) * options.rim.x;
    graded = mix(graded, float4(1.0f), rim);
    return half4(mix(float4(destination), graded, pixel.coverage));
}

fragment GlassColor glass_pixel_fragment(
    DrawVertex v [[stage_in]], GlassColor current,
    constant Globals& globals [[buffer(0)]], device const GlassInst* instances [[buffer(2)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    constant GlassOptions& options [[buffer(11)]]
) {
    GlassPixel pixel = glass_pixel(v, globals, instances, clips, draws, spatials, chunks);
    return {shade_glass(current.value, float4(current.value), pixel, v.position.xy + globals.origin, options)};
}

constexpr sampler glass_sampler(coord::pixel, address::clamp_to_edge, filter::linear);

static float4 glass_sample(texture2d<float> source, float2 p, float4 bounds) {
    return source.sample(glass_sampler, clamp(p, bounds.xy + 0.5f, bounds.xy + bounds.zw - 0.5f));
}

fragment GlassColor glass_blur_fragment(
    DrawVertex v [[stage_in]], GlassColor current,
    constant Globals& globals [[buffer(0)]], device const GlassInst* instances [[buffer(2)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    constant GlassOptions& options [[buffer(11)]], constant float4& region [[buffer(12)]],
    texture2d<float> blurred [[texture(0)]]
) {
    GlassPixel pixel = glass_pixel(v, globals, instances, clips, draws, spatials, chunks);
    if (pixel.coverage <= 0.0f) {
        return current;
    }
    float2 sample_at = v.position.xy - region.xy;
    float4 bounds = float4(0.0f, 0.0f, region.zw);
    float4 sample = glass_sample(blurred, sample_at, bounds);
    float fringe = exp2(-abs(pixel.distance) * 0.35f) * options.rim.y;
    if (fringe > 0.0009765625f && options.rim.w >= 2.0f) {
        float2 uv = quad_uv(pixel.local, pixel.rect);
        float2 delta = (uv * 2.0f - 1.0f) * fringe;
        float red = glass_sample(blurred, sample_at + delta, bounds).r;
        float blue = glass_sample(blurred, sample_at - delta, bounds).b;
        sample.rb = sample.a > 0.0f ? float2(red, blue) : float2(0.0f);
    }
    return {shade_glass(current.value, sample, pixel, v.position.xy + globals.origin, options)};
}

struct KawaseStage {
    float4 source;
    float4 sampling; // source grid step, tap offset, destination offset in that grid
};

fragment float4 glass_down(
    float4 pixel [[position]], constant KawaseStage& stage [[buffer(0)]], texture2d<float> source [[texture(0)]]
) {
    float2 p = stage.source.xy + (pixel.xy + stage.sampling.zw) * stage.sampling.x;
    float tap = stage.sampling.y;
    float4 bounds = stage.source;
    return (4.0f * glass_sample(source, p, bounds)
        + glass_sample(source, p + float2(-tap, -tap), bounds)
        + glass_sample(source, p + float2( tap, -tap), bounds)
        + glass_sample(source, p + float2(-tap,  tap), bounds)
        + glass_sample(source, p + float2( tap,  tap), bounds)) * 0.125f;
}

static float4 glass_upsample(float2 pixel, constant KawaseStage& stage, texture2d<float> source) {
    float2 p = stage.source.xy + (pixel + stage.sampling.zw) * stage.sampling.x;
    float tap = stage.sampling.y;
    float4 bounds = stage.source;
    return (glass_sample(source, p + float2(-2.0f * tap, 0.0f), bounds)
        + glass_sample(source, p + float2(2.0f * tap, 0.0f), bounds)
        + glass_sample(source, p + float2(0.0f, -2.0f * tap), bounds)
        + glass_sample(source, p + float2(0.0f, 2.0f * tap), bounds)
        + 2.0f * (glass_sample(source, p + float2(-tap, -tap), bounds)
                + glass_sample(source, p + float2( tap, -tap), bounds)
                + glass_sample(source, p + float2(-tap,  tap), bounds)
                + glass_sample(source, p + float2( tap,  tap), bounds))) / 12.0f;
}

fragment float4 glass_up(
    float4 pixel [[position]], constant KawaseStage& stage [[buffer(0)]], texture2d<float> source [[texture(0)]]
) {
    return glass_upsample(pixel.xy, stage, source);
}

fragment GlassColor glass_fused_fragment(
    DrawVertex v [[stage_in]], GlassColor current,
    constant Globals& globals [[buffer(0)]], device const GlassInst* instances [[buffer(2)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    constant GlassOptions& options [[buffer(11)]], constant float4& region [[buffer(12)]],
    constant KawaseStage& stage [[buffer(13)]], texture2d<float> coarse [[texture(0)]]
) {
    GlassPixel pixel = glass_pixel(v, globals, instances, clips, draws, spatials, chunks);
    if (pixel.coverage <= 0.0f) {
        return current;
    }
    float2 center = clamp(v.position.xy - region.xy, 0.5f, region.zw - 0.5f);
    // Match the RGBA16Float render-target store, which truncates toward zero.
    float4 filtered = glass_upsample(center, stage, coarse);
    half4 rounded = half4(filtered);
    ushort4 bits = as_type<ushort4>(rounded) - ushort4(abs(float4(rounded)) > abs(filtered));
    float4 sample = float4(as_type<half4>(bits));
    return {shade_glass(current.value, sample, pixel, v.position.xy + globals.origin, options)};
}
