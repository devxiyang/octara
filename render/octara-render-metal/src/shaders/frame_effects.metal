#include "frame_read.h"
#include "backdrop_grade.h"

vertex float4 octara_frame_fullscreen(uint vertex_id [[vertex_id]])
{
    constexpr float2 vertices[] = { float2(-1.0f, -1.0f), float2(3.0f, -1.0f), float2(-1.0f, 3.0f) };
    return float4(vertices[vertex_id], 0.0f, 1.0f);
}

fragment half4 octara_frame_copy(float4 position [[position]], texture2d<half, access::read> image [[texture(0)]])
{
    return image.read(uint2(position.xy));
}

struct alignas(16) GroupComposite {
    packed_uint4 rect;
    packed_uint2 target_origin;
    float opacity;
    float scale;
    uint clip;
    uint clip_stop;
    uint _pad[2];
};
static_assert(sizeof(GroupComposite) == 48, "group composite uniforms");

fragment half4 octara_frame_group(
    float4 position [[position]], texture2d<half, access::read> image [[texture(0)]],
    constant FrameStreams &frame [[buffer(0)]], constant GroupComposite &group [[buffer(1)]], constant FrameMasks &masks [[buffer(3)]])
{
    uint2 pixel = uint2(position.xy) + uint2(group.target_origin);
    uint4 rect = uint4(group.rect);
    if (any(pixel < rect.xy) || any(pixel >= rect.zw)) {
        discard_fragment();
    }
    float2 logical = (position.xy + float2(group.target_origin)) / group.scale;
    return image.read(pixel - rect.xy) * half(group.opacity * clip_coverage(frame, masks, group.clip, group.clip_stop, logical));
}


fragment half4 octara_frame_group_mask(
    float4 position [[position]], texture2d<half, access::read> image [[texture(0)]],
    constant FrameStreams &frame [[buffer(0)]], constant GroupComposite &group [[buffer(1)]], constant FrameMasks &masks [[buffer(3)]])
{
    uint2 pixel = uint2(position.xy) + uint2(group.target_origin);
    uint4 rect = uint4(group.rect);
    if (any(pixel < rect.xy) || any(pixel >= rect.zw)) {
        discard_fragment();
    }
    float2 logical = (position.xy + float2(group.target_origin)) / group.scale;
    half alpha = image.read(pixel - rect.xy).r * half(group.opacity * clip_coverage(frame, masks, group.clip, group.clip_stop, logical));
    return half4(alpha, 0.0h, 0.0h, alpha);
}

struct alignas(16) BlurFilter {
    packed_uint4 region;
    packed_uint4 domain;
    float sigma;
    uint vertical;
    uint _pad[2];
};
static_assert(sizeof(BlurFilter) == 48, "blur filter uniforms");

fragment half4 octara_frame_filter(
    float4 position [[position]], texture2d<half, access::read> source [[texture(0)]], constant BlurFilter &parameters [[buffer(1)]])
{
    const int2 origin = int2(parameters.region.x, parameters.region.y);
    const int2 current = int2(position.xy) + origin;
    const int2 low = parameters.vertical ? origin : int2(parameters.domain.x, parameters.domain.y);
    const int2 high = parameters.vertical ? int2(parameters.region.z, parameters.region.w) : int2(parameters.domain.z, parameters.domain.w);
    const int2 axis = parameters.vertical ? int2(0, 1) : int2(1, 0);
    const float sigma = parameters.sigma;
    if (sigma <= 1e-4f) {
        return source.read(uint2(current - low));
    }
    const int radius = int(ceil(3.0f * sigma));
    const float inverse_variance = -0.5f / (sigma * sigma);
    float3 sum = 0.0f;
    float deficit = 0.0f;
    float weights = 0.0f;
    for (int i = -radius; i <= radius; ++i) {
        float w = exp(float(i * i) * inverse_variance);
        int2 uv = clamp(current + axis * i, low, high - 1) - low;
        float4 texel = float4(source.read(uint2(uv)));
        sum += texel.rgb * w;
        deficit += (1.0f - texel.a) * w;
        weights += w;
    }
    return half4(float4(sum / weights, 1.0f - deficit / weights));
}

