#version 450

layout(set = 0, binding = 0) uniform sampler2D source_pixels;
layout(push_constant) uniform Stage {
    vec4 source;
    vec4 grid;
    vec4 bounds;
    vec4 tint;
    vec4 tone;
    vec4 rim;
    vec4 world;
} stage;
layout(location = 0) out vec4 result;

vec4 pixel_at(vec2 point) {
    return texture(source_pixels, clamp(point, stage.bounds.xy + 0.5, stage.bounds.xy + stage.bounds.zw - 0.5) / stage.grid.xy);
}

vec4 down(vec2 point, float tap) {
    return (4.0 * pixel_at(point) + pixel_at(point + vec2(-tap, -tap))
        + pixel_at(point + vec2(tap, -tap)) + pixel_at(point + vec2(-tap, tap))
        + pixel_at(point + vec2(tap, tap))) * 0.125;
}

vec4 up(vec2 point, float tap) {
    return (pixel_at(point + vec2(-2.0 * tap, 0.0)) + pixel_at(point + vec2(2.0 * tap, 0.0))
        + pixel_at(point + vec2(0.0, -2.0 * tap)) + pixel_at(point + vec2(0.0, 2.0 * tap))
        + 2.0 * (pixel_at(point + vec2(-tap, -tap)) + pixel_at(point + vec2(tap, -tap))
            + pixel_at(point + vec2(-tap, tap)) + pixel_at(point + vec2(tap, tap)))) / 12.0;
}

vec3 tint_mix(vec3 color, vec3 tint, uint mode) {
    switch (mode) {
        case 1u: return color * tint;
        case 2u: return mix(1.0 - 2.0 * (1.0 - color) * (1.0 - tint), 2.0 * color * tint, lessThanEqual(color, vec3(0.5)));
        case 3u: return min(color / max(1.0 - tint, vec3(0.0001)), vec3(1.0));
        default: return tint;
    }
}

float grain(vec2 point) {
    uvec2 p = uvec2(ivec2(floor(point)));
    uint hash = p.x * 1597334677u ^ p.y * 3812015801u;
    hash = (hash ^ (hash >> 16u)) * 0x7feb352du;
    return float(hash & 0xffffu) / 65535.0 - 0.5;
}

vec4 grade(vec4 color, vec2 point, uint mode) {
    vec2 uv = gl_FragCoord.xy / stage.world.zw;
    vec2 edge = min(gl_FragCoord.xy, stage.world.zw - gl_FragCoord.xy);
    float distance = min(edge.x, edge.y);
    if (color.a > 0.0 && mode == 2u) {
        vec2 fringe = (2.0 * uv - 1.0) * exp2(-0.35 * distance) * stage.rim.y;
        color.r = up(point + fringe, stage.grid.z).r;
        color.b = up(point - fringe, stage.grid.z).b;
    }
    vec3 straight = color.a > 0.0 ? color.rgb / color.a : vec3(0.0);
    float luma = dot(straight, vec3(0.2126, 0.7152, 0.0722));
    straight = mix(vec3(luma), straight, stage.tone.x);
    straight = (straight - 0.5) * stage.tone.y + (0.5 + stage.tone.z);
    straight += grain(gl_FragCoord.xy + stage.world.xy) * stage.tone.w;
    vec3 tint = mix(stage.tint.rgb, tint_mix(straight, stage.tint.rgb, uint(stage.rim.z)), color.a);
    vec4 graded = mix(vec4(straight * color.a, color.a), vec4(tint, 1.0), stage.tint.a);
    float highlight = exp2(-1.3 * distance) * (1.0 - dot(uv, vec2(0.35, 0.65))) * stage.rim.x;
    return mix(graded, vec4(1.0), highlight);
}

void main() {
    uint mode = uint(stage.grid.w);
    vec2 point = stage.source.xy + gl_FragCoord.xy * stage.source.zw;
    float tap = stage.grid.z;
    if (mode == 0u) {
        result = down(point, tap);
    } else if (mode == 1u) {
        result = up(point, tap);
    } else {
        result = grade(mode == 2u ? up(point, tap) : down(point, tap), point, mode);
    }
}
