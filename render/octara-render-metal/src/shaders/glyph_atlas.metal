#include "glyph_data.h"
#include "curves.h"

struct GlyphWork {
    uint dispatch_x;
    uint dispatch_y;
    uint dispatch_z;
    uint _pad0;
    uint4 draw;
    atomic_uint misses;
    uint epoch;
    uint generation;
    uint capacity;
};

kernel void glyph_begin(constant SceneRootPush &push [[buffer(0)]], device GlyphWork &work [[buffer(1)]],
                       device GlyphAtlasState &state [[buffer(2)]], constant uint2 &configuration [[buffer(3)]])
{
    device const SceneRoot &root = scene(push);
    device GpuFrameFeedback &feedback = *reinterpret_cast<device GpuFrameFeedback *>(root.frame_feedback_ptr);
    uint generation = configuration.x;
    work.capacity = configuration.y;
    if (state.generation != generation) {
        state.generation = generation;
        state.used = 0u;
    }
    work.generation = generation;
    work.epoch = ++state.epoch;
    work.dispatch_x = (feedback.visible_alpha_count + 63u) / 64u;
    work.dispatch_y = 1u;
    work.dispatch_z = 1u;
    work.draw = uint4(6u, 0u, 0u, 0u);
    atomic_store_explicit(&work.misses, 0u, memory_order_relaxed);
}

kernel void glyph_requests(constant SceneRootPush &push [[buffer(0)]], device GlyphWork &work [[buffer(1)]],
                           device GlyphAtlasEntry *map [[buffer(2)]], device GlyphAtlasSlot *slots [[buffer(3)]],
                           device uint2 *jobs [[buffer(4)]], uint id [[thread_position_in_grid]])
{
    device const SceneRoot &root = scene(push);
    device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
    if (id >= feedback.visible_alpha_count) {
        return;
    }
    uint reference = reinterpret_cast<device const uint *>(root.visible_alpha_ptr)[id];
    Primitive prim = get_primitive(root, reference);
    if ((prim.header.kind_and_flags & 15u) != PRIM_GlyphPrim || !uses_glyph_atlas(root, prim)) {
        return;
    }
    uint key = prim.payload.words[5];
    device GlyphAtlasEntry &entry = map[key];
    bool resident = entry.generation == work.generation && (entry.slot & 65535u) < work.capacity;
    if (!resident) {
        uint dimension = clamp(uint(ceil(2.0f * glyph_em_size(root, prim))) + 2u, 16u, atlas_cell);
        if (atomic_load_explicit(&entry.requested_dimension, memory_order_relaxed) < dimension) {
            atomic_fetch_max_explicit(&entry.requested_dimension, dimension, memory_order_relaxed);
        }
    }
    if (atomic_load_explicit(&entry.request_epoch, memory_order_relaxed) == work.epoch ||
        atomic_exchange_explicit(&entry.request_epoch, work.epoch, memory_order_relaxed) == work.epoch) {
        return;
    }
    if (resident) {
        atomic_store_explicit(&slots[entry.slot & 65535u].last_used_frame, work.epoch, memory_order_relaxed);
        return;
    }
    uint index = atomic_fetch_add_explicit(&work.misses, 1u, memory_order_relaxed);
    if (index < work.capacity * 9u / 10u) {
        jobs[index] = uint2(key, 0xffffffffu);
    }
}

static void install_glyph(device GlyphAtlasEntry *map, device GlyphAtlasSlot *slots, device uint2 &job,
                          uint slot, uint epoch, uint generation)
{
    uint key = job.x;
    slots[slot].owner = key;
    atomic_store_explicit(&slots[slot].last_used_frame, epoch, memory_order_relaxed);
    uint dimension = atomic_load_explicit(&map[key].requested_dimension, memory_order_relaxed);
    uint address = slot | (dimension << 16u);
    map[key].slot = address;
    map[key].generation = generation;
    job.y = address;
}

