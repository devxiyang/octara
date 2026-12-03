#include "scene_compute.h"

static device GpuFrameFeedback &feedback(device const SceneRoot &root)
{
    return *reinterpret_cast<device GpuFrameFeedback *>(root.frame_feedback_ptr);
}

static device WorldSpatial *worlds(device const SceneRoot &root)
{
    return reinterpret_cast<device WorldSpatial *>(root.world_spatial_ptr);
}

constant float scrollbar_delay = 0.7f;
constant float scrollbar_fade = 0.23f;

struct SpatialLevel {
    uint depth;
    uint preserve_anchor_offsets;
};

struct TrackSample {
    float4 value;
    bool active;
};

// An 8-byte clock is shared with hosts. Split its mantissa so subtracting two
// timestamps retains millisecond-scale intervals even in a long-lived process.
static float2 timestamp_parts(ulong bits)
{
    int exponent = int((bits >> 52u) & 2047u);
    ulong word = bits & 0x000ffffffffffffful;
    word |= exponent != 0 ? 0x0010000000000000ul : 0ul;
    float sign = (bits >> 63u) != 0 ? -1.0f : 1.0f;
    int shift = max(exponent, 1) - 1075;
    return sign * float2(ldexp(float(uint(word >> 29u)), shift + 29),
                         ldexp(float(uint(word & 0x1ffffffful)), shift));
}

static float elapsed(ulong now, ulong start)
{
    float2 interval = timestamp_parts(now) - timestamp_parts(start);
    return interval.x + interval.y;
}

static float max_abs(float4 value)
{
    value = abs(value);
    return max(max(value.x, value.y), max(value.z, value.w));
}

static TrackSample spring(device const GpuMotionTrack &track, float time, float4 velocity)
{
    float stiffness = max(track.stiffness, 1.0e-6f);
    float damping = max(track.damping, 0.0f) * 0.5f;
    float discriminant = stiffness - damping * damping;
    float4 goal = float4(track.to);
    float4 displacement = float4(track.from) - goal;
    if (discriminant > 1.0e-5f * stiffness) {
        float frequency = sqrt(discriminant);
        float wave = time * frequency;
        float falloff = exp(-damping * time);
        float4 coefficient = (velocity + damping * displacement) / frequency;
        float4 oscillation = displacement * cos(wave) + coefficient * sin(wave);
        velocity = falloff * ((coefficient * cos(wave) - displacement * sin(wave)) * frequency - damping * oscillation);
        displacement = falloff * oscillation;
    } else if (discriminant < -1.0e-5f * stiffness) {
        float rate = sqrt(-discriminant);
        // Equivalent to -damping + rate and stable under strong overdamping.
        float slow = -stiffness / (damping + rate);
        float fast = -damping - rate;
        float4 weight = (velocity - fast * displacement) / (slow - fast);
        float4 a = weight * exp(time * slow);
        float4 b = (displacement - weight) * exp(time * fast);
        displacement = a + b;
        velocity = slow * a + fast * b;
    } else {
        float falloff = exp(-damping * time);
        float4 coefficient = velocity + damping * displacement;
        float4 transient = displacement + coefficient * time;
        displacement = transient * falloff;
        velocity = (coefficient - damping * transient) * falloff;
    }
    float epsilon = max(track.rest_epsilon, 1.0e-6f);
    bool unsettled = max_abs(displacement) > epsilon || max_abs(velocity) > epsilon * sqrt(stiffness);
    return {unsettled ? goal + displacement : goal, unsettled};
}

static float bezier_component(float t, float p1, float p2)
{
    float u = 1.0f - t;
    return ((3.0f * p1 * u + 3.0f * p2 * t) * u + t * t) * t;
}

static float cubic_bezier(float x, float4 handles)
{
    if (x <= 0.0f || x >= 1.0f) {
        return x;
    }
    float minimum = 0.0f;
    float maximum = 1.0f;
    for (uint step = 0; step < 14; ++step) {
        float middle = (minimum + maximum) * 0.5f;
        if (bezier_component(middle, saturate(handles.x), saturate(handles.z)) < x) {
            minimum = middle;
        } else {
            maximum = middle;
        }
    }
    return bezier_component((minimum + maximum) * 0.5f, handles.y, handles.w);
}

