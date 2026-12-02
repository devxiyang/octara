#include "backdrop_common.h"

struct TileColor {
    half4 rgba [[color(0)]];
};

static half tile_channel(threadgroup const half4 *filtered, float2 position, int2 last, uint channel)
{
    position = clamp(position, 0.0f, float2(last));
    int2 lo = int2(floor(position));
    int2 hi = min(lo + 1, last);
    half2 weight = half2(position - float2(lo));
    half a = mix(filtered[lo.y * 32 + lo.x][channel], filtered[lo.y * 32 + hi.x][channel], weight.x);
    half b = mix(filtered[hi.y * 32 + lo.x][channel], filtered[hi.y * 32 + hi.x][channel], weight.x);
    return mix(a, b, weight.y);
}

kernel void octara_backdrop_tile(
    imageblock<TileColor, imageblock_layout_implicit> image,
    threadgroup half4 *samples [[threadgroup(0)]],
    constant SceneRootPush &push [[buffer(0)]],
    constant uint &reference [[buffer(1)]],
    ushort2 cell [[thread_position_in_threadgroup]],
    ushort2 tile [[threadgroup_position_in_grid]])
{
    device const SceneRoot &root = scene(push);
    Primitive primitive = get_primitive(root, reference);
    device const WorldSpatial &world = spatial(root, primitive);
    if (!(world.flags & WORLD_VISIBLE)) {
        return;
    }
    const uint2 origin = uint2(tile) * 32u;
    const uint2 viewport = uint2(root.viewport_px);
    const int2 last = int2(min(viewport - origin, 32u)) - 1;
    const float4 rect = world_rect(world, rect_for(primitive));
    const float4 clip = float4(world.world_clip);
    const float4 visible = float4(max(rect.xy, clip.xy), min(rect.zw, clip.zw));
    const float2 lo = float2(origin) / root.scale_factor;
    const float2 hi = float2(origin + uint2(last) + 1u) / root.scale_factor;
    if (any(lo >= visible.zw) || any(hi <= visible.xy) || any(visible.xy >= visible.zw)) {
        return;
    }

    float support = clamp(float(as_type<half2>(primitive.payload.words[5]).x) * root.scale_factor, 0.0f, 12.0f);
    int radius = int(ceil(support));
    int x = int(cell.x), y = int(cell.y);
    int offset = y * 32 + x;
    half4 current = image.read(ushort2(min(int2(cell), last))).rgba;
    samples[offset] = current;
    threadgroup_barrier(mem_flags::mem_threadgroup);

    float4 horizontal = 0.0f;
    float normalization = float(2 * radius + 1) * (support + 1.0f) - float(radius * (radius + 1));
    // The imageblock contains only this tile's painter prefix. Edge taps stay in it.
    for (int step = -radius; step <= radius; ++step) {
        horizontal += float4(samples[y * 32 + clamp(x + step, 0, last.x)]) * (support + 1.0f - float(abs(step)));
    }
    samples[1024 + offset] = half4(horizontal / normalization);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    float4 vertical = 0.0f;
    for (int step = -radius; step <= radius; ++step) {
        vertical += float4(samples[1024 + clamp(y + step, 0, last.y) * 32 + x]) * (support + 1.0f - float(abs(step)));
    }
    half4 blurred = half4(vertical / normalization);
    BackdropParameters parameters = backdrop_parameters(root, primitive);
    if (parameters.chromatic > 0.0f) {
        samples[offset] = blurred;
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    if (x > last.x || y > last.y) {
        return;
    }
    const float2 pixel = float2(origin + uint2(cell)) + 0.5f;
    const float2 point = pixel / root.scale_factor;
    const float2 scale = abs(float2(world.world_scale));
    float distance = backdrop_distance(point, rect, unpack_visual_half4(uint2(parameters.radii[0], parameters.radii[1])) * min(scale.x, scale.y));
    float clip_distance = backdrop_distance(point, clip, float4(world.clip_radii));
    half opacity = half(saturate(0.5f - max(distance, clip_distance) * root.scale_factor) * world.world_opacity);
    if (opacity <= 0.0h) {
        return;
    }
    float2 uv = (point - rect.xy) / max(rect.zw - rect.xy, 1e-6f);
    if (parameters.chromatic > 0.0f && blurred.a > 0.0h) {
        float2 shift = (2.0f * uv - 1.0f) * (exp2(-abs(distance) * 0.35f) * parameters.chromatic);
        blurred.r = tile_channel(samples, float2(cell) + shift, last, 0);
        blurred.b = tile_channel(samples, float2(cell) - shift, last, 2);
    }
    BackdropGrade grade = make_backdrop_grade(primitive, parameters);
    image.write(TileColor { mix(current, grade_backdrop(blurred, grade, pixel, uv, distance), opacity) }, cell);
}

constexpr sampler kawase_sampler(coord::normalized, address::clamp_to_edge, filter::linear);

kernel void octara_kawase_down(texture2d<half> source [[texture(0)]], texture2d<half, access::write> target [[texture(1)]],
                              constant float &tap [[buffer(0)]], uint2 pixel [[thread_position_in_grid]])
{
    uint2 size = uint2(target.get_width(), target.get_height());
    if (any(pixel >= size)) {
        return;
    }
    float2 uv = (float2(pixel) + 0.5f) / float2(size);
    float2 stride = tap / float2(source.get_width(), source.get_height());
    half4 value = 4.0h * source.sample(kawase_sampler, uv);
    value += source.sample(kawase_sampler, uv + stride);
    value += source.sample(kawase_sampler, uv - stride);
    value += source.sample(kawase_sampler, uv + float2(stride.x, -stride.y));
    value += source.sample(kawase_sampler, uv + float2(-stride.x, stride.y));
    target.write(value * 0.125h, pixel);
}

kernel void octara_kawase_up(texture2d<half> source [[texture(0)]], texture2d<half, access::write> target [[texture(1)]],
                            constant float &tap [[buffer(0)]], uint2 pixel [[thread_position_in_grid]])
{
    uint2 size = uint2(target.get_width(), target.get_height());
    if (any(pixel >= size)) {
        return;
    }
    float2 uv = (float2(pixel) + 0.5f) / float2(size);
    float2 stride = tap / float2(source.get_width(), source.get_height());
    half4 value = source.sample(kawase_sampler, uv + float2(2.0f * stride.x, 0.0f));
    value += source.sample(kawase_sampler, uv - float2(2.0f * stride.x, 0.0f));
    value += source.sample(kawase_sampler, uv + float2(0.0f, 2.0f * stride.y));
    value += source.sample(kawase_sampler, uv - float2(0.0f, 2.0f * stride.y));
    value += 2.0h * source.sample(kawase_sampler, uv + stride);
    value += 2.0h * source.sample(kawase_sampler, uv - stride);
    value += 2.0h * source.sample(kawase_sampler, uv + float2(stride.x, -stride.y));
    value += 2.0h * source.sample(kawase_sampler, uv + float2(-stride.x, stride.y));
    target.write(value / 12.0h, pixel);
}