struct alignas(16) BlurComposite {
    packed_uint4 region;
    packed_uint2 target_origin;
    packed_float2 shifts;
    packed_float4 levels;
    packed_float4 rect;
    float scale;
    uint clip;
    uint2 tint;
    uint blend;
    uint clip_stop;
    packed_uint2 sample_extent;
};
static_assert(sizeof(BlurComposite) == 96, "blur composite uniforms");

struct CurrentColor {
    half4 rgba [[color(0), raster_order_group(0)]];
};

struct BackdropPoint {
    float2 pixel;
    float2 logical;
    float2 uv;
    float distance;
    bool covered;
};

static BackdropPoint backdrop_point(float2 location, constant BlurComposite &blur, constant FrameStreams &frame)
{
    uint4 region = uint4(blur.region);
    float2 pixel = location + float2(blur.target_origin);
    float2 point = pixel / blur.scale;
    float4 rect = float4(blur.rect);
    if (any(point < rect.xy) || any(point >= rect.zw) || any(pixel < float2(region.xy)) || any(pixel >= float2(region.zw))) {
        return { pixel, point, float2(0.0f), 0.0f, false };
    }
    float2 local = point;
    float4 shape = rect;
    float4 radii = 0.0f;
    if (blur.clip != CLIP_ROOT) {
        ClipNode clip = stream<ClipNode>(frame, FRAME_STREAM_ClipNode)[blur.clip];
        ClipShape geometry = stream<ClipShape>(frame, FRAME_STREAM_ClipShape)[clip.shape_id];
        Transform2D transform = stream<Transform2D>(frame, FRAME_STREAM_Transform)[clip.transform_id];
        local = to_local(transform, point);
        shape = float4(geometry.rect);
        radii = float4(geometry.radii);
    }
    float distance = sdf(local, shape, radii);
    float2 uv = (local - shape.xy) / max(shape.zw - shape.xy, 1e-6f);
    return { pixel, point, uv, distance, true };
}

static CurrentColor backdrop_mix(
    BackdropPoint point, CurrentColor current, half4 filtered,
    constant FrameStreams &frame, constant BlurComposite &blur, constant FrameMasks &masks)
{
    BackdropGrade grade = {
        display_color(ink(blur.tint)), half4(blur.levels), half2(blur.shifts), blur.blend
    };
    half alpha = half(clip_coverage(frame, masks, blur.clip, blur.clip_stop, point.logical));
    return { mix(current.rgba, grade_backdrop(filtered, grade, point.pixel, point.uv, point.distance), alpha) };
}

fragment CurrentColor octara_frame_backdrop_fetch(
    float4 position [[position]], CurrentColor current, constant FrameStreams &frame [[buffer(0)]],
    constant BlurComposite &blur [[buffer(1)]], constant FrameMasks &masks [[buffer(3)]])
{
    BackdropPoint point = backdrop_point(position.xy, blur, frame);
    return point.covered ? backdrop_mix(point, current, current.rgba, frame, blur, masks) : current;
}

fragment CurrentColor octara_frame_blur_composite(
    float4 position [[position]], CurrentColor current, texture2d<half> source [[texture(0)]],
    constant FrameStreams &frame [[buffer(0)]], constant BlurComposite &blur [[buffer(1)]], constant FrameMasks &masks [[buffer(3)]])
{
    BackdropPoint point = backdrop_point(position.xy, blur, frame);
    if (!point.covered) {
        return current;
    }
    uint4 region = uint4(blur.region);
    float2 size = float2(blur.sample_extent);
    float2 ratio = size / float2(region.zw - region.xy);
    constexpr sampler linear(coord::pixel, address::clamp_to_edge, filter::linear);
    float2 read = (point.pixel - float2(region.xy)) * ratio;
    float2 high = size - 0.5f;
    half4 filtered = source.sample(linear, clamp(read, 0.5f, high));
    if (blur.shifts.y > 0.0f && filtered.a > 0.0h) {
        float2 shift = (2.0f * point.uv - 1.0f) * (exp2(-abs(point.distance) * 0.35f) * blur.shifts.y) * ratio;
        filtered.r = source.sample(linear, clamp(read + shift, 0.5f, high)).r;
        filtered.b = source.sample(linear, clamp(read - shift, 0.5f, high)).b;
    }
    return backdrop_mix(point, current, filtered, frame, blur, masks);
}

