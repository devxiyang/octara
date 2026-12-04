#version 460
#extension GL_GOOGLE_include_directive : require
#extension GL_EXT_nonuniform_qualifier : require
#include "frame_common.glsl"

layout(set=0, binding=0) uniform sampler image_sampler;
layout(set=0, binding=1) uniform texture2D images[];
#include "frame_clip.glsl"
layout(location=0) in vec2 pixel;
layout(location=0) out vec4 color;

vec4 sample_texel(uint slot, vec2 position, ivec2 extent) {
    vec2 coordinate = clamp(position, vec2(0.5), vec2(extent) - 0.5);
    vec2 texture_extent = vec2(textureSize(sampler2D(images[nonuniformEXT(slot)], image_sampler), 0));
    return textureLod(sampler2D(images[nonuniformEXT(slot)], image_sampler), coordinate / texture_extent, 0.0);
}

vec4 fetch(uint slot, ivec2 position, ivec2 extent) {
    return texelFetch(sampler2D(images[nonuniformEXT(slot)], image_sampler), clamp(position, ivec2(0), extent - 1), 0);
}

vec3 straight(vec4 value) { return value.a > 0.0 ? value.rgb / value.a : vec3(0.0); }

vec3 blend_channels(vec3 base, vec3 tint, uint mode) {
    if (mode == 1u) { return base * tint; }
    if (mode == 2u) { return mix(base * tint * 2.0, 1.0 - (1.0 - base) * (1.0 - tint) * 2.0, greaterThan(base, vec3(0.5))); }
    if (mode == 3u) { return min(base / max(1.0 - tint, 0.0005), 1.0); }
    return tint;
}

