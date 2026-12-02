#version 460
#extension GL_GOOGLE_include_directive : require
#include "scene.glsl"
#include "stream.glsl"

layout(constant_id=0) const uint resolve=0u;
layout(set=0,binding=1,std430) readonly buffer Operation { uint reference; uint a; uint b; uint c; } operation;
layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer BackdropParams { BackdropParameters item[]; };

layout(location=0) out vec2 uv;
layout(location=1) out vec2 logical;
layout(location=2) flat out vec4 rect;
layout(location=3) flat out vec4 local_radii;
layout(location=4) flat out vec4 clip;
layout(location=5) flat out vec4 clip_radii;
layout(location=6) flat out uvec2 kind_tint;
layout(location=7) flat out vec4 adjustments;
layout(location=8) flat out vec4 detail;

const vec2 corners[6]=vec2[](vec2(0,0),vec2(1,0),vec2(0,1),vec2(0,1),vec2(1,0),vec2(1,1));

void main() {
    vec2 corner=corners[gl_VertexIndex];
    if(resolve!=0u) {
        uv=corner;
        gl_Position=vec4(corner*2.0-1.0,0,1);
        return;
    }
    SceneRoot root=Root(push.scene_root_ptr).scene;
    uint reference=operation.reference;
    Page page=primitive_page(root,reference);
    PrimHeader header=header_at(page,reference);
    PrimPayload payload=payload_at(page,header);
    WorldSpatial world=world_at(root,header.spatial_id);
    clip=v4(world.world_clip);
    clip_radii=v4(world.clip_radii);
    rect=world_rect(world,primitive_rect(payload));
    float scale=min(abs(world.world_scale[0]),abs(world.world_scale[1]));
    local_radii=vec4(0);
    adjustments=vec4(1,1,0,0);
    detail=vec4(unpackHalf2x16(payload.words[5]).x*root.scale_factor*scale,0,0,world.world_opacity);
    uint params=payload.words[7];
    if(params>0u) {
        BackdropParameters item=BackdropParams(root.backdrop_parameters_ptr).item[params-1u];
        local_radii=vec4(unpackHalf2x16(item.radii[0]),unpackHalf2x16(item.radii[1]))*scale;
        adjustments=vec4(item.saturation,item.contrast,item.vibrancy,item.grain);
        detail.yz=vec2(item.highlight,item.chromatic);
    }
    kind_tint=uvec2(payload.words[6],payload.words[4]);
    vec4 bounds=intersect_rect(rect,clip);
    logical=mix(bounds.xy,bounds.zw,corner);
    uv=logical * root.scale_factor * v2(root.inv_viewport_px);
    gl_Position=(world.flags&WORLD_VISIBLE)!=0u && nonempty_rect(bounds)
        ? vec4(uv*2.0-1.0,0,1)
        : vec4(-2,-2,0,1);
}
