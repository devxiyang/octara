#pragma once

#include "frame_read.h"
#include "curve_crossings.h"
#include "texture_table.h"

struct alignas(16) FrameCurveEntry {
    uint space;
    uint _pad;
    ulong bands;
    ulong curves;
    ulong indices;
};
static_assert(sizeof(FrameCurveEntry) == 32, "direct curve table record stride");

struct alignas(16) FrameResources {
    ulong curves;
    ulong image_table;
    ulong image_ids;
    ulong page_table;
    uint curve_count;
    uint _pad[3];
};
static_assert(sizeof(FrameResources) == 48, "direct resource bindings");

struct AtlasPages {
    array<texture2d<half>, 16> pages;
};

static FrameCurveEntry curve_space(constant FrameStreams &frame, constant FrameResources &assets, uint id)
{
    if (id == 0u) {
        return { 0u, 0u, frame.addresses[FRAME_STREAM_CurveBand], frame.addresses[FRAME_STREAM_QuadraticBezier],
                 frame.addresses[FRAME_STREAM_CurveIndex] };
    }
    device const FrameCurveEntry *entries = reinterpret_cast<device const FrameCurveEntry *>(assets.curves);
    uint first = 0u;
    uint last = assets.curve_count;
    while (first < last) {
        uint middle = first + (last - first) / 2u;
        if (entries[middle].space < id) {
            first = middle + 1u;
        } else {
            last = middle;
        }
    }
    if (first < assets.curve_count && entries[first].space == id) {
        return entries[first];
    }
    return {};
}

static float2 axis_coverage(FrameCurveEntry entry, DrawItem shape, float2 p, float pixel, bool vertical)
{
    float4 bounds = octara_draw_curve_curve_bounds(shape);
    if (vertical) {
        p = p.yx;
        bounds = bounds.yxwz;
    }
    uint count = octara_draw_curve_band_count(shape);
    if (entry.bands == 0 || p.y < bounds.y || p.y > bounds.w || count == 0u) {
        return float2(0.0f);
    }
    float scale = float(count) / max(bounds.w - bounds.y, 1e-7f);
    uint band = min(uint((p.y - bounds.y) * scale), count - 1u);
    uint first = octara_draw_curve_first_band(shape) + (vertical ? count : 0u);
    CurveBand descriptor = reinterpret_cast<device const CurveBand *>(entry.bands)[first + band];
    device const uint *indices = reinterpret_cast<device const uint *>(entry.indices);
    device const QuadraticBezier *curves = reinterpret_cast<device const QuadraticBezier *>(entry.curves);
    float sum = 0.0f;
    float weight = 0.0f;
    for (uint i = 0u; i < descriptor.index_count; ++i) {
        QuadraticBezier curve = curves[indices[descriptor.first_index + i]];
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
    float alpha = (octara_draw_curve_fill_flags(shape) & 1u) ? 1.0f - abs(1.0f - fmod(absolute, 2.0f)) : saturate(absolute);
    return float2(alpha, weight);
}

static float outline_coverage(constant FrameStreams &frame, constant FrameResources &assets, DrawItem shape, float2 p, float2 footprint)
{
    FrameCurveEntry entry = curve_space(frame, assets, octara_draw_curve_curve_space_id(shape));
    float2 pixel = max(footprint, 1e-7f);
    float2 horizontal = axis_coverage(entry, shape, p, pixel.x, false);
    float2 vertical = axis_coverage(entry, shape, p, pixel.y, true);
    float weight = horizontal.y + vertical.y;
    return weight > 1e-5f ? (horizontal.x * horizontal.y + vertical.x * vertical.y) / weight : 0.5f * (horizontal.x + vertical.x);
}

static float analytic_coverage(constant FrameStreams &frame, constant FrameResources &assets, DrawItem shape, float2 p)
{
    return outline_coverage(frame, assets, shape, p, fwidth(p));
}

static float4 image_color(constant FrameStreams &frame, constant FrameResources &assets, DrawItem draw, float2 uv)
{
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear, mip_filter::linear);
    device const TextureTable &table = *reinterpret_cast<device const TextureTable *>(assets.image_table);
    device const uint *ids = reinterpret_cast<device const uint *>(assets.image_ids);
    uint texture = ids[octara_draw_image_texture_slot(draw)];
    if (octara_draw_image_sampler_flags(draw) & IMAGE_COLOR_GLYPH) {
        return float4(table.textures[texture].sample(linear, uv, level(0.0f)));
    }
    float4 sample = float4(table.textures[texture].sample(linear, uv));
    MediaSampling media = table.media[texture];
    if (media.chroma != 0xffffffffu) {
        float2 chroma = float2(table.textures[media.chroma].sample(linear, uv).rg);
        const uint param = octara_draw_image_param_offset(draw);
        if (param == NO_PARAM) {
            return float4(float3(video_rgb(sample.r, chroma, media.flags)), 1.0f);
        }
        VideoColorParam video = stream<VideoColorParam>(frame, FRAME_STREAM_VideoColor)[param];
        float4 yuv = float4(sample.r, chroma, 1.0f);
        float3 rgb = float3(
            dot(float4(video.matrix[0], video.matrix[1], video.matrix[2], video.matrix[3]), yuv),
            dot(float4(video.matrix[4], video.matrix[5], video.matrix[6], video.matrix[7]), yuv),
            dot(float4(video.matrix[8], video.matrix[9], video.matrix[10], video.matrix[11]), yuv));
        return float4(video_eotf(rgb, video.transfer), 1.0f);
    }
    return sample;
}

static float atlas_coverage(constant FrameResources &assets, DrawItem draw, float2 uv)
{
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear);
    device const AtlasPages &pages = *reinterpret_cast<device const AtlasPages *>(assets.page_table);
    texture2d<half> page = pages.pages[octara_draw_glyph_atlas_page(draw)];
    return float(page.sample(linear, uv).r);
}
