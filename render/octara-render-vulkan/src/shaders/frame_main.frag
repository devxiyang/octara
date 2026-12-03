#version 460
#extension GL_GOOGLE_include_directive : require
#extension GL_EXT_nonuniform_qualifier : require
#include "frame_common.glsl"
#include "frame_curves.glsl"
#include "video.glsl"

layout(set=0, binding=0) uniform sampler image_sampler;
layout(set=0, binding=1) uniform texture2D images[];
#include "frame_clip.glsl"

layout(location=0) in vec2 local_position;
layout(location=1) in vec2 root_position;
layout(location=2) flat in uint draw_index;
layout(location=3) flat in float opacity;
layout(location=4) flat in vec2 local_pixel_span;
layout(location=0) out vec4 color;

float rectangle_coverage(vec4 bounds) {
    vec2 half_pixel = local_pixel_span * 0.5;
    // Measuring only the uncovered part keeps interior coverage exactly one.
    vec2 before = max(bounds.xy - (local_position - half_pixel), 0.0);
    vec2 after = max((local_position + half_pixel) - bounds.zw, 0.0);
    vec2 coverage = 1.0 - clamp((before + after) / local_pixel_span, 0.0, 1.0);
    return coverage.x * coverage.y;
}

vec4 gradient_ink(DrawItem draw) {
    GradientParam gradient = DirectGradients(stream_address(FRAME_STREAM_Gradient)).values[octara_draw_quad_param_offset(draw)];
    vec4 geometry = as_vec4(gradient.geometry);
    vec2 axis = geometry.zw - geometry.xy;
    vec2 offset = local_position - geometry.xy;
    float factor = gradient.kind == GRADIENT_RADIAL
        ? length(offset / max(abs(geometry.zw), vec2(1.e-5)))
        : dot(offset, axis) / max(dot(axis, axis), 1.e-5);
    DirectGradientStops stops = DirectGradientStops(stream_address(FRAME_STREAM_GradientStop));
    GradientStop previous = stops.values[gradient.first_stop];
    vec4 ink = decode_ink(previous.color);
    for (uint index = 1u; index < gradient.stop_count; ++index) {
        GradientStop next = stops.values[gradient.first_stop + index];
        vec4 next_ink = decode_ink(next.color);
        if (factor < next.position) {
            float t = clamp((factor - previous.position) / max(next.position - previous.position, 1.e-5), 0.0, 1.0);
            return interpolate_ink(ink, next_ink, t, gradient.interpolation);
        }
        previous = next;
        ink = next_ink;
    }
    return ink;
}

float approximate_erf(float value) {
    float x = abs(value);
    float t = 1.0 / (1.0 + 0.3275911 * x);
    float curve = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    return sign(value) * (1.0 - curve * exp(-x * x));
}

