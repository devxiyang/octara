#version 460
#extension GL_GOOGLE_include_directive : require
#extension GL_EXT_nonuniform_qualifier : require
#extension GL_EXT_shader_explicit_arithmetic_types_float16 : require
#include "scene.glsl"
#include "stream.glsl"
#include "curve_eval.glsl"

layout(constant_id=0) const uint draw_mode = 0u;
layout(set=0,binding=0) uniform texture2D bindless_images[];
layout(set=0,binding=1) uniform sampler image_sampler;
layout(set=1,binding=0) uniform texture2D glyph_layers[4];
layout(location=0) in vec2 point;
layout(location=1) in vec2 coordinate;
layout(location=2) in vec2 clip_corner;
layout(location=3) flat in vec4 parameters;
layout(location=4) flat in uvec4 material;
layout(location=5) flat in uvec2 curve_address;
layout(location=6) flat in float opacity;
layout(location=0) out vec4 output_color;

f16vec4 linear_premultiplied(uint packed) {
    f16vec4 rgba = f16vec4(unpackUnorm4x8(packed));
    f16vec3 rgb = mix(rgba.rgb / 12.92hf,
        pow((rgba.rgb + 0.055hf) / 1.055hf,f16vec3(2.4hf)),
        greaterThanEqual(rgba.rgb, f16vec3(0.04045hf)));
    return f16vec4(rgb * rgba.a,rgba.a);
}
f16vec4 image(uint index, vec2 uv) { return f16vec4(texture(sampler2D(bindless_images[nonuniformEXT(index)],image_sampler),uv)); }
#include "video.glsl"
f16vec4 prepared_image(uint index, vec2 uv, uint sampling) {
    uint chroma = sampling >> 10;
    if (chroma == 0u) {
        return image(index, uv);
    }
    vec2 uv_planes = vec2(image(chroma - 1u, uv).rg);
    return f16vec4(f16vec3(video_rgb(float(image(index, uv).r), uv_planes, sampling & 1023u)), 1.0hf);
}

float coverage(float distance) { return clamp(0.5 - distance / max(fwidth(distance),1.e-4),0.0,1.0); }
float clip_distance() { return length(max(clip_corner,vec2(0))) - 1.0; }
float distance_to_round(vec2 p, vec2 extent, float radius) {
    radius = clamp(radius,0.0,min(extent.x,extent.y));
    vec2 q = abs(p) - extent + radius;
    return length(max(q,vec2(0))) + min(max(q.x,q.y),0.0) - radius;
}
float approx_erf(float x) {
    float a = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * a);
    return sign(x) * (1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a));
}

void main() {
    if (draw_mode==1u) {
        vec4 radii=uintBitsToFloat(material);
        float radius=point.y < 0.0 ? (point.x < 0.0 ? radii.x : radii.y) : (point.x < 0.0 ? radii.w : radii.z);
        if (distance_to_round(point,parameters.xy,radius)>0.0 || clip_distance()>0.0) { discard; }
        output_color=vec4(0);
        return;
    }
    uint kind=material.x&15u;
    f16vec4 ink=linear_premultiplied(material.y);
    if (draw_mode==0u) {
        if (material.z!=NO_TEXTURE) {
            ink *= prepared_image(material.z, coordinate, material.w);
        }
        output_color=vec4(ink);
        return;
    }
    float edge=coverage(clip_distance());
    if (kind==PRIM_GlyphPrim) {
        if (material.w!=0u) {
            f16vec4 emoji=f16vec4(texture(sampler2D(bindless_images[nonuniformEXT(material.z)],image_sampler),coordinate));
            ink=emoji*ink.a;
        } else {
            uint layer=material.z/atlas_slots_per_layer;
            // Quantize only the fractional texel offset to keep the raster invariant
            // when the same glyph moves to a different cache slot.
            vec2 offset=round(coordinate*256.0)/256.0;
            vec2 atlas_uv=(atlas_origin(material.z)+offset)/float(atlas_layer_side);
            edge*=texture(sampler2D(glyph_layers[nonuniformEXT(layer)],image_sampler),atlas_uv).r;
        }
    } else if (kind==PRIM_AnalyticCurve) {
        edge*=curve_coverage(Curves(curve_address).table,parameters,material.z,material.w>>1u,material.w&1u,coordinate,fwidth(coordinate));
    } else if (kind==PRIM_AnalyticShadow) {
        float distance=distance_to_round(point,parameters.xy,parameters.z)-uintBitsToFloat(material.w);
        edge*=0.5*(1.0-approx_erf(distance/(1.414213562*max(parameters.w,1.e-4))));
    } else if (kind==PRIM_RoundedQuad || kind==PRIM_SolidOpaque) {
        float distance=distance_to_round(point,parameters.xy,kind==PRIM_RoundedQuad?parameters.z:0.0);
        if ((material.x&PRIM_SQUIGGLY_UNDERLINE)!=0u) {
            float wave=sin(point.x*1.5);
            edge*=coverage(abs(point.y-wave)-0.65);
        } else {
            edge*=coverage(distance);
        }
        if ((material.x&PRIM_LINEAR_GRADIENT)!=0u) {
            float angle=radians(parameters.w);
            vec2 direction=vec2(sin(angle),-cos(angle));
            float position=0.5+dot(point,direction)/max(dot(abs(direction),parameters.xy*2.0),1.e-6);
            float start=float((material.x>>GRADIENT_STOP_START_SHIFT)&GRADIENT_STOP_MASK)/float(GRADIENT_STOP_MASK);
            float end=float((material.x>>GRADIENT_STOP_END_SHIFT)&GRADIENT_STOP_MASK)/float(GRADIENT_STOP_MASK);
            ink=mix(ink,linear_premultiplied(material.z),float16_t(clamp((position-start)/max(end-start,1.e-6),0.0,1.0)));
        } else {
            if (material.z!=NO_TEXTURE) {
                ink *= prepared_image(material.z, coordinate, material.w);
            }
            if (parameters.w>0.0) { edge*=coverage(-distance-parameters.w); }
        }
    }
    output_color=vec4(ink*float16_t(edge*opacity));
}
