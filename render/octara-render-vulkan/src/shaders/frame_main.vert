#version 460
#extension GL_GOOGLE_include_directive : require
#include "frame_common.glsl"

layout(location=0) out vec2 local_position;
layout(location=1) out vec2 root_position;
layout(location=2) flat out uint draw_index;
layout(location=3) flat out float opacity;
layout(location=4) flat out vec2 local_pixel_span;

const vec2 corners[6] = vec2[](vec2(0, 0), vec2(1, 0), vec2(0, 1), vec2(0, 1), vec2(1, 0), vec2(1, 1));

void main() {
    draw_index = uint(gl_InstanceIndex);
    DrawItem draw = DirectDraws(stream_address(FRAME_STREAM_Draw)).values[draw_index];
    Transform2D transform = DirectTransforms(stream_address(FRAME_STREAM_Transform)).values[draw.transform_id];
    float scale = DirectHeader(frame.header).value.scale;
    mat2 basis = transform_basis(transform);
    mat2 inverse_basis = inverse(basis);
    vec2 fringe = (abs(inverse_basis[0]) + abs(inverse_basis[1])) / scale;
    bool axis_aligned = (basis[0].y == 0.0 && basis[1].x == 0.0)
        || (basis[0].x == 0.0 && basis[1].y == 0.0);
    local_pixel_span = axis_aligned ? fringe : vec2(0.0);
    vec4 bounds = as_vec4(draw.bounds);
    vec2 shift = vec2(0.0);
    if (draw.kind == FRAME_DRAW_Quad && (octara_draw_quad_flags(draw) & QUAD_SHADOW) != 0u) {
        ShadowParam shadow = DirectShadows(stream_address(FRAME_STREAM_Shadow)).values[octara_draw_quad_param_offset(draw)];
        shift = as_vec2(shadow.offset);
        fringe += max(0.0, 3.0 * shadow.sigma + shadow.spread);
    }
    local_position = mix(bounds.xy - fringe, bounds.zw + fringe, corners[gl_VertexIndex]) + shift;
    root_position = basis * local_position + transform_origin(transform);
    opacity = transform.opacity;
    float depth = 1.0 - (float(draw_index) + 1.0) / (float(DirectHeader(frame.header).value.counts[FRAME_STREAM_Draw]) + 1.0);
    gl_Position = vec4(target_to_clip(root_position * scale), depth, 1.0);
}
