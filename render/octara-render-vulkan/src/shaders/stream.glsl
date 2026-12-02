const uint inner_core = 0x80000000u;
const uint solid = 1u;
const uint cutout = 2u;
const uint alpha = 4u;
const uint pick = 8u;

vec4 core_bounds(PrimPayload payload) {
    vec4 bounds = primitive_rect(payload);
    float radius = clamp(unpackHalf2x16(payload.words[6]).x, 0.0, 0.5 * min(bounds.z-bounds.x,bounds.w-bounds.y)) + 1.0;
    return bounds + vec4(radius,radius,-radius,-radius);
}
float round_sdf(vec2 point, vec4 bounds, vec4 radii) {
    vec2 center = (bounds.xy + bounds.zw) * 0.5;
    vec2 half_size = max((bounds.zw - bounds.xy) * 0.5, vec2(0.0));
    vec2 local = point - center;
    float corner = local.y > 0.0 ? (local.x > 0.0 ? radii.z : radii.w) : (local.x > 0.0 ? radii.y : radii.x);
    float radius = clamp(corner, 0.0, min(half_size.x, half_size.y));
    vec2 d = abs(local) - half_size + radius;
    return length(max(d,vec2(0))) + min(max(d.x,d.y),0.0) - radius;
}
