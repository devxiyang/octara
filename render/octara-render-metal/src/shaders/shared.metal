#include <metal_stdlib>
using namespace metal;

// These storage rows mirror the #[repr(C)] tables in octara-render's frame plan.
struct Globals {
    float2 size;
    float2 origin;
};

struct ClipNode {
    float4 rect;
    float4 radius;
    uint parent;
    uint spatial;
    uint flags;
    uint pad;
};

struct alignas(128) CompositorSlot {
    float4x4 transform;
    float4 clip_rect;
    float4 color_mul;
    float4 reveal_tint;
    float clip_radius;
    uint reveal_byte_limit;
    uint flags;
    uint layer_tex_idx;
};

static_assert(sizeof(CompositorSlot) == 128 && alignof(CompositorSlot) == 128, "CompositorSlot ABI");

struct alignas(32) ChunkHeader {
    uint rank_base;
    uint spatial_slot;
    uint ancestor_clip;
    uint flags;
    float4 clip_rect;
};

static_assert(sizeof(ChunkHeader) == 32 && alignof(ChunkHeader) == 32, "ChunkHeader stride");

struct DrawInst {
    float4 bounds;
    float4 clip;
    float4 core;
    float depth;
    uint payload;
    uint clip_head;
    uint flags;
};

struct DrawVertex {
    float4 position [[position]];
    uint instance [[flat]];
};

static_assert(sizeof(Globals) == 16, "Globals layout");
static_assert(sizeof(ClipNode) == 48, "ClipNode stride");
static_assert(sizeof(DrawInst) == 64, "DrawInst stride");

constant uint FRACTIONAL_CLIP = 1u;
constant uint SPATIAL_CLIP = 2u;
constant uint SPATIAL_SHIFT = 2u;
constant uint RECT_PREFIX = 1u;
constant uint CLIP_HORIZONTAL = 2u;
constant uint CLIP_VERTICAL = 4u;

static float2 spatial_offset(uint id, constant CompositorSlot* spatials) {
    return id == 0u ? float2(0.0f) : spatials[id].transform[3].xy;
}

static float2 draw_offset(DrawInst draw, constant CompositorSlot* spatials, device const ChunkHeader* chunks) {
    return spatial_offset(chunks[draw.flags >> SPATIAL_SHIFT].spatial_slot, spatials);
}

static float draw_depth(DrawInst draw, device const ChunkHeader* chunks, uint2 ranks = uint2(0u)) {
    const ChunkHeader header = chunks[draw.flags >> SPATIAL_SHIFT];
    return header.flags == 0u ? draw.depth :
        (float(header.rank_base + ranks.x) + draw.depth) / float(ranks.y == 0u ? header.flags : ranks.y);
}

static uint clip_head(DrawInst draw, device const ChunkHeader* chunks) {
    return draw.clip_head != 0u ? draw.clip_head : chunks[draw.flags >> SPATIAL_SHIFT].ancestor_clip;
}

static float4 world_clip(ClipNode node, constant CompositorSlot* spatials) {
    float2 pos = node.rect.xy + spatial_offset(node.spatial, spatials);
    if ((node.flags & CLIP_HORIZONTAL) != 0u) {
        return float4(pos.x, node.rect.y, node.rect.zw);
    }
    if ((node.flags & CLIP_VERTICAL) != 0u) {
        return float4(node.rect.x, pos.y, node.rect.zw);
    }
    return float4(pos, node.rect.zw);
}

static float4 intersect_clip(float4 a, float4 b) {
    float2 lo = max(a.xy, b.xy);
    return float4(lo, min(a.xy + a.zw, b.xy + b.zw) - lo);
}

static DrawVertex pull_vertex(
    uint vertex_id, uint id, float4 rect, DrawInst draw, constant Globals& globals,
    device const ClipNode* clips, constant CompositorSlot* spatials, device const ChunkHeader* chunks, uint2 ranks
) {
    float2 corner = float2(vertex_id & 1u, vertex_id >> 1u);
    float2 origin = rect.xy + draw_offset(draw, spatials, chunks);
    float4 clip = draw.clip;
    float pad = (draw.flags & FRACTIONAL_CLIP) != 0u ? 0.5f : 0.0f;
    if ((draw.flags & SPATIAL_CLIP) != 0u) {
        ClipNode inner = clips[clip_head(draw, chunks) - 1u];
        clip = intersect_clip(chunks[draw.flags >> SPATIAL_SHIFT].clip_rect, world_clip(inner, spatials));
        uint head = inner.parent;
        while (head != 0u && all(clip.zw > 0.0f)) {
            ClipNode outer = clips[head - 1u];
            clip = intersect_clip(clip, world_clip(outer, spatials));
            head = outer.parent;
        }
        pad = 0.5f;
    }
    float2 lo = max(origin, clip.xy - pad);
    float2 hi = max(lo, min(origin + rect.zw, clip.xy + clip.zw + pad));
    float2 point = any(clip.zw <= 0.0f) ? lo : lo + corner * (hi - lo);
    float2 local = (point - globals.origin) / globals.size;
    return {float4(local.x * 2.0f - 1.0f, 1.0f - local.y * 2.0f, draw_depth(draw, chunks, ranks), 1.0f), id};
}

vertex DrawVertex draw_vertex(
    uint vertex_id [[vertex_id]], uint id [[instance_id]], constant Globals& globals [[buffer(0)]], constant uint2& ranks [[buffer(1)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]]
) {
    DrawInst draw = draws[id];
    return pull_vertex(vertex_id, id, draw.bounds, draw, globals, clips, spatials, chunks, ranks);
}