float text_coverage(float coverage, vec4 ink, float contrast, uint flags) {
    if (coverage <= 0.0 || coverage >= 1.0 || contrast == 0.0) {
        return coverage;
    }
    vec3 rgb = ink.rgb / max(ink.a, 1e-5);
    float luma = clamp(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    float ppem = float(flags >> TEXT_PPEM_SHIFT) / 256.0;
    float fade = 1.0 - smoothstep(14.0, 42.0, ppem);
    float strength = (1.10 - 1.75 * sqrt(luma)) * contrast * fade;
    strength = unpackHalf2x16(packHalf2x16(vec2(strength, 0.0))).x;
    return coverage * (1.0 + max(strength, 0.0)) / (1.0 + max(-strength, 0.0) + strength * coverage);
}

void main() {
    DrawItem draw = DirectDraws(stream_address(FRAME_STREAM_Draw)).values[draw_index];
    vec4 bounds = as_vec4(draw.bounds);
    vec4 ink = decode_ink(draw.color);
    float coverage = clip_coverage_at(root_position, draw.clip_chain_id, frame.cell.w);
    if (draw.kind == FRAME_DRAW_Cutout) {
        coverage *= edge_coverage(rounded_distance(local_position, bounds, octara_draw_cutout_radii(draw)));
        if (coverage <= 0.0) { discard; }
        color = vec4(0.0, 0.0, 0.0, coverage);
        return;
    }
    vec2 uv = (local_position - bounds.xy) / max(bounds.zw - bounds.xy, vec2(1.e-6));
    if (draw.kind == FRAME_DRAW_Curve) {
        CurveTable table = curve_table(octara_draw_curve_curve_space_id(draw));
        vec4 curve_bounds = octara_draw_curve_curve_bounds(draw);
        vec2 coordinate = mix(curve_bounds.xy, curve_bounds.zw, uv);
        uint flags = octara_draw_curve_fill_flags(draw);
        float mask = curve_coverage(table, curve_bounds, octara_draw_curve_first_band(draw),
            octara_draw_curve_band_count(draw), flags, coordinate, fwidth(coordinate), (flags & CURVE_TEXT_STEM_DARKEN) != 0u);
        if ((flags & CURVE_TEXT_STEM_DARKEN) != 0u) {
            mask = text_coverage(mask, ink, DirectHeader(frame.header).value.text_contrast, flags);
        }
        color = output_ink(ink * (coverage * mask * opacity));
        return;
    }
    if (draw.kind == FRAME_DRAW_Glyph) {
        uint atlas = frame.atlas_base + octara_draw_glyph_atlas_page(draw);
        vec2 lo = octara_draw_glyph_uv_min(draw);
        vec2 hi = octara_draw_glyph_uv_max(draw);
        vec2 coordinate = clamp(mix(lo, hi, uv), lo - 0.5 / 2048.0, hi + 0.5 / 2048.0);
        uint flags = octara_draw_glyph_flags(draw);
        float mask = texelFetch(sampler2D(images[nonuniformEXT(atlas)], image_sampler),
            ivec2(clamp(coordinate * 2048.0, 0.0, 2047.0)), 0).r;
        if ((flags & GLYPH_STEM_DARKEN) != 0u) {
            mask = text_coverage(mask, ink, DirectHeader(frame.header).value.text_contrast, flags);
        }
        color = output_ink(ink * (coverage * mask * opacity));
        return;
    }
    if (draw.kind == FRAME_DRAW_Image) {
        uint slot = octara_draw_image_texture_slot(draw);
        vec2 coordinate = mix(octara_draw_image_uv_min(draw), octara_draw_image_uv_max(draw), clamp(uv, 0.0, 1.0));
        vec4 source = (octara_draw_image_sampler_flags(draw) & IMAGE_COLOR_GLYPH) != 0u
            ? textureLod(sampler2D(images[nonuniformEXT(slot)], image_sampler), coordinate, 0.0)
            : texture(sampler2D(images[nonuniformEXT(slot)], image_sampler), coordinate);
        uvec2 video = DirectMedia(frame.media).values[slot];
        if (video.x != 0xffffffffu) {
            vec2 chroma = texture(sampler2D(images[nonuniformEXT(video.x)], image_sampler), coordinate).rg;
            uint parameter = octara_draw_image_param_offset(draw);
            if (parameter != NO_PARAM) {
                VideoColorParam conversion = DirectVideoColors(stream_address(FRAME_STREAM_VideoColor)).values[parameter];
                vec4 yuv = vec4(source.r, chroma, 1.0);
                vec3 rgb = vec3(
                    dot(yuv, vec4(conversion.matrix[0], conversion.matrix[1], conversion.matrix[2], conversion.matrix[3])),
                    dot(yuv, vec4(conversion.matrix[4], conversion.matrix[5], conversion.matrix[6], conversion.matrix[7])),
                    dot(yuv, vec4(conversion.matrix[8], conversion.matrix[9], conversion.matrix[10], conversion.matrix[11]))
                );
                source = vec4(video_eotf(rgb, conversion.transfer), 1.0);
            } else {
                source = vec4(video_rgb(source.r, chroma, video.y), 1.0);
            }
        }
        coverage *= edge_coverage(rounded_distance(local_position, bounds, vec4(0.0)));
        color = output_ink(source * ink * (coverage * opacity));
        return;
    }
    vec4 radii = octara_draw_quad_radii(draw);
    uint flags = octara_draw_quad_flags(draw);
    if ((flags & QUAD_SHADOW) != 0u) {
        ShadowParam shadow = DirectShadows(stream_address(FRAME_STREAM_Shadow)).values[octara_draw_quad_param_offset(draw)];
        float distance = rounded_distance(local_position - as_vec2(shadow.offset), bounds, radii) - shadow.spread;
        coverage *= 0.5 * (1.0 - approximate_erf(distance / max(1.41421356 * shadow.sigma, 1.e-5)));
        ink = decode_ink(shadow.color);
    } else {
        if ((flags & QUAD_GRADIENT) != 0u) {
            ink = gradient_ink(draw);
        }
        float border = octara_draw_quad_border_width(draw);
        if (all(equal(radii, vec4(0.0))) && all(greaterThan(local_pixel_span, vec2(0.0)))) {
            float outer = rectangle_coverage(bounds);
            if (border > 0.0) {
                float inner = min(rectangle_coverage(bounds + vec4(vec2(border), vec2(-border))), outer);
                ink = ink * inner + decode_ink(octara_draw_quad_border_color(draw)) * (outer - inner);
            } else {
                ink *= outer;
            }
        } else {
            float distance = rounded_distance(local_position, bounds, radii);
            if (border > 0.0) {
                ink = mix(decode_ink(octara_draw_quad_border_color(draw)), ink, edge_coverage(distance + border));
            }
            coverage *= edge_coverage(distance);
        }
    }
    color = output_ink(ink * (coverage * opacity));
}