struct alignas(16) KawaseFilter {
    packed_uint2 input_origin;
    packed_uint2 input_size;
    packed_uint2 output_size;
    float tap;
    uint up;
};

static half4 kawase_fetch(texture2d<half> image, float2 point, float2 low, float2 high)
{
    constexpr sampler linear(coord::pixel, address::clamp_to_edge, filter::linear);
    return image.sample(linear, clamp(point, low, high));
}

fragment half4 octara_frame_kawase(
    float4 position [[position]], texture2d<half> image [[texture(0)]], constant KawaseFilter &filter [[buffer(1)]])
{
    float2 origin = float2(filter.input_origin);
    float2 size = float2(filter.input_size);
    float2 p = origin + position.xy * (size / float2(filter.output_size));
    float2 low = origin + 0.5f;
    float2 high = origin + size - 0.5f;
    const float step = filter.tap;
    half4 corners = kawase_fetch(image, p + float2(step, step), low, high)
                  + kawase_fetch(image, p - float2(step, step), low, high)
                  + kawase_fetch(image, p + float2(step, -step), low, high)
                  + kawase_fetch(image, p + float2(-step, step), low, high);
    if (filter.up == 0) {
        return (corners + 4.0h * kawase_fetch(image, p, low, high)) * 0.125h;
    }
    half4 axes = kawase_fetch(image, p + float2(2.0f * step, 0.0f), low, high)
               + kawase_fetch(image, p - float2(2.0f * step, 0.0f), low, high)
               + kawase_fetch(image, p + float2(0.0f, 2.0f * step), low, high)
               + kawase_fetch(image, p - float2(0.0f, 2.0f * step), low, high);
    return (axes + 2.0h * corners) * (1.0h / 12.0h);
}

struct alignas(16) CustomComposite {
    packed_float4 rect;
    packed_uint2 area;
    packed_uint2 offset;
    uint transform;
    uint clip;
    float scale;
    uint clip_stop;
};
static_assert(sizeof(CustomComposite) == 48, "custom canvas composite uniforms");

fragment half4 octara_frame_custom(
    float4 position [[position]], texture2d<half> image [[texture(0)]],
    constant FrameStreams &frame [[buffer(0)]], constant CustomComposite &custom [[buffer(1)]], constant FrameMasks &masks [[buffer(3)]])
{
    float2 world = (position.xy + float2(custom.offset)) / custom.scale;
    Transform2D transform = stream<Transform2D>(frame, FRAME_STREAM_Transform)[custom.transform];
    float2 local = to_local(transform, world);
    float4 rect = float4(custom.rect);
    float2 coords = (local - rect.xy) / max(rect.zw - rect.xy, 1e-7f);
    if (any(coords < 0.0f) || any(coords >= 1.0f)) {
        discard_fragment();
    }
    constexpr sampler linear(coord::pixel, address::clamp_to_edge, filter::linear);
    float2 texels = float2(custom.area);
    half4 pixel = image.sample(linear, clamp(coords * texels, 0.5f, texels - 0.5f));
    return pixel * half(transform.opacity * clip_coverage(frame, masks, custom.clip, custom.clip_stop, world));
}

struct ClipMaskParams {
    uint clip;
    uint stop;
    float scale;
    uint _pad;
};

fragment half octara_frame_clip_mask(
    float4 position [[position]], constant FrameStreams &frame [[buffer(0)]], constant ClipMaskParams &mask [[buffer(1)]])
{
    return half(analytic_clip(frame, mask.clip, mask.stop, position.xy / mask.scale, 8u));
}
