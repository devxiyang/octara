#version 460
#extension GL_GOOGLE_include_directive : require
#include "scene.glsl"
#include "stream.glsl"

layout(constant_id=0) const uint draw_mode = 0u;
layout(location=0) out vec2 point;
layout(location=1) out vec2 coordinate;
layout(location=2) out vec2 clip_corner;
layout(location=3) flat out vec4 parameters;
layout(location=4) flat out uvec4 material;
layout(location=5) flat out uvec2 curve_address;
layout(location=6) flat out float opacity;

const vec2 corners[6] = vec2[](vec2(0,0),vec2(1,0),vec2(0,1),vec2(0,1),vec2(1,0),vec2(1,1));

void main() {
    SceneRoot root = Root(push.scene_root_ptr).scene;
    uint item = uint(gl_InstanceIndex);
    uint reference = draw_mode == 2u ? Words(root.visible_alpha_ptr).item[item]
        : Words(root.visible_opaque_ptr).item[item + (draw_mode == 1u ? root.page_order_count * 64u : 0u)];
    bool opaque_core = (reference & inner_core) != 0u;
    reference &= ~inner_core;
    PrimPageDesc desc = Pages(root.page_descs_ptr).item[reference >> 6u];
    Page page = page_access(root,desc);
    PrimHeader header = header_at(page,reference);
    PrimPayload payload = payload_at(page,header);
    WorldSpatial world = world_at(root,header.spatial_id);
    uint kind = header.kind_and_flags & 15u;
    vec4 local = primitive_rect(payload);
    GlyphRecord glyph;
    if (kind == PRIM_GlyphPrim) {
        glyph = Glyphs(root.glyph_table_ptr).item[reference];
        vec2 start = local.xy + glyph.bearing;
        local = vec4(start,start + glyph.extent);
    }
    vec4 rect = world_rect(world,local);
    vec4 bounds = rect;
    if (opaque_core) {
        bounds = world_rect(world,core_bounds(payload));
    } else if (kind == PRIM_AnalyticShadow) {
        float blur = 3.0 * max(0.0,uintBitsToFloat(payload.words[6])) + max(0.0,uintBitsToFloat(payload.words[7]));
        bounds += vec4(-blur,-blur,blur,blur);
    } else if (kind == PRIM_RoundedQuad || kind == PRIM_AnalyticCurve) {
        bounds += vec4(-1,-1,1,1) * (0.5 / root.scale_factor);
    }

    uint cell = uint(gl_VertexIndex) / 6u;
    vec4 clip = v4(world.world_clip);
    vec4 radii = clamp(v4(world.clip_radii), 0.0, max(0.0,0.5 * min(clip.z-clip.x,clip.w-clip.y)));
    vec2 corner_center = vec2(0), corner_sign = vec2(0);
    float radius = 0.0;
    gl_Position = vec4(-2,-2,0,1);
    // The four clip circles are interpolated only in their respective corner cells.
    if (any(greaterThan(radii,vec4(0)))) {
        uint row = cell / 3u, column = cell % 3u;
        float xs[4] = float[](clip.x, clip.x + max(radii.x,radii.w), clip.z - max(radii.y,radii.z), clip.z);
        float ys[4] = float[](clip.y, clip.y + max(radii.x,radii.y), clip.w - max(radii.w,radii.z), clip.w);
        if (row != 1u && column != 1u) {
            bool top = row == 0u, left = column == 0u;
            radius = top ? (left ? radii.x : radii.y) : (left ? radii.w : radii.z);
            corner_sign = vec2(left ? -1.0 : 1.0,top ? -1.0 : 1.0);
            corner_center = vec2(left ? clip.x : clip.z,top ? clip.y : clip.w) - corner_sign * radius;
        }
        clip = vec4(xs[column],ys[row],xs[column+1u],ys[row+1u]);
    } else if (cell != 0u) {
        return;
    }
    bounds = intersect_rect(bounds,clip);
    if (!nonempty_rect(bounds)) { return; }

    vec2 p = mix(bounds.xy,bounds.zw,corners[uint(gl_VertexIndex) % 6u]);
    vec2 half_size = (rect.zw - rect.xy) * 0.5;
    point = p - (rect.xy + rect.zw) * 0.5;
    coordinate = (p - rect.xy) / max(rect.zw - rect.xy,vec2(1.e-6));
    clip_corner = radius > 0.0 ? clamp((p - corner_center) * corner_sign / radius,-1.0,1.0) : vec2(0);
    parameters = vec4(half_size,uintBitsToFloat(payload.words[6]),uintBitsToFloat(payload.words[7]));
    material = uvec4(header.kind_and_flags, payload.words[4], payload.words[5], 0u);
    opacity = world.world_opacity;
    vec2 scale = abs(v2(world.world_scale));
    float radius_scale = min(scale.x,scale.y);
    if (kind == PRIM_RoundedQuad) { parameters.z *= radius_scale; }
    coordinate = mix(coordinate,1.0-coordinate,lessThan(v2(world.world_scale),vec2(0)));
    if ((kind == PRIM_RoundedQuad || kind == PRIM_SolidOpaque) && material.z != NO_TEXTURE
        && (material.x & PRIM_LINEAR_GRADIENT) == 0u) {
        material.w = Words(root.bindless_textures_ptr).item[material.z];
    }
    if (opaque_core) {
        material.x = PRIM_SolidOpaque;
        material.z = NO_TEXTURE;
    }
    if (kind == PRIM_GlyphPrim) {
        coordinate = mix(glyph.uv.xy,glyph.uv.zw,coordinate);
        material.z = glyph.image;
        material.w = glyph.monochrome;
        if ((header.kind_and_flags & PRIM_TEXT_REVEAL) != 0u) {
            opacity *= float((header.kind_and_flags >> PRIM_TEXT_REVEAL_SHIFT) & 255u) / 255.0;
        }
    } else if (kind == PRIM_AnalyticShadow) {
        parameters.zw = uintBitsToFloat(uvec2(payload.words[5],payload.words[6])) * radius_scale;
        material.w = payload.words[7];
    } else if (kind == PRIM_NativeCutout) {
        material = floatBitsToUint(uintBitsToFloat(uvec4(payload.words[4],payload.words[5],payload.words[6],payload.words[7])) * radius_scale);
    } else if (kind == PRIM_AnalyticCurve) {
        coordinate = mix(local.xy,local.zw,coordinate);
        parameters = local;
        material.w = (payload.words[6] << 1u) | (payload.words[7] & 1u);
        curve_address = root.curve_bands_ptr;
    }
    uint total = Feedback(root.frame_feedback_ptr).state.scene_primitive_count;
    uint z = desc.z_base + (reference & 63u);
    float depth = float(total - z - 1u) / float(max(total,1u));
    vec2 ndc = p * (root.scale_factor * v2(root.inv_viewport_px)) * 2.0 - 1.0;
    gl_Position = vec4(ndc,depth,1);
}
