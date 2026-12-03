#version 460
#extension GL_GOOGLE_include_directive : require
#include "frame_common.glsl"

const vec2 corners[6] = vec2[](vec2(0,0), vec2(1,0), vec2(0,1), vec2(0,1), vec2(1,0), vec2(1,1));
void main() {
    vec2 position = vec2(frame.cell.xy) + vec2(frame.cell.zw) * corners[gl_VertexIndex];
    gl_Position = vec4(target_to_clip(position), 0.0, 1.0);
}