void main() {
    uint mode = frame.cell.z;
    vec2 domain = frame.outline_bounds.zw - frame.outline_bounds.xy;
    ivec2 extent = ivec2(domain);
    ivec2 p = ivec2(pixel - frame.outline_bounds.xy);
    uint source = frame.cell.x;
    if (mode == 7u) {
        vec4 rgba = fetch(source, p, extent);
        vec3 p3 = clamp(linear_to_p3(rgba.rgb), 0.0, 1.0);
        p3 = mix(p3 * 12.92, 1.055 * pow(p3, vec3(1.0 / 2.4)) - 0.055, greaterThan(p3, vec3(0.0031308)));
        color = vec4(p3, rgba.a);
        return;
    }
    if (mode == 6u) {
        float scale = DirectHeader(frame.header).value.scale;
        vec2 root = pixel / scale;
        Transform2D transform = DirectTransforms(stream_address(FRAME_STREAM_Transform)).values[frame.outline.x];
        vec2 local = inverse(transform_basis(transform)) * (root - transform_origin(transform));
        vec4 aperture = uintBitsToFloat(uvec4(frame.curves, frame.media));
        vec2 uv = (local - aperture.xy) / max(aperture.zw - aperture.xy, vec2(1.e-6));
        if (any(lessThan(uv, vec2(0.0))) || any(greaterThanEqual(uv, vec2(1.0)))) { discard; }
        ivec2 source_size = ivec2(frame.outline.yz);
        float coverage = clip_coverage_at(root, frame.cell.w, frame.curve_count);
        color = output_ink(sample_texel(source, uv * vec2(source_size), source_size) * (transform.opacity * coverage));
        return;
    }
    if (mode == 5u) {
        color = vec4(clip_partial_at(pixel / DirectHeader(frame.header).value.scale, frame.cell.w, frame.curve_count, frame.outline.x));
        return;
    }
    if (mode == 0u || mode == 4u) {
        float opacity = uintBitsToFloat(frame.outline.z);
        float coverage = 1.0;
        if (frame.cell.w != CLIP_ROOT) {
            coverage = clip_coverage_at(pixel / DirectHeader(frame.header).value.scale, frame.cell.w, frame.curve_count);
        }
        color = output_ink(fetch(source, p, extent) * (opacity * coverage));
        return;
    }
    if (mode == 1u || mode == 2u) {
        int radius = int(frame.outline.x);
        float sigma = uintBitsToFloat(frame.outline.y);
        ivec2 axis = mode == 1u ? ivec2(1, 0) : ivec2(0, 1);
        vec3 sum = vec3(0.0);
        float deficit = 0.0;
        float weights = 0.0;
        for (int i = -radius; i <= radius; ++i) {
            float t = float(i) / max(sigma, 1.e-5);
            float weight = exp(-0.5 * t * t);
            vec4 texel = fetch(source, p + axis * i, extent);
            sum += texel.rgb * weight;
            deficit += (1.0 - texel.a) * weight;
            weights += weight;
        }
        float normalization = max(weights, 1.e-5);
        color = vec4(sum / normalization, 1.0 - deficit / normalization);
        return;
    }
    vec4 original = fetch(frame.cell.y, p, extent);
    vec4 filtered = fetch(source, p, extent);
    FrameHeader header = DirectHeader(frame.header).value;
    vec2 logical = pixel / header.scale;
    vec4 aperture = uintBitsToFloat(uvec4(frame.curves, frame.media));
    vec4 shape = aperture;
    vec4 radii = vec4(0.0);
    vec2 local = logical;
    if (frame.cell.w < header.counts[FRAME_STREAM_ClipNode]) {
        ClipNode clip = DirectClips(stream_address(FRAME_STREAM_ClipNode)).values[frame.cell.w];
        ClipShape geometry = DirectClipShapes(stream_address(FRAME_STREAM_ClipShape)).values[min(clip.shape_id, header.counts[FRAME_STREAM_ClipShape] - 1u)];
        Transform2D transform = DirectTransforms(stream_address(FRAME_STREAM_Transform)).values[min(clip.transform_id, header.counts[FRAME_STREAM_Transform] - 1u)];
        shape = as_vec4(geometry.rect);
        radii = as_vec4(geometry.radii);
        local = inverse(transform_basis(transform)) * (logical - transform_origin(transform));
    }
    float distance = rounded_distance(local, shape, radii);
    vec2 uv = (local - shape.xy) / max(shape.zw - shape.xy, vec2(1.e-6));
    if (frame.details.y > 0.0 && filtered.a > 0.0) {
        vec2 shift = (2.0 * uv - 1.0) * (exp2(-abs(distance) * 0.35) * frame.details.y);
        vec2 read = pixel - frame.outline_bounds.xy;
        filtered.r = sample_texel(source, read + shift, extent).r;
        filtered.b = sample_texel(source, read - shift, extent).b;
    }
    vec3 rgb = straight(filtered);
    float luma = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    rgb = (mix(vec3(luma), rgb, frame.adjustments.x) - 0.5) * frame.adjustments.y + 0.5 + frame.adjustments.z;
    uvec2 xy = uvec2(pixel);
    uint noise = (xy.x * 1597334677u) ^ (xy.y * 3812015801u);
    noise = (noise ^ (noise >> 16u)) * 0x7feb352du;
    rgb += (float(noise & 65535u) / 65535.0 - 0.5) * frame.adjustments.w;
    vec4 tint = decode_ink(frame.outline.zw);
    vec3 tint_rgb = straight(tint);
    tint_rgb = mix(tint_rgb, blend_channels(rgb, tint_rgb, frame.outline.x), filtered.a);
    filtered = vec4(rgb * filtered.a, filtered.a) * (1.0 - tint.a) + vec4(tint_rgb, 1.0) * tint.a;
    float rim = exp2(-abs(distance) * 1.3) * (1.0 - dot(uv, vec2(0.35, 0.65))) * frame.details.x;
    filtered = mix(filtered, vec4(1.0), clamp(rim, 0.0, 1.0));
    float silhouette = exp2(-abs(distance) * 2.0) * clamp((luma - 0.55) * 2.0, 0.0, 1.0) * frame.details.x * 0.3;
    filtered.rgb *= 1.0 - silhouette;
    float edge = edge_coverage(rounded_distance(logical, aperture, vec4(0.0)));
    float coverage = min(edge, clip_coverage_at(logical, frame.cell.w, frame.curve_count));
    color = output_ink(mix(original, filtered, coverage));
}