vertex DrawVertex draw_core_vertex(
    uint vertex_id [[vertex_id]], uint id [[instance_id]], constant Globals& globals [[buffer(0)]], constant uint2& ranks [[buffer(1)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]]
) {
    DrawInst draw = draws[id];
    return pull_vertex(vertex_id, id, draw.core, draw, globals, clips, spatials, chunks, ranks);
}

static bool in_core(float2 p, float4 core) {
    // Core bounds are pixel-aligned, so sample centers fall on neither shared edge.
    return all(p >= core.xy) && all(p < core.xy + core.zw);
}

static float2 quad_uv(float2 p, float4 rect) {
    return clamp((p - rect.xy) / max(rect.zw, float2(0.000001f)), 0.0f, 1.0f);
}

static float3 srgb_to_linear(float3 color) {
    return select(pow((color + 0.055f) / 1.055f, float3(2.4f)), color / 12.92f, color <= 0.04045f);
}

static float4 unpack_color(uint rgba8) {
    float4 color = unpack_unorm4x8_to_float(rgba8);
    return float4(srgb_to_linear(color.rgb), color.a);
}

static float4 premultiply(float4 color) {
    return float4(color.rgb * color.a, color.a);
}

static float corner_distance(float distance, float2 p, float radius) {
    if (all(p < radius)) {
        return max(distance, length(radius - p) - radius);
    }
    return distance;
}

static float sd_round_rect(float2 p, float4 rect, float4 radii) {
    float2 near_edge = p - rect.xy;
    float2 far_edge = rect.zw - near_edge;
    float2 edge = -min(near_edge, far_edge);
    float distance = length(max(edge, float2(0.0f))) + min(max(edge.x, edge.y), 0.0f);
    distance = corner_distance(distance, near_edge, radii.x);
    distance = corner_distance(distance, float2(far_edge.x, near_edge.y), radii.y);
    distance = corner_distance(distance, far_edge, radii.z);
    return corner_distance(distance, float2(near_edge.x, far_edge.y), radii.w);
}

static float4 fit_radii(float2 size, float4 radii) {
    float horizontal = size.x / max(size.x, max(radii.x + radii.y, radii.w + radii.z));
    float vertical = size.y / max(size.y, max(radii.x + radii.w, radii.y + radii.z));
    return radii * min(horizontal, vertical);
}

static float coverage(float distance) {
    return clamp(0.5f - distance, 0.0f, 1.0f);
}

static float clip_chain_coverage(
    float2 p, uint head, bool spatial, device const ClipNode* clips, constant CompositorSlot* spatials
) {
    float alpha = 1.0f;
    while (head != 0u && alpha > 0.0f) {
        ClipNode node = clips[head - 1u];
        float4 rect = node.rect;
        if (spatial) {
            rect = world_clip(node, spatials);
            // Combine the rectangular ancestors up to the first rounded clip.
            if ((node.flags & RECT_PREFIX) != 0u) {
                head = node.parent;
                while (head != 0u) {
                    ClipNode outer = clips[head - 1u];
                    rect = intersect_clip(rect, world_clip(outer, spatials));
                    head = outer.parent;
                }
                return min(alpha, coverage(sd_round_rect(p, rect, float4(0.0f))));
            }
        }
        alpha = min(alpha, coverage(sd_round_rect(p, rect, node.radius)));
        head = node.parent;
    }
    return alpha;
}

static float clip_coverage(float2 p, DrawInst draw, device const ClipNode* clips, constant CompositorSlot* spatials, device const ChunkHeader* chunks) {
    uint head = clip_head(draw, chunks);
    if (head != 0u) {
        return clip_chain_coverage(p, head, (draw.flags & SPATIAL_CLIP) != 0u, clips, spatials);
    }
    // The vertex clamp already resolves integral rectangular clips.
    if ((draw.flags & FRACTIONAL_CLIP) != 0u) {
        return coverage(sd_round_rect(p, draw.clip, float4(0.0f)));
    }
    return 1.0f;
}

struct alignas(64) GradientInst {
    float4 start;
    float4 end;
    float4 border_color;
    float4 params;  // angle in degrees, start and end offsets, presence of a gradient
};

static_assert(sizeof(GradientInst) == 64 && alignof(GradientInst) == 64, "GradientInst stride");

static float4 unpack_radii(uint2 packed) {
    // Decode the nonnegative half floats in full precision, including their subnormals.
    uint4 halves = uint4(packed.x, packed.x >> 16u, packed.y, packed.y >> 16u) & 0x7fffu;
    float4 normal = as_type<float4>((halves << 13u) + 0x38000000u);
    float4 subnormal = float4(halves) * (1.0f / 16777216.0f);
    return select(normal, subnormal, halves < 0x0400u);
}

static float4 gradient_at(float2 p, float4 rect, GradientInst gradient) {
    float angle = gradient.params.x * (3.14159265358979f / 180.0f);
    float2 direction = float2(sin(angle), -cos(angle));
    float length = dot(rect.zw, abs(direction));
    float t = 0.5f;
    if (length > 0.0f) {
        t += dot(p - (rect.xy + rect.zw * 0.5f), direction) / length;
    }
    float span = gradient.params.z - gradient.params.y;
    float stop = span > 0.0f ? clamp((t - gradient.params.y) / span, 0.0f, 1.0f)
                             : float(t >= gradient.params.y);
    return mix(premultiply(gradient.start), premultiply(gradient.end), stop);
}


// Metal Tier 2 lays out texture resource IDs as a contiguous argument buffer.
struct AtlasTable {
    array<texture2d_array<float>, 32768> textures [[id(0)]];
};

static texture2d_array<float> atlas_texture(
    texture2d_array<float> bound, constant AtlasTable& table, uint flags, uint indexed
) {
    return indexed != 0u ? table.textures[(flags >> 1u) & 0x7fffu] : bound;
}
