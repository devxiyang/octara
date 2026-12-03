#ifndef OCTARA_VULKAN_FRAME_CURVES
#define OCTARA_VULKAN_FRAME_CURVES

struct CurveTable {
    uvec2 curves_ptr;
    uvec2 bands_ptr;
    uvec2 indices_ptr;
};

struct CurveEntry {
    uint id;
    uint reserved;
    CurveTable curves;
};

layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer DirectCurveTable { CurveEntry values[]; };
layout(buffer_reference, std430, buffer_reference_align=4) readonly buffer Words { uint item[]; };
vec2 v2(float values[2]) { return as_vec2(values); }
#include "curve_eval.glsl"

CurveTable curve_table(uint id) {
    if (id == 0u) {
        return CurveTable(stream_address(FRAME_STREAM_QuadraticBezier), stream_address(FRAME_STREAM_CurveBand),
                          stream_address(FRAME_STREAM_CurveIndex));
    }
    uint left = 0u;
    uint right = frame.curve_count;
    while (left < right) {
        uint mid = left + (right - left) / 2u;
        CurveEntry entry = DirectCurveTable(frame.curves).values[mid];
        if (entry.id == id) {
            return entry.curves;
        }
        if (entry.id < id) {
            left = mid + 1u;
        } else {
            right = mid;
        }
    }
    return CurveTable(uvec2(0), uvec2(0), uvec2(0));
}

#endif
