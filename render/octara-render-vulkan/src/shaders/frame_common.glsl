#ifndef OCTARA_VULKAN_FRAME
#define OCTARA_VULKAN_FRAME

#extension GL_EXT_buffer_reference : require
#extension GL_EXT_buffer_reference_uvec2 : require
#include "frame_abi.glsl"

layout(push_constant, std430) uniform FramePush {
    uvec2 header;
    uvec2 curves;
    uvec2 media;
    vec2 target_origin_px;
    vec2 target_extent_px;
    uint curve_count;
    uint atlas_base;
    uvec4 cell;
    uvec4 outline;
    vec4 outline_bounds;
    vec4 adjustments;
    vec4 details;
} frame;

layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectHeader { FrameHeader value; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectDraws { DrawItem values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectTransforms { Transform2D values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectClips { ClipNode values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectClipShapes { ClipShape values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectGradients { GradientParam values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectGradientStops { GradientStop values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectShadows { ShadowParam values[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectVideoColors { VideoColorParam values[]; };
layout(buffer_reference, std430, buffer_reference_align=8) readonly buffer DirectMedia { uvec2 values[]; };

vec2 as_vec2(float values[2]) { return vec2(values[0], values[1]); }
vec4 as_vec4(float values[4]) { return vec4(values[0], values[1], values[2], values[3]); }

uvec2 offset_address(uvec2 base, uint offset) {
    uint low = base.x + offset;
    return uvec2(low, base.y + uint(low < base.x));
}

uvec2 stream_address(uint stream) {
    return offset_address(offset_address(frame.header, 112u), DirectHeader(frame.header).value.offsets[stream]);
}

mat2 transform_basis(Transform2D transform) { return mat2(transform.m[0], transform.m[1], transform.m[2], transform.m[3]); }
vec2 transform_origin(Transform2D transform) { return vec2(transform.m[4], transform.m[5]); }

vec2 target_to_clip(vec2 position_px) {
    return (position_px - frame.target_origin_px) * (2.0 / frame.target_extent_px) - 1.0;
}

float rounded_distance(vec2 local, vec4 bounds, vec4 radii) {
    vec2 size = max((bounds.zw - bounds.xy) * 0.5, vec2(0.0));
    vec2 p = local - (bounds.zw + bounds.xy) * 0.5;
    float radius = p.y < 0.0 ? (p.x < 0.0 ? radii.x : radii.y) : (p.x < 0.0 ? radii.w : radii.z);
    radius = clamp(radius, 0.0, min(size.x, size.y));
    vec2 q = abs(p) - size + radius;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

vec4 decode_ink(uvec2 packed) {
    return vec4(unpackHalf2x16(packed.x), unpackHalf2x16(packed.y));
}

#include "octara_color_math.h"

layout(constant_id = 0) const bool output_srgb = false;

vec4 output_ink(vec4 ink) {
    return output_srgb ? sdr_gamut_map(ink) : ink;
}

#endif