static TrackSample sample_track(device const SceneRoot &root, uint index, device const GpuMotionTrack &track, float time)
{
    float4 from = float4(track.from);
    float4 to = float4(track.to);
    if (time < 0.0f) {
        return {from, true};
    }
    if (track.kind == MOTION_SPRING) {
        return spring(track, time, reinterpret_cast<device const float4 *>(root.track_velocities_ptr)[index]);
    }
    if (track.kind == MOTION_MOMENTUM) {
        float friction = max(track.stiffness, 1.0e-6f);
        float4 distance = (from - to) * exp(-friction * time);
        bool active = max_abs(distance) > max(track.rest_epsilon, 1.0e-6f) && (track.duration_s <= 0.0f || time < track.duration_s);
        return {active ? to + distance : to, active};
    }
    if (track.kind == MOTION_CARET_BLINK) {
        float period = max(track.duration_s, 1.0e-6f);
        return {fract(time / period) < 0.5f ? from : to, true};
    }
    float progress = track.duration_s > 0.0f ? saturate(time / track.duration_s) : 1.0f;
    if (track.kind == MOTION_CUBIC_BEZIER) {
        progress = cubic_bezier(progress, reinterpret_cast<device const float4 *>(root.track_velocities_ptr)[index]);
    } else if (track.kind == MOTION_FOCUS_MORPH) {
        progress = progress * progress * progress * (progress * (progress * 6.0f - 15.0f) + 10.0f);
    }
    return {mix(from, to, progress), time < track.duration_s};
}

static void request_frame(device const SceneRoot &root)
{
    atomic_fetch_or_explicit(reinterpret_cast<device atomic_uint *>(&feedback(root).any_track_active), 1u, memory_order_relaxed);
}

kernel void octara_clear_feedback(constant SceneRootPush &push [[buffer(0)]])
{
    feedback(compute_scene(push)) = GpuFrameFeedback{};
}

kernel void octara_motion_tracks(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index >= root.active_track_count) {
        return;
    }
    device const GpuMotionTrack &track = reinterpret_cast<device const GpuMotionTrack *>(root.tracks_ptr)[index];
    TrackSample sample = sample_track(root, index, track, elapsed(root.frame_time_s, track.start_time_s));
    reinterpret_cast<device float4 *>(root.track_values_ptr)[index] = sample.value;
    if (sample.active) {
        request_frame(root);
    }
}

static float4 value(device const SceneRoot &root, uint index, float4 identity)
{
    if (index >= root.active_track_count) {
        return identity;
    }
    return reinterpret_cast<device const float4 *>(root.track_values_ptr)[index];
}

static float2 scroll(device const SceneRoot &root, device const SpatialNode &node)
{
    return float2(node.local_scroll) + value(root, node.track_offset_id, float4(0.0f)).xy;
}

static float4 viewport(device const SceneRoot &root)
{
    return float4(0.0f, 0.0f, float2(root.viewport_px) / max(root.scale_factor, 1.0e-6f));
}

static WorldSpatial identity_world(device const SceneRoot &root)
{
    WorldSpatial world = {};
    world.world_scale = packed_float2(1.0f);
    world.world_clip = packed_float4(viewport(root));
    world.world_opacity = 1.0f;
    world.flags = WORLD_VISIBLE;
    return world;
}

static float4 surviving_radii(float4 original, float4 radii, float4 intersection)
{
    bool4 same = original == intersection;
    return select(float4(0.0f), radii,
        bool4(same.x && same.y, same.z && same.y, same.z && same.w, same.x && same.w));
}

