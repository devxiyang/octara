#ifndef OCTARA_GLYPHS
#define OCTARA_GLYPHS

const uint atlas_layer_side = 2048u;
const uint atlas_cell_side = 50u;
const uint atlas_cells_per_axis = atlas_layer_side / atlas_cell_side;
const uint atlas_slots_per_layer = atlas_cells_per_axis * atlas_cells_per_axis;
const uint atlas_max_keys = 262144u;

struct GlyphFrameData {
    uvec2 outlines;
    uvec2 curves;
    uvec2 references;
    uvec2 mapping;
    uvec2 entries;
    uvec2 allocator;
    uvec2 requests;
    uvec2 markers;
    uvec2 draws;
    uvec2 jobs;
    uvec2 epoch;
    uvec2 completed_epoch;
    uint outline_count;
    uint layer_count;
    uint pad[2];
};

struct AtlasEntry {
    uint key;
    uint previous;
    uint next;
    uint pad;
    uvec2 epoch;
    uvec2 reserved;
};

layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer GlyphFrames { GlyphFrameData data; };
layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Outlines { GlyphOutline item[]; };
layout(buffer_reference,std430,buffer_reference_align=16) buffer AtlasEntries { AtlasEntry item[]; };

GlyphFrameData glyph_frame(SceneRoot root) { return GlyphFrames(root.glyph_table_ptr).data; }
uint glyph_id(GlyphFrameData frame, uint reference) {
    if (frame.outline_count == 0u) { return 0u; }
    return Words(frame.references).item[4u*reference];
}
float glyph_size(GlyphFrameData frame, uint reference) {
    return uintBitsToFloat(Words(frame.references).item[4u*reference+1u]);
}
uint color_glyph_image(GlyphFrameData frame, uint reference) { return Words(frame.references).item[4u*reference+2u]; }
vec4 ink_bounds(GlyphFrameData frame, uint id) { return v4(Outlines(frame.outlines).item[id].bounds); }
vec4 glyph_rect(GlyphFrameData frame, uint id, uint reference, PrimPayload payload) {
    vec2 baseline = primitive_rect(payload).xy;
    return baseline.xyxy + ink_bounds(frame,id) * glyph_size(frame,reference);
}
bool atlas_size(SceneRoot root, WorldSpatial world, float size) {
    return all(equal(abs(v2(world.world_scale)),vec2(1))) && size * root.scale_factor <= 48.0;
}
vec2 atlas_origin(uint slot) {
    uint index = slot % atlas_slots_per_layer;
    return vec2(index % atlas_cells_per_axis, index / atlas_cells_per_axis) * float(atlas_cell_side);
}
float atlas_scale(vec4 rect) {
    return 48.0 / max(max(rect.z - rect.x,rect.w - rect.y),1.e-6);
}
uint atlas_slot(GlyphFrameData frame, uint id) {
    if (id == 0u || id >= atlas_max_keys || frame.layer_count == 0u) { return NO_TEXTURE; }
    uint slot = Words(frame.mapping).item[id];
    return slot / atlas_slots_per_layer < frame.layer_count ? slot : NO_TEXTURE;
}
void request_glyph(SceneRoot root, GlyphFrameData frame, uint id) {
    if (id == 0u || id >= atlas_max_keys || frame.layer_count == 0u) { return; }
    uint tag = root.frame_index.x;
    if (atomicExchange(Words(frame.markers).item[id],tag) == tag) { return; }
    uint index = atomicAdd(Words(frame.requests).item[0],1u);
    Words(frame.requests).item[index + 1u] = id;
}

#endif
