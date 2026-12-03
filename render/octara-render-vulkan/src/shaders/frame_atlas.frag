#version 460
#extension GL_GOOGLE_include_directive : require
#include "frame_common.glsl"
#include "frame_curves.glsl"

layout(location=0) out float coverage;

void main() {
    vec2 size = vec2(frame.cell.zw) - 2.0;
    vec2 cell = gl_FragCoord.xy - vec2(frame.cell.xy) - 1.0;
    if (any(lessThan(cell, vec2(0.0))) || any(greaterThanEqual(cell, size))) {
        coverage = 0.0;
        return;
    }
    vec2 extent = frame.outline_bounds.zw - frame.outline_bounds.xy;
    vec2 coordinate = frame.outline_bounds.xy + cell * extent / size;
    coverage = curve_coverage(curve_table(frame.outline.x), frame.outline_bounds,
        frame.outline.y, frame.outline.z, frame.outline.w, coordinate, extent / size);
}
