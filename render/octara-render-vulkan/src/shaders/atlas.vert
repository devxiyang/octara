#version 460
#extension GL_GOOGLE_include_directive : require
#include "scene.glsl"
#include "glyphs.glsl"

layout(constant_id=0) const uint layer=0u;
layout(location=0) flat out vec2 position_in_atlas;
layout(location=1) flat out vec4 bounds;
layout(location=2) flat out uvec4 range;
layout(location=3) flat out float pixel;

const vec2 corners[6]=vec2[](vec2(0,0),vec2(1,0),vec2(0,1),vec2(0,1),vec2(1,0),vec2(1,1));

void main() {
    SceneRoot root=Root(push.scene_root_ptr).scene;
    GlyphFrameData frame=glyph_frame(root);
    uint slot=Words(frame.jobs).item[layer*atlas_slots_per_layer+uint(gl_InstanceIndex)];
    GlyphOutline glyph=Outlines(frame.outlines).item[AtlasEntries(frame.entries).item[slot].key];
    bounds=v4(glyph.bounds);
    float scale=atlas_scale(bounds);
    vec2 texture_extent=ceil((bounds.zw-bounds.xy)*scale)+2.0;
    vec2 local=corners[gl_VertexIndex]*texture_extent;
    position_in_atlas=atlas_origin(slot);
    pixel=1.0/scale;
    range=uvec4(glyph.first_band,glyph.band_count,frame.curves);
    vec2 target=position_in_atlas+local;
    gl_Position=vec4(target*(2.0/float(atlas_layer_side))-1.0,0,1);
}
