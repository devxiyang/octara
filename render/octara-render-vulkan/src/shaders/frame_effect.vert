#version 460
#extension GL_GOOGLE_include_directive : require
#include "frame_common.glsl"

layout(location=0) out vec2 pixel;
const vec2 corners[6] = vec2[](vec2(0,0), vec2(1,0), vec2(0,1), vec2(0,1), vec2(1,0), vec2(1,1));

void main() {
    pixel = mix(frame.outline_bounds.xy, frame.outline_bounds.zw, corners[gl_VertexIndex]);
    gl_Position = vec4(target_to_clip(pixel), 0.0, 1.0);
}
