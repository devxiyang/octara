using HollowMesh = mesh<DrawVertex, void, 16, 8, topology::triangle>;

struct HollowDispatch {
    uint4 ranks_and_start;
    float4 hole;
};

static float4 hollow_strip(float4 bounds, float4 hole, uint side) {
    hole = intersect_clip(bounds, hole);
    if (any(hole.zw <= 0.0f)) {
        return side == 0u ? bounds : float4(0.0f);
    }
    float2 far = bounds.xy + bounds.zw;
    float2 inner_far = hole.xy + hole.zw;
    switch (side) {
        case 0u: return float4(bounds.xy, bounds.z, hole.y - bounds.y);
        case 1u: return float4(bounds.x, inner_far.y, bounds.z, far.y - inner_far.y);
        case 2u: return float4(bounds.x, hole.y, hole.x - bounds.x, hole.w);
        default: return float4(inner_far.x, hole.y, far.x - inner_far.x, hole.w);
    }
}

[[mesh]] void hollow_mesh(
    HollowMesh output, uint group [[threadgroup_position_in_grid]], uint lane [[thread_index_in_threadgroup]],
    constant Globals& globals [[buffer(0)]], constant HollowDispatch& dispatch [[buffer(1)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]]
) {
    uint4 ranks_and_start = dispatch.ranks_and_start;
    uint id = ranks_and_start.z + group;
    DrawInst draw = draws[id];
    float4 hole = ranks_and_start.w != 0u ? dispatch.hole : draw.core;
    float4 strip = hollow_strip(draw.bounds, hole, lane);
    uint visible = uint(all(strip.zw > 0.0f));
    uint index = simd_prefix_exclusive_sum(visible);
    uint count = simd_sum(visible);
    if (lane == 0u) {
        output.set_primitive_count(count * 2u);
    }
    if (visible != 0u) {
        uint base = index * 4u;
        for (uint i = 0u; i < 4u; ++i) {
            output.set_vertex(base + i, pull_vertex(i, id, strip, draw, globals, clips, spatials, chunks, ranks_and_start.xy));
        }
        uint primitive_indices[6] = {0u, 1u, 2u, 2u, 1u, 3u};
        for (uint i = 0u; i < 6u; ++i) {
            output.set_index(index * 6u + i, base + primitive_indices[i]);
        }
    }
}
