#ifndef OCTARA_VULKAN_FRAME_CLIP
#define OCTARA_VULKAN_FRAME_CLIP

float edge_coverage(float distance) { return clamp(0.5 - distance / max(fwidth(distance), 1.e-5), 0.0, 1.0); }

float clip_partial_at(vec2 root_position, uint id, uint stop, uint limit) {
    if (id == CLIP_ROOT || id == stop || limit == 0u) {
        return 1.0;
    }
    FrameHeader header = DirectHeader(frame.header).value;
    uint clip_count = header.counts[FRAME_STREAM_ClipNode];
    uint shape_count = header.counts[FRAME_STREAM_ClipShape];
    uint transform_count = header.counts[FRAME_STREAM_Transform];
    float coverage = 1.0;
    for (uint depth = 0u; depth < limit; ++depth) {
        if (id >= clip_count || id == stop) {
            break;
        }
        ClipNode clip = DirectClips(stream_address(FRAME_STREAM_ClipNode)).values[min(id, clip_count - 1u)];
        ClipShape shape = DirectClipShapes(stream_address(FRAME_STREAM_ClipShape)).values[min(clip.shape_id, shape_count - 1u)];
        Transform2D transform = DirectTransforms(stream_address(FRAME_STREAM_Transform)).values[min(clip.transform_id, transform_count - 1u)];
        vec2 p = inverse(transform_basis(transform)) * (root_position - transform_origin(transform));
        vec4 rect = as_vec4(shape.rect);
        float distance;
        if ((clip.flags & CLIP_X_ONLY) != 0u) {
            distance = max(rect.x - p.x, p.x - rect.z);
        } else if ((clip.flags & CLIP_Y_ONLY) != 0u) {
            distance = max(rect.y - p.y, p.y - rect.w);
        } else {
            distance = rounded_distance(p, rect, as_vec4(shape.radii));
        }
        coverage = min(coverage, edge_coverage(distance));
        const float feather = float(CLIP_FEATHER_WIDTH);
        if ((clip.flags & CLIP_FEATHER_TOP) != 0u) { coverage = min(coverage, smoothstep(0.0, feather, p.y - rect.y)); }
        if ((clip.flags & CLIP_FEATHER_BOTTOM) != 0u) { coverage = min(coverage, smoothstep(0.0, feather, rect.w - p.y)); }
        if ((clip.flags & CLIP_FEATHER_LEFT) != 0u) { coverage = min(coverage, smoothstep(0.0, feather, p.x - rect.x)); }
        if ((clip.flags & CLIP_FEATHER_RIGHT) != 0u) { coverage = min(coverage, smoothstep(0.0, feather, rect.z - p.x)); }
        id = clip.parent_id;
    }
    return coverage;
}

float clip_coverage_at(vec2 root_position, uint id, uint stop) {
    if (id == CLIP_ROOT || id == stop) {
        return 1.0;
    }
    if (frame.details.w > 0.0) {
        uint slot = uint(frame.details.z);
        vec2 texture_extent = vec2(textureSize(sampler2D(images[nonuniformEXT(slot)], image_sampler), 0));
        return textureLod(sampler2D(images[nonuniformEXT(slot)], image_sampler), (gl_FragCoord.xy + frame.target_origin_px) / texture_extent, 0.0).r;
    }
    return clip_partial_at(root_position, id, stop, 8u);
}

#endif
