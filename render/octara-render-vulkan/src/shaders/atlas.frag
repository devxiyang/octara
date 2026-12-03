#version 460
#extension GL_GOOGLE_include_directive : require
#include "scene.glsl"
#include "curve_eval.glsl"

layout(location=0) flat in vec2 position_in_atlas;
layout(location=1) flat in vec4 bounds;
layout(location=2) flat in uvec4 range;
layout(location=3) flat in float pixel;
layout(location=0) out float coverage;

void main() {
    vec2 em_position=bounds.xy+(gl_FragCoord.xy-position_in_atlas-1.0)*pixel;
    coverage=curve_coverage(Curves(range.zw).table,bounds,range.x,range.y,0u,em_position,vec2(pixel));
}