kernel void glyph_allocate(constant SceneRootPush &push [[buffer(0)]], device GlyphWork &work [[buffer(1)]],
                           device GlyphAtlasEntry *map [[buffer(2)]], device GlyphAtlasSlot *slots [[buffer(3)]],
                           device uint2 *jobs [[buffer(4)]], device GlyphAtlasState &state [[buffer(5)]],
                           uint lane [[thread_index_in_threadgroup]], uint subgroup [[simdgroup_index_in_threadgroup]],
                           uint simd_lane [[thread_index_in_simdgroup]])
{
    uint limit = work.capacity * 9u / 10u;
    uint count = min(atomic_load_explicit(&work.misses, memory_order_relaxed), limit);
    if (count == 0u) {
        return;
    }
    threadgroup uint first;
    if (lane == 0u) {
        first = state.used;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint fresh = min(count, limit - first);
    for (uint i = lane; i < fresh; i += 64u) {
        install_glyph(map, slots, jobs[i], first + i, work.epoch, work.generation);
    }
    if (lane == 0u) {
        state.used = first + fresh;
    }
    if (fresh != count) {
        threadgroup_barrier(mem_flags::mem_device);
        threadgroup uint2 minima[2];
        for (uint i = fresh; i < count; ++i) {
            uint2 oldest = uint2(0xffffffffu);
            for (uint slot = lane; slot < limit; slot += 64u) {
                uint frame = atomic_load_explicit(&slots[slot].last_used_frame, memory_order_relaxed);
                if (frame != work.epoch && frame < oldest.x) {
                    oldest = uint2(frame, slot);
                }
            }
            uint frame = simd_min(oldest.x);
            uint slot = simd_min(oldest.x == frame ? oldest.y : 0xffffffffu);
            if (simd_lane == 0u) {
                minima[subgroup] = uint2(frame, slot);
            }
            threadgroup_barrier(mem_flags::mem_threadgroup);
            if (lane == 0u) {
                uint2 winner = minima[0].x <= minima[1].x ? minima[0] : minima[1];
                if (winner.y != 0xffffffffu) {
                    map[slots[winner.y].owner].generation = 0u;
                    install_glyph(map, slots, jobs[i], winner.y, work.epoch, work.generation);
                }
            }
            threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);
        }
    }
    if (lane == 0u) {
        device const SceneRoot &root = scene(push);
        device GpuFrameFeedback &feedback = *reinterpret_cast<device GpuFrameFeedback *>(root.frame_feedback_ptr);
        feedback.glyph_miss_count = count;
        work.draw.y = count;
    }
}

struct GlyphRasterOut {
    float4 position [[position]];
    float2 point;
    uint slice [[render_target_array_index]];
    float4 bounds [[flat]];
    uint first [[flat]];
    uint count [[flat]];
    uint flags [[flat]];
    uint2 table [[flat]];
};

vertex GlyphRasterOut glyph_raster_vertex(constant SceneRootPush &push [[buffer(0)]], device const uint2 *jobs [[buffer(1)]],
                                         uint vertex_id [[vertex_id]], uint instance [[instance_id]])
{
    GlyphRasterOut out = {};
    uint2 job = jobs[instance];
    uint slot = job.y & 65535u;
    if (slot >= atlas_capacity) {
        out.position = float4(-2.0f, -2.0f, 0.0f, 1.0f);
        return out;
    }
    constexpr uint2 corners[6] = { uint2(0, 0), uint2(1, 0), uint2(0, 1), uint2(0, 1), uint2(1, 0), uint2(1, 1) };
    float2 uv = float2(corners[vertex_id]);
    float dimension = float(job.y >> 16u);
    float2 pixel = float2(glyph_cell(slot)) + uv * dimension;
    out.position = float4(pixel * (2.0f / float(atlas_side)) * float2(1.0f, -1.0f) + float2(-1.0f, 1.0f), 0.0f, 1.0f);
    device const OutlineTable &table = glyph_outlines(scene(push));
    GlyphOutline outline = glyph_outline(table, job.x);
    out.bounds = float4(outline.bounds);
    float2 span = out.bounds.zw - out.bounds.xy;
    float2 expanded_uv = (uv * dimension - 1.0f) / (dimension - 2.0f);
    out.point = out.bounds.xy + expanded_uv * span;
    out.slice = slot / atlas_slots_per_slice;
    out.first = outline.first_band;
    out.count = outline.band_count;
    out.flags = outline.flags;
    out.table = as_type<uint2>(table.curves);
    return out;
}

fragment half glyph_raster_fragment(GlyphRasterOut in [[stage_in]])
{
    CurvePayload glyph = { packed_float4(in.bounds), 0u, in.first, in.count, in.flags };
    device const CurveTable &table = *reinterpret_cast<device const CurveTable *>(as_type<ulong>(in.table));
    return curve_coverage(table, glyph, in.point);
}
