#pragma once

#include "backdrop_common.h"

struct BackdropVertex {
    float4 position [[position]];
    float2 point;
    half2 corner;
    float4 rect [[flat]];
    half4 radii [[flat]];
    half4 tint [[flat]];
    half4 levels [[flat]];
    half2 detail [[flat]];
    half opacity [[flat]];
    uint blend [[flat]];
    float2 viewport_inverse [[flat]];
};

static BackdropVertex backdrop_vertex(device const SceneRoot &root, uint reference, uint vertex_id)
{
    Geometry geom = geometry(root, reference, vertex_id);
    BackdropParameters parameters = backdrop_parameters(root, geom.prim);
    BackdropGrade grade = make_backdrop_grade(geom.prim, parameters);
    float2 scale = abs(float2(spatial(root, geom.prim).world_scale));
    return {
        geom.position, geom.point, geom.corner, geom.rect,
        half4(unpack_visual_half4(uint2(parameters.radii[0], parameters.radii[1])) * min(scale.x, scale.y)), grade.tint, grade.levels,
        grade.detail, half(geom.opacity), grade.blend, float2(root.inv_viewport_px),
    };
}

vertex BackdropVertex octara_backdrop_inline_vertex(
    constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint index [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    return backdrop_vertex(root, stream_reference(root, index, false), vertex_id);
}

vertex BackdropVertex octara_backdrop_large_vertex(
    constant SceneRootPush &push [[buffer(0)]], constant uint &reference [[buffer(2)]], uint vertex_id [[vertex_id]])
{
    return backdrop_vertex(scene(push), reference, vertex_id);
}

static BackdropColor composite_backdrop(BackdropVertex in, BackdropColor current, half4 source)
{
    float2 uv = (in.point - in.rect.xy) / max(in.rect.zw - in.rect.xy, 1e-6f);
    float distance = backdrop_distance(in.point, in.rect, float4(in.radii));
    half coverage = edge_coverage(distance) * edge_coverage(corner_distance(in.corner)) * in.opacity;
    BackdropGrade grade = { in.tint, in.levels, in.detail, in.blend };
    return { mix(current.rgba, grade_backdrop(source, grade, in.position.xy, uv, distance), coverage) };
}

fragment BackdropColor octara_backdrop_inline_fragment(BackdropVertex in [[stage_in]], BackdropColor current)
{
    return composite_backdrop(in, current, current.rgba);
}

fragment BackdropColor octara_backdrop_large_fragment(
    BackdropVertex in [[stage_in]], BackdropColor current, texture2d<half> filtered [[texture(0)]])
{
    constexpr sampler sample(coord::normalized, address::clamp_to_edge, filter::linear);
    float2 uv = in.position.xy * in.viewport_inverse;
    half4 source = filtered.sample(sample, uv);
    if (in.detail.y > 0.0h) {
        float distance = backdrop_distance(in.point, in.rect, float4(in.radii));
        float2 local = (in.point - in.rect.xy) / max(in.rect.zw - in.rect.xy, 1e-6f);
        float2 shift = (2.0f * local - 1.0f) * (exp2(-abs(distance) * 0.35f) * float(in.detail.y)) * in.viewport_inverse;
        half4 red = filtered.sample(sample, uv + shift);
        half4 blue = filtered.sample(sample, uv - shift);
        source.rb = source.a > 0.0h ? half2(red.r, blue.b) : half2(0.0h);
    }
    return composite_backdrop(in, current, source);
}

vertex CutoutOut octara_ordered_cutout_vertex(
    constant SceneRootPush &push [[buffer(0)]], uint vertex_id [[vertex_id]], uint index [[instance_id]])
{
    device const SceneRoot &root = scene(push);
    Geometry geom = geometry(root, stream_reference(root, index, false), vertex_id);
    PrimPayload data = geom.prim.payload;
    float4 radii = unpack_visual_half4(uint2(data.words[4], data.words[5]));
    return { geom.position, half2(geom.difference), half2((geom.rect.zw - geom.rect.xy) * 0.5f), half4(radii), geom.corner };
}

vertex float4 octara_backdrop_copy_vertex(uint index [[vertex_id]])
{
    constexpr float2 positions[3] = { float2(-1.0f, -1.0f), float2(3.0f, -1.0f), float2(-1.0f, 3.0f) };
    return float4(positions[index], 0.0f, 1.0f);
}

fragment half4 octara_backdrop_copy_fragment(float4 position [[position]], texture2d<half> image [[texture(0)]])
{
    return image.read(uint2(position.xy));
}
