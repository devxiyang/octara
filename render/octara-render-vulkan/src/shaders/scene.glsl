#extension GL_EXT_buffer_reference : require
#extension GL_EXT_buffer_reference_uvec2 : require
#include "gpu_scene_abi.glsl"

layout(push_constant) uniform RootPush { SceneRootPush push; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer Root { SceneRoot scene; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer Segments { SegmentTable table; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Pages { PrimPageDesc item[]; };
layout(buffer_reference, std430, buffer_reference_align=4) buffer Words { uint item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Quads { vec4 item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Headers { PrimHeader item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Payloads { PrimPayload item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Worlds { WorldSpatial item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer SpatialNodes { SpatialNode item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer Chunks { ChunkBounds item[]; };
layout(buffer_reference, std430, buffer_reference_align=16) buffer Feedback { GpuFrameFeedback state; };

vec2 v2(float a[2]) { return vec2(a[0], a[1]); }
vec4 v4(float a[4]) { return vec4(a[0], a[1], a[2], a[3]); }
void set2(out float a[2], vec2 value) { a[0] = value.x; a[1] = value.y; }
void set4(out float a[4], vec4 value) { a[0] = value.x; a[1] = value.y; a[2] = value.z; a[3] = value.w; }
vec4 viewport(SceneRoot root) { return vec4(0, 0, v2(root.viewport_px) / root.scale_factor); }

struct Page {
    Headers headers;
    Payloads payloads;
    uint header_slot;
    uint payload_slot;
};

Page page_access(SceneRoot root, PrimPageDesc desc) {
    Segments segments = Segments(root.segment_table_ptr);
    uint segment = (desc.segment_and_count >> 8u) & 255u;
    return Page(Headers(segments.table.header_segments[segment]), Payloads(segments.table.payload_segments[segment]),
        desc.page_in_segment * 64u, desc.payload_page_slot * 64u);
}
uint header_index(Page page, uint reference) { return page.header_slot + (reference & 63u); }
uint payload_index(Page page, PrimHeader header) { return page.payload_slot + header.payload_slot; }
Page primitive_page(SceneRoot root, uint reference) { return page_access(root, Pages(root.page_descs_ptr).item[reference >> 6u]); }
PrimHeader header_at(Page page, uint reference) { return page.headers.item[header_index(page, reference)]; }
PrimPayload payload_at(Page page, PrimHeader header) { return page.payloads.item[payload_index(page, header)]; }
vec4 primitive_rect(PrimPayload payload) {
    return uintBitsToFloat(uvec4(payload.words[0], payload.words[1], payload.words[2], payload.words[3]));
}
void set_rect(Page page, PrimHeader header, vec4 bounds) {
    uint index = payload_index(page, header);
    uvec4 data = floatBitsToUint(bounds);
    page.payloads.item[index].words[0] = data.x;
    page.payloads.item[index].words[1] = data.y;
    page.payloads.item[index].words[2] = data.z;
    page.payloads.item[index].words[3] = data.w;
}
void mark_dynamic(SceneRoot root, uint reference) {
    atomicOr(Pages(root.page_descs_ptr).item[reference >> 6u].flags, PAGE_DYNAMIC_GEOMETRY);
}
uint output_reference(SceneRoot root, uint first_page, uint lane) {
    uint ordinal = first_page + (lane >> 6u);
    if (ordinal >= root.page_order_count) { return 0xffffffffu; }
    return Words(root.page_order_ptr).item[ordinal] * 64u + (lane & 63u);
}

WorldSpatial identity_world(SceneRoot root) {
    WorldSpatial world;
    set2(world.world_origin, vec2(0));
    set2(world.world_scale, vec2(1));
    set4(world.world_clip, viewport(root));
    set4(world.clip_radii, vec4(0));
    world.world_opacity = 1.0;
    world.flags = WORLD_VISIBLE;
    set2(world.anchor_shift, vec2(0));
    return world;
}
WorldSpatial world_at(SceneRoot root, uint spatial) {
    return spatial < root.spatial_node_count ? Worlds(root.world_spatial_ptr).item[spatial] : identity_world(root);
}
vec4 world_rect(WorldSpatial world, vec4 local) {
    vec4 rect = local * v2(world.world_scale).xyxy + v2(world.world_origin).xyxy;
    return vec4(min(rect.xy, rect.zw), max(rect.xy, rect.zw));
}
vec4 intersect_rect(vec4 a, vec4 b) { return vec4(max(a.xy,b.xy), min(a.zw,b.zw)); }
bool nonempty_rect(vec4 r) { return all(greaterThan(r.zw, r.xy)); }

struct GlyphRecord { vec4 uv; vec2 bearing; vec2 extent; uint image; uint monochrome; uint pad[2]; };
layout(buffer_reference, std430, buffer_reference_align=16) readonly buffer Glyphs { GlyphRecord item[]; };

vec4 glyph_rect(SceneRoot root, uint reference, vec4 baseline) {
    GlyphRecord glyph = Glyphs(root.glyph_table_ptr).item[reference];
    vec2 origin = baseline.xy + glyph.bearing;
    return vec4(origin, origin + glyph.extent);
}