kernel void octara_world_spatial(
    constant SceneRootPush &push [[buffer(0)]], constant SpatialLevel &level [[buffer(1)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    device WorldSpatial *world = worlds(root);
    if (index >= root.spatial_node_count) {
        return;
    }
    device const SpatialNode *nodes = reinterpret_cast<device const SpatialNode *>(root.spatial_nodes_ptr);
    device const SpatialNode &node = nodes[index];
    if (node.depth != level.depth) {
        return;
    }
    bool has_parent = node.parent < root.spatial_node_count;
    WorldSpatial parent = has_parent ? world[node.parent] : identity_world(root);
    float2 parent_scale = float2(parent.world_scale);
    float2 origin = float2(node.local_origin);
    if (!(node.flags & SPATIAL_SCROLL)) {
        origin += value(root, node.track_offset_id, float4(0.0f)).xy;
    }
    if (has_parent && (nodes[node.parent].flags & SPATIAL_SCROLL)) {
        origin -= scroll(root, nodes[node.parent]);
    }
    origin = float2(parent.world_origin) + origin * parent_scale;
    SpatialExtra extra = {};
    if (node.flags & (SPATIAL_STICKY | SPATIAL_TRANSFORM_2D | SPATIAL_ROUNDED_CLIP)) {
        extra = reinterpret_cast<device const SpatialExtra *>(root.spatial_extras_ptr)[node.extra_id];
    }
    if (node.flags & SPATIAL_STICKY) {
        float4 limits = float4(extra.sticky_limits);
        origin = clamp(origin, limits.xy, limits.zw);
    }

    WorldSpatial output = {};
    if (level.preserve_anchor_offsets != 0u && (world[index].flags & WORLD_ANCHOR_ADJUSTED)) {
        output.flags = world[index].flags & (WORLD_ANCHOR_ADJUSTED | WORLD_ANCHOR_FLIPPED);
        output.anchor_shift = world[index].anchor_shift;
        origin += float2(output.anchor_shift);
    }
    float2 scale = parent_scale;
    if (node.flags & SPATIAL_TRANSFORM_2D) {
        scale *= float2(extra.local_scale);
    }
    float4 clip = float4(parent.world_clip);
    float4 radii = float4(parent.clip_radii);
    if (node.flags & SPATIAL_HAS_CLIP) {
        float4 local = float4(node.local_clip) * scale.xyxy + origin.xyxy;
        float4 bounds = float4(min(local.xy, local.zw), max(local.xy, local.zw));
        float4 intersection = float4(max(clip.xy, bounds.xy), min(clip.zw, bounds.zw));
        radii = surviving_radii(clip, radii, intersection);
        if (node.flags & SPATIAL_ROUNDED_CLIP) {
            float4 own = unpack_visual_half4(uint2(extra.clip_radii[0], extra.clip_radii[1])) * min(abs(scale.x), abs(scale.y));
            radii = max(radii, surviving_radii(bounds, own, intersection));
        }
        clip = intersection;
    }
    float opacity = saturate(parent.world_opacity * float(as_type<half2>(node.opacity_elevation).x) * value(root, node.track_opacity_id, float4(1.0f)).x);
    output.world_origin = packed_float2(origin);
    output.world_scale = packed_float2(scale);
    output.world_clip = packed_float4(clip);
    output.clip_radii = packed_float4(radii);
    output.world_opacity = opacity;
    output.flags |= all(clip.zw > clip.xy) && opacity > 0.0f ? WORLD_VISIBLE : WORLD_CLIPPED_OUT;
    world[index] = output;
}

static float2 anchor_position(uint side, float4 target, float2 size, float gap)
{
    float2 center = (target.xy + target.zw - size) * 0.5f;
    switch (side & 3u) {
    case 0: return float2(center.x, target.y - size.y - gap);
    case 1: return float2(target.z + gap, center.y);
    case 2: return float2(center.x, target.w + gap);
    default: return float2(target.x - size.x - gap, center.y);
    }
}

static float main_overflow(uint side, float2 origin, float2 size, float2 boundary)
{
    switch (side & 3u) {
    case 0: return max(-origin.y, 0.0f);
    case 1: return max(origin.x + size.x - boundary.x, 0.0f);
    case 2: return max(origin.y + size.y - boundary.y, 0.0f);
    default: return max(-origin.x, 0.0f);
    }
}

kernel void octara_anchors(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index >= root.anchor_count) {
        return;
    }
    device const AnchorConstraint &anchor = reinterpret_cast<device const AnchorConstraint *>(root.anchors_ptr)[index];
    if (anchor.target_spatial_id >= root.spatial_node_count || anchor.anchor_spatial_id >= root.spatial_node_count) {
        return;
    }
    device WorldSpatial *world = worlds(root);
    device const WorldSpatial &reference = world[anchor.anchor_spatial_id];
    device WorldSpatial &floating = world[anchor.target_spatial_id];
    device const SpatialNode &node = reinterpret_cast<device const SpatialNode *>(root.spatial_nodes_ptr)[anchor.anchor_spatial_id];
    float2 reference_scale = float2(reference.world_scale);
    float4 target = float4(node.local_clip) * reference_scale.xyxy + float2(reference.world_origin).xyxy;
    float2 scale = max(abs(float2(floating.world_scale)), 1.0e-6f);
    float2 size = max(float2(anchor.floating_size), 0.0f) * scale;
    float2 boundary = viewport(root).zw;
    float margin = max(anchor.margin_px, 0.0f);
    uint side = anchor.preferred_side & 3u;
    uint opposite = side ^ 2u;
    float2 initial = anchor_position(side, target, size, margin);
    float2 reverse = anchor_position(opposite, target, size, margin);
    bool flipped = (anchor.flags & ANCHOR_AUTO_FLIP)
        && main_overflow(opposite, reverse, size, boundary) < main_overflow(side, initial, size, boundary);
    float2 origin = flipped ? reverse : initial;
    if (anchor.flags & ANCHOR_CLAMP_VIEWPORT) {
        origin = clamp(origin, float2(0.0f), max(boundary - size, 0.0f));
    }
    floating.anchor_shift = packed_float2(origin - float2(floating.world_origin));
    floating.flags |= WORLD_ANCHOR_ADJUSTED | (flipped ? WORLD_ANCHOR_FLIPPED : 0u);

    if ((anchor.flags & ANCHOR_WRITE_ARROW_OFFSET) && anchor.arrow_page_prim_ref != 0xffffffffu) {
        float4 rect = rect_for(authored_primitive(root, anchor.arrow_page_prim_ref));
        float2 dimensions = max(rect.zw - rect.xy, 0.0f);
        float2 center = ((target.xy + target.zw) * 0.5f - origin) / scale;
        uint direction = flipped ? opposite : side;
        float2 local_size = size / scale;
        float2 start = clamp(center - 0.5f * dimensions, 0.0f, max(local_size - dimensions, 0.0f));
        if ((direction & 1u) == 0u) {
            start.y = direction == 0u ? local_size.y - 0.5f * dimensions.y : -0.5f * dimensions.y;
        } else {
            start.x = direction == 3u ? local_size.x - 0.5f * dimensions.x : -0.5f * dimensions.x;
        }
        write_rect(root, anchor.arrow_page_prim_ref, float4(start, start + dimensions));
    }
}

kernel void octara_scrollbars(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index >= root.scrollbar_count) {
        return;
    }
    device const ScrollbarDesc &bar = reinterpret_cast<device const ScrollbarDesc *>(root.scrollbars_ptr)[index];
    if (bar.scroll_spatial_id >= root.spatial_node_count || bar.target_page_prim_ref == 0xffffffffu) {
        return;
    }
    device const SpatialNode &port = reinterpret_cast<device const SpatialNode *>(root.spatial_nodes_ptr)[bar.scroll_spatial_id];
    float4 inset = float4(bar.track_insets);
    float4 track = float4(port.local_clip) + float4(inset.w, inset.x, -inset.y, -inset.z);
    uint axis = (bar.axis & 1u) == SCROLLBAR_VERTICAL ? 1u : 0u;
    uint cross = axis ^ 1u;
    float length = max(track[axis + 2u] - track[axis], 0.0f);
    float overflow = max(bar.content_extent - bar.viewport_extent, 0.0f);
    float length_fraction = saturate(bar.viewport_extent / max(bar.content_extent, 1.0e-6f));
    float thumb = min(max(length * length_fraction, bar.min_thumb_px), length);
    float fraction = saturate(scroll(root, port)[axis] / max(overflow, 1.0e-6f));
    float inactive = elapsed(root.frame_time_s, bar.last_active_time_s);
    float fade = 1.0f - saturate((inactive - scrollbar_delay) / scrollbar_fade);
    Primitive thumb_shape = authored_primitive(root, bar.target_page_prim_ref);
    float alpha = float(thumb_shape.payload.words[4] >> 24u);
    if (bar.axis & SCROLLBAR_ENGAGED) {
        alpha = min(alpha * (0.8f / 0.55f), 255.0f);
    }
    float4 rect = rect_for(thumb_shape);
    float width = max(rect[cross + 2u] - rect[cross], 0.0f);
    rect[cross + 2u] = track[cross + 2u];
    rect[cross] = rect[cross + 2u] - width;
    rect[axis] = track[axis] + (length - thumb) * fraction;
    rect[axis + 2u] = rect[axis] + thumb;
    write_rect(root, bar.target_page_prim_ref, rect);
    uint rgba = (thumb_shape.payload.words[4] & 0x00ffffffu) | (uint(alpha * (overflow > 0.0f ? fade : 0.0f) + 0.5f) << 24u);
    write_color(root, bar.target_page_prim_ref, rgba);
    if (overflow > 0.0f && inactive >= 0.0f && fade > 0.0f) {
        request_frame(root);
    }
}
