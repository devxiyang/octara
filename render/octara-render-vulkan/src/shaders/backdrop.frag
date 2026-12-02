#version 460
#extension GL_GOOGLE_include_directive : require
#include "scene.glsl"
#include "stream.glsl"

layout(constant_id=0) const uint resolve=0u;
#ifdef OCTARA_LOCAL_READ
layout(input_attachment_index=0,set=0,binding=0) uniform subpassInput source_scene;
#else
layout(set=0,binding=0) uniform sampler2D source_scene;
#endif
layout(location=0) in vec2 uv;
layout(location=1) in vec2 logical;
layout(location=2) flat in vec4 rect;
layout(location=3) flat in vec4 local_radii;
layout(location=4) flat in vec4 clip;
layout(location=5) flat in vec4 clip_radii;
layout(location=6) flat in uvec2 kind_tint;
layout(location=7) flat in vec4 adjustments;
layout(location=8) flat in vec4 detail;
layout(location=0) out vec4 color;

vec3 srgb_linear(vec3 rgb) {
    return mix(rgb/12.92,pow((rgb+0.055)/1.055,vec3(2.4)),greaterThanEqual(rgb,vec3(0.04045)));
}
vec3 blend_channels(vec3 backdrop,vec3 tint,uint mode) {
    switch(mode) {
        case 1u:return backdrop*tint;
        case 2u:return mix(2.0*backdrop*tint,1.0-2.0*(1.0-backdrop)*(1.0-tint),greaterThan(backdrop,vec3(0.5)));
        case 3u:return min(backdrop/max(1.0-tint,0.0005),1.0);
        default:return tint;
    }
}
#ifndef OCTARA_LOCAL_READ
vec4 sample_blur(vec2 at,float radius) {
    if(radius<=0.0) { return texture(source_scene,at); }
    vec2 pixel=1.0/vec2(textureSize(source_scene,0));
    vec2 step_size=pixel*radius*0.5;
    const float weights[5]=float[](0.0625,0.25,0.375,0.25,0.0625);
    vec4 result=vec4(0);
    for(int y=-2;y<=2;++y) for(int x=-2;x<=2;++x) {
        result+=texture(source_scene,at+vec2(x,y)*step_size)*weights[x+2]*weights[y+2];
    }
    return result;
}
#endif
void main() {
#ifdef OCTARA_LOCAL_READ
    vec4 original=subpassLoad(source_scene);
    vec4 source=original;
#else
    vec4 original=texture(source_scene,uv);
    if(resolve!=0u) {
        color=original;
        return;
    }
    vec4 source=sample_blur(uv,detail.x);
    if(detail.z!=0.0) {
        float step_size=detail.z/float(textureSize(source_scene,0).x);
        source.r=sample_blur(uv+vec2(step_size,0),detail.x).r;
        source.b=sample_blur(uv-vec2(step_size,0),detail.x).b;
    }
#endif
    float distance=max(round_sdf(logical,rect,local_radii),round_sdf(logical,clip,clip_radii));
    float coverage=clamp(0.5-distance/max(fwidth(distance),1.e-4),0.0,1.0)*detail.w;
    vec3 straight=source.a>0.0 ? source.rgb/source.a : vec3(0);
    float luma=dot(straight,vec3(0.2126,0.7152,0.0722));
    straight=(mix(vec3(luma),straight,adjustments.x)-0.5)*adjustments.y+0.5+adjustments.z;
    uvec2 p=uvec2(gl_FragCoord.xy);
    uint hash=(p.x*1597334677u)^(p.y*3812015801u);
    hash=(hash^(hash>>16u))*0x7feb352du;
    straight+=(float(hash&65535u)/65535.0-0.5)*adjustments.w;
    vec4 tint=unpackUnorm4x8(kind_tint.y);
    tint.rgb=srgb_linear(tint.rgb);
    tint.rgb=mix(tint.rgb,blend_channels(straight,tint.rgb,kind_tint.x),source.a);
    vec4 filtered=vec4(straight*source.a,source.a)*(1.0-tint.a)+vec4(tint.rgb,1.0)*tint.a;
    vec2 normalized=(logical-rect.xy)/max(rect.zw-rect.xy,vec2(1.e-6));
    float rim=exp2(-abs(distance)*1.3)*(1.0-dot(normalized,vec2(0.35,0.65)))*detail.y;
    filtered=mix(filtered,vec4(1),clamp(rim,0.0,1.0));
    color=mix(original,filtered,coverage);
}
