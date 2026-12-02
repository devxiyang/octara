#include "glyph_data.h"

struct CommandArguments {
    command_buffer commands [[id(0)]];
    render_pipeline_state opaque [[id(1)]];
    render_pipeline_state cutout [[id(2)]];
    render_pipeline_state quad [[id(3)]];
    render_pipeline_state shadow [[id(4)]];
    render_pipeline_state glyph [[id(5)]];
    render_pipeline_state curve [[id(6)]];
    render_pipeline_state backdrop [[id(7)]];
    array<render_pipeline_state, 64> materials [[id(8)]];
    render_pipeline_state ordered_cutout [[id(72)]];
    ulong material_mask [[id(73)]];
};

struct CheckpointConfiguration {
    uint count;
    uint painter_order;
};

struct PageCounts {
    uint4 counts;
    uint4 offsets;
    uint4 runs;
    uint2 run_offsets;
    uint2 _pad;
};

static_assert(sizeof(PageCounts) == 64, "cull page count storage");

constant uint solid_class = 1u;
constant uint cutout_class = 2u;
constant uint alpha_class = 4u;
constant uint core_class = 8u;
constant uint hit_class = 16u;
constant uint rank_mask = 63u;
constant uint class_shift = 18u;
constant uint class_mask = 31u;
constant uint head_flag = 1u << 23;
constant uint run_shift = 24u;
constant uint rounded_key = 1u << 4;
constant uint checkpoint_shift = 11u;

static uint checkpoint_region(device const uint2 *checkpoints, uint count, uint position)
{
    uint begin = 0u;
    uint end = count;
    while (begin < end) {
        uint mid = begin + (end - begin) / 2u;
        if (checkpoints[mid].x < position) {
            begin = mid + 1u;
        } else {
            end = mid;
        }
    }
    return begin << checkpoint_shift;
}

static bool needs_checkpoint(Primitive prim, uint kind)
{
    return (kind == PRIM_BackdropEffect && float(as_type<half2>(prim.payload.words[5]).x) > 0.0f && isfinite(float(as_type<half2>(prim.payload.words[5]).x))) ||
           (kind == PRIM_CustomMaterialOrMesh && (prim.payload.words[5] & (EXTENSION_MESH | EXTENSION_TILE)));
}

static uint4 prefix(uint4 count)
{
    return uint4(simd_prefix_exclusive_sum(count.x), simd_prefix_exclusive_sum(count.y),
                 simd_prefix_exclusive_sum(count.z), simd_prefix_exclusive_sum(count.w));
}

// A summary is (number of runs, first key, last key, reserved). Concatenation
// is associative and merges an equal-kind pair at the adjoining boundary.
static uint4 append_runs(uint4 before, uint4 after)
{
    if (before.x == 0u) {
        return after;
    }
    if (after.x == 0u) {
        return before;
    }
    return uint4(before.x + after.x - uint(before.z == after.y), before.y, after.z, 0);
}

static uint alpha_key(device const SceneRoot &root, Primitive prim)
{
    uint kind = prim.header.kind_and_flags & 15u;
    uint variant = kind == PRIM_SolidOpaque ? PRIM_RoundedQuad : kind;
    if (kind == PRIM_GlyphPrim && !uses_glyph_atlas(root, prim) && !(prim.header.kind_and_flags & embedded_color_glyph)) {
        variant = PRIM_AnalyticCurve;
    }
    bool rounded = any(float4(spatial(root, prim).clip_radii) > 0.0f);
    uint material_slot = kind == PRIM_CustomMaterialOrMesh ? prim.payload.words[4] : 0u;
    return variant | (rounded ? rounded_key : 0u) | (material_slot << 5u);
}

static float rounded_distance(float2 point, float4 rect, float4 radii)
{
    float2 extent = max((rect.zw - rect.xy) * 0.5f, 0.0f);
    float2 p = point - (rect.xy + rect.zw) * 0.5f;
    float radius = (p.y < 0.0f) ? ((p.x < 0.0f) ? radii.x : radii.y) : ((p.x < 0.0f) ? radii.w : radii.z);
    radius = clamp(radius, 0.0f, min(extent.x, extent.y));
    float2 q = abs(p) - extent + radius;
    return length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - radius;
}

static bool intersects(float4 a, float4 b)
{
    return all(a.xy < b.zw) && all(a.zw > b.xy) && all(a.zw > a.xy) && all(b.zw > b.xy);
}

static float4 intersection(float4 a, float4 b)
{
    return float4(max(a.xy, b.xy), min(a.zw, b.zw));
}

static bool contains(float4 bounds, float2 point)
{
    return all(point >= bounds.xy) && all(point < bounds.zw);
}

static bool page_visible(device const SceneRoot &root, device const PrimPageDesc &page, uint page_id, float4 view)
{
    device const WorldSpatial *world = reinterpret_cast<device const WorldSpatial *>(root.world_spatial_ptr);
    device const WorldSpatial &spatial_node = world[page.spatial_id];
    if (!(spatial_node.flags & WORLD_VISIBLE)) {
        return false;
    }
    bool dynamic = dynamic_primitive(root, page_id * primitives_per_page) != nullptr;
    if (!dynamic &&
        !intersects(world_rect(spatial_node, float4(page.local_bounds)), intersection(float4(spatial_node.world_clip), view))) {
        return false;
    }
    if (dynamic) {
        return true;
    }
    if (page.chunk_id == 0xffffffffu || root.chunk_bounds_ptr == 0) {
        return true;
    }
    device const ChunkBounds &chunk = reinterpret_cast<device const ChunkBounds *>(root.chunk_bounds_ptr)[page.chunk_id];
    device const WorldSpatial &chunk_node = world[chunk.spatial_id];
    return (chunk_node.flags & WORLD_VISIBLE) &&
        intersects(world_rect(chunk_node, float4(chunk.local_bounds)), intersection(float4(chunk_node.world_clip), view));
}

static uint classify(device const SceneRoot &root, Primitive prim, float4 view, bool painter_order, ulong material_mask)
{
    device const WorldSpatial &world = spatial(root, prim);
    if (!(world.flags & WORLD_VISIBLE)) {
        return 0;
    }
    uint kind = prim.header.kind_and_flags & 15u;
    float4 rect = world_rect(world, rect_for(prim));
    float4 bounds = rect;
    if (kind == PRIM_AnalyticShadow) {
        bounds += float4(-1.0, -1.0, 1.0, 1.0) * shadow_outset(prim);
    }
    float4 clip = intersection(float4(world.world_clip), view);
    if (!intersects(bounds, clip)) {
        return 0;
    }
    bool has_rounded_clip = any(float4(world.clip_radii) > 0.0f);
    bool opaque = world.world_opacity >= 1.0f && !has_rounded_clip;
    if (kind == PRIM_GlyphPrim && (prim.payload.words[5] == NO_TEXTURE ||
        ((prim.header.kind_and_flags & PRIM_TEXT_REVEAL) && ((prim.header.kind_and_flags >> PRIM_TEXT_REVEAL_SHIFT) & 255u) == 0u))) {
        return 0;
    }
    if (kind == PRIM_CodeGridOrProcedural || needs_checkpoint(prim, kind)) {
        return 0;
    }
    if (kind == PRIM_CustomMaterialOrMesh &&
        (prim.payload.words[4] >= 64u || !(material_mask & (1ul << prim.payload.words[4])))) {
        return 0;
    }
    uint classes = alpha_class;
    if (!painter_order && kind == PRIM_SolidOpaque && opaque && (prim.payload.words[4] >> 24) == 255u &&
        (prim.payload.words[5] == NO_TEXTURE || prim.payload.words[4] == 0xffffffffu)) {
        classes = solid_class;
    } else if (!painter_order && kind == PRIM_NativeCutout) {
        classes = cutout_class;
    } else if (!painter_order && kind == PRIM_RoundedQuad && opaque && (prim.payload.words[4] >> 24) == 255u &&
               prim.payload.words[5] == NO_TEXTURE && as_type<half2>(prim.payload.words[6]).y == 0.0h) {
        float4 core = opaque_core(root, prim, rect);
        if (all((core.zw - core.xy) * root.scale_factor >= 64.0f)) {
            classes |= solid_class | core_class;
        }
    }
    if ((root.flags & SCENE_PICKING) && prim.header.z_or_hit_id < (1u << 20) && kind != PRIM_AnalyticShadow &&
        contains(intersection(rect, clip), float2(root.pointer_px) / root.scale_factor)) {
        float2 point = float2(root.pointer_px) / root.scale_factor;
        bool inside = !has_rounded_clip || rounded_distance(point, float4(world.world_clip), float4(world.clip_radii)) <= 0.0f;
        if (kind == PRIM_NativeCutout) {
            float4 radii = unpack_visual_half4(uint2(prim.payload.words[4], prim.payload.words[5]));
            inside &= rounded_distance(point, rect, radii) <= 0.0f;
        } else if (kind == PRIM_RoundedQuad) {
            float distance = rounded_distance(point, rect, float4(float(as_type<half2>(prim.payload.words[6]).x)));
            float border = (prim.header.kind_and_flags & PRIM_LINEAR_GRADIENT) ? 0.0f : float(as_type<half2>(prim.payload.words[6]).y);
            inside &= distance <= 0.0f && (border <= 0.0f || distance + border >= 0.0f);
        }
        classes |= inside ? hit_class : 0u;
    }
    return classes;
}

kernel void octara_cull_pages(constant SceneRootPush &push [[buffer(0)]],
                              device PageCounts *page_counts [[buffer(1)]],
                              device uint *ranks [[buffer(2)]],
                              device const uint2 *checkpoints [[buffer(3)]],
                              constant CheckpointConfiguration &configuration [[buffer(4)]],
                              device const CommandArguments &args [[buffer(5)]],
                              uint order [[threadgroup_position_in_grid]],
                              uint slot [[thread_index_in_threadgroup]],
                              uint lane [[thread_index_in_simdgroup]],
                              uint simd_group [[simdgroup_index_in_threadgroup]])
{
    device const SceneRoot &root = scene(push);
    uint page_id = reinterpret_cast<device const uint *>(root.page_order_ptr)[order];
    device const PrimPageDesc &page = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr)[page_id];
    uint prim_count = page.segment_and_count & 255u;
    float4 view = float4(0.0f, 0.0f, float2(root.viewport_px) / root.scale_factor);
    threadgroup uint4 group_counts[2];
    threadgroup uint alpha_keys[64];
    threadgroup uint group_heads[2];
    uint classes = 0;
    uint key = 0;
    if (slot < prim_count && page_visible(root, page, page_id, view)) {
        Primitive prim = get_primitive(root, page_id * primitives_per_page + slot);
        classes = classify(root, prim, view, configuration.painter_order != 0u, args.material_mask);
        if (classes & alpha_class) {
            key = alpha_key(root, prim) | checkpoint_region(checkpoints, configuration.count, order * primitives_per_page + slot);
        }
    }
    uint4 counts = uint4((classes & solid_class) != 0, (classes & cutout_class) != 0, (classes & alpha_class) != 0, slot < prim_count);
    uint4 offsets = prefix(counts);
    if (lane == 31u) {
        group_counts[simd_group] = offsets + counts;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (simd_group != 0) {
        offsets += group_counts[0];
    }
    if (classes & alpha_class) {
        alpha_keys[offsets.z] = key;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    bool run_head = (classes & alpha_class) && (offsets.z == 0u || key != alpha_keys[offsets.z - 1u]);
    uint run_offset = simd_prefix_exclusive_sum(uint(run_head));
    if (lane == 31u) {
        group_heads[simd_group] = run_offset + uint(run_head);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (simd_group != 0u) {
        run_offset += group_heads[0];
    }
    if (slot == 0u) {
        uint4 total = group_counts[0] + group_counts[1];
        page_counts[order].counts = total;
        page_counts[order].runs = total.z != 0u ? uint4(group_heads[0] + group_heads[1], alpha_keys[0], alpha_keys[total.z - 1u], 0) : 0u;
    }
    simd_vote visible = simd_ballot(classes != 0u);
    if (visible.any() || slot < prim_count) {
        ranks[order * primitives_per_page + slot] = (classes << class_shift) |
            ((run_offset & rank_mask) << run_shift) | (run_head ? head_flag : 0u) |
            (offsets.x & rank_mask) | ((offsets.y & rank_mask) << 6) | ((offsets.z & rank_mask) << 12);
    }
}

static void record_draw(device const CommandArguments &args, uint index, render_pipeline_state pipeline, uint vertices, uint count, uint base)
{
    render_command draw(args.commands, index);
    draw.reset();
    draw.set_render_pipeline_state(pipeline);
    draw.draw_primitives(primitive_type::triangle, 0, vertices, count, base);
}

kernel void octara_scan_pages(constant SceneRootPush &push [[buffer(0)]],
                              device PageCounts *page_counts [[buffer(1)]],
                              device const CommandArguments &args [[buffer(2)]],
                              device uint2 *ranges [[buffer(3)]],
                              device uint2 &counters [[buffer(4)]],
                              device uint *dispatch [[buffer(5)]],
                              constant CheckpointConfiguration &configuration [[buffer(6)]],
                              uint index [[thread_index_in_threadgroup]],
                              uint lane [[thread_index_in_simdgroup]],
                              uint simd_group [[simdgroup_index_in_threadgroup]],
                              uint thread_count [[threads_per_threadgroup]])
{
    device const SceneRoot &root = scene(push);
    uint items_per_thread = (root.page_order_count + thread_count - 1u) / thread_count;
    uint begin = index * items_per_thread;
    uint end = min(begin + items_per_thread, root.page_order_count);
    threadgroup uint4 group_counts[8];
    threadgroup uint4 group_runs[8];
    uint4 count = 0u;
    uint4 runs = 0u;
    for (uint i = begin; i < end; ++i) {
        count += page_counts[i].counts;
        runs = append_runs(runs, page_counts[i].runs);
    }
    uint4 inclusive_runs = runs;
    for (uint step = 1u; step < 32u; step *= 2u) {
        uint4 preceding = simd_shuffle_up(inclusive_runs, ushort(step));
        if (lane >= step) {
            inclusive_runs = append_runs(preceding, inclusive_runs);
        }
    }
    uint4 exclusive_runs = simd_shuffle_up(inclusive_runs, 1);
    if (lane == 0u) {
        exclusive_runs = 0u;
    }
    uint4 offset = prefix(count);
    if (lane == 31u) {
        group_counts[simd_group] = offset + count;
        group_runs[simd_group] = inclusive_runs;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint4 earlier_runs = 0u;
    for (uint group = 0; group < simd_group; ++group) {
        offset += group_counts[group];
        earlier_runs = append_runs(earlier_runs, group_runs[group]);
    }
    earlier_runs = append_runs(earlier_runs, exclusive_runs);
    uint4 all_runs = append_runs(earlier_runs, runs);
    uint4 finish = offset + count;
    device const uint *page_order = reinterpret_cast<device const uint *>(root.page_order_ptr);
    device PrimPageDesc *pages = reinterpret_cast<device PrimPageDesc *>(root.page_descs_ptr);
    for (uint i = begin; i < end; ++i) {
        uint4 next = page_counts[i].runs;
        uint merge = uint(earlier_runs.x != 0u && next.x != 0u && earlier_runs.z == next.y);
        page_counts[i].run_offsets = uint2(earlier_runs.x, merge);
        earlier_runs = append_runs(earlier_runs, next);
        page_counts[i].offsets = offset;
        pages[page_order[i]].z_base = offset.w;
        offset += page_counts[i].counts;
    }
    if (index + 1u == thread_count) {
        device GpuFrameFeedback &feedback = *reinterpret_cast<device GpuFrameFeedback *>(root.frame_feedback_ptr);
        feedback.visible_opaque_count = finish.x + finish.y;
        feedback.visible_alpha_count = finish.z;
        feedback.scene_primitive_count = finish.w;
        uint opaque_draws = uint(finish.x != 0u) + uint(finish.y != 0u);
        uint alpha_draws = all_runs.x;
        feedback.indirect_draw_count = opaque_draws + alpha_draws;
        ranges[0] = uint2(0, opaque_draws);
        ranges[1] = uint2(2, alpha_draws);
        if (finish.x != 0u) {
            record_draw(args, 0, args.opaque, 6, finish.x, 0);
        }
        if (finish.y != 0u) {
            record_draw(args, uint(finish.x != 0u), args.cutout, 54, finish.y, finish.x);
        }
        uint jobs = max(alpha_draws, configuration.count + 1u);
        dispatch[0] = max(1u, (jobs + 63u) / 64u);
        dispatch[1] = 1u;
        dispatch[2] = 1u;
        counters = uint2(finish.x, 0);
    }
}

kernel void octara_scatter_pages(constant SceneRootPush &push [[buffer(0)]],
                                 device const PageCounts *page_counts [[buffer(1)]],
                                 device const uint *ranks [[buffer(2)]],
                                 device const atomic_uint &solid_count [[buffer(3)]],
                                 device atomic_uint &picked [[buffer(4)]],
                                 device uint2 *runs [[buffer(5)]],
                                 device const uint2 *checkpoints [[buffer(6)]],
                                 constant CheckpointConfiguration &configuration [[buffer(7)]],
                                 uint order [[threadgroup_position_in_grid]],
                                 uint slot [[thread_index_in_threadgroup]])
{
    device const SceneRoot &root = scene(push);
    uint page_id = reinterpret_cast<device const uint *>(root.page_order_ptr)[order];
    device const PrimPageDesc &page = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr)[page_id];
    if (slot >= (page.segment_and_count & 255u)) {
        return;
    }
    uint rank = ranks[order * primitives_per_page + slot];
    uint classes = (rank >> class_shift) & class_mask;
    uint reference = page_id * primitives_per_page + slot;
    uint4 offset = page_counts[order].offsets;
    if (classes & (solid_class | cutout_class)) {
        device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
        uint solids = atomic_load_explicit(&solid_count, memory_order_relaxed);
        device uint *opaque = reinterpret_cast<device uint *>(root.visible_opaque_ptr);
        if (classes & solid_class) {
            opaque[solids - 1u - (offset.x + (rank & rank_mask))] =
                reference | ((classes & core_class) ? opaque_core_flag : 0u);
        }
        if (classes & cutout_class) {
            opaque[feedback.visible_opaque_count - 1u - (offset.y + ((rank >> 6) & rank_mask))] = reference;
        }
    }
    if (classes & alpha_class) {
        device uint *alpha = reinterpret_cast<device uint *>(root.visible_alpha_ptr);
        uint output = offset.z + ((rank >> 12) & rank_mask);
        alpha[output] = reference;
        if (rank & head_flag) {
            uint2 run_offsets = page_counts[order].run_offsets;
            uint local_run = (rank >> run_shift) & rank_mask;
            if (local_run != 0u || run_offsets.y == 0u) {
                uint key = alpha_key(root, get_primitive(root, reference)) |
                           checkpoint_region(checkpoints, configuration.count, order * primitives_per_page + slot);
                runs[run_offsets.x + local_run - run_offsets.y] = uint2(output, key);
            }
        }
    }
    if (classes & hit_class) {
        atomic_fetch_max_explicit(&picked, 1u + order * primitives_per_page + slot, memory_order_relaxed);
    }
}

static void finish_picking(device const SceneRoot &root, device const atomic_uint &picked)
{
    uint winner = atomic_load_explicit(&picked, memory_order_relaxed);
    if (winner == 0u) {
        return;
    }
    winner -= 1u;
    uint page = reinterpret_cast<device const uint *>(root.page_order_ptr)[winner / primitives_per_page];
    Primitive primitive = get_primitive(root, page * primitives_per_page + (winner % primitives_per_page));
    device GpuFrameFeedback &feedback = *reinterpret_cast<device GpuFrameFeedback *>(root.frame_feedback_ptr);
    feedback.picked_node_packed = (min(primitive.order, 4095u) << 20) | primitive.header.z_or_hit_id;
}

static uint first_run(device const uint2 *runs, uint count, uint region)
{
    uint begin = 0u;
    uint end = count;
    while (begin < end) {
        uint mid = begin + (end - begin) / 2u;
        if ((runs[mid].y >> checkpoint_shift) < region) {
            begin = mid + 1u;
        } else {
            end = mid;
        }
    }
    return begin;
}

kernel void octara_encode_alpha(constant SceneRootPush &push [[buffer(0)]],
                                 device const atomic_uint &picked [[buffer(1)]],
                                 device const CommandArguments &args [[buffer(2)]],
                                 device uint2 *ranges [[buffer(3)]],
                                 device const uint2 *runs [[buffer(4)]],
                                 constant CheckpointConfiguration &configuration [[buffer(5)]],
                                 uint index [[thread_position_in_grid]],
                                 uint lane [[thread_index_in_simdgroup]])
{
    device const SceneRoot &root = scene(push);
    if (index == 0u && (root.flags & SCENE_PICKING)) {
        finish_picking(root, picked);
    }
    uint count = ranges[1].y;
    if (configuration.count != 0u && index <= configuration.count) {
        uint first = first_run(runs, count, index);
        uint end = first_run(runs, count, index + 1u);
        ranges[index + 2u] = uint2(ranges[1].x + first, end - first);
    }
    uint2 run = index < count ? runs[index] : uint2(0);
    uint next_start = simd_shuffle_down(run.x, 1);
    if (index >= count) {
        return;
    }
    if (index + 1u >= count) {
        device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
        next_start = feedback.visible_alpha_count;
    } else if (lane == 31u) {
        next_start = runs[index + 1u].x;
    }
    uint kind = run.y & 15u;
    render_pipeline_state pipeline = kind == PRIM_AnalyticShadow ? args.shadow :
                                     kind == PRIM_GlyphPrim ? args.glyph :
                                     kind == PRIM_AnalyticCurve ? args.curve :
                                     kind == PRIM_BackdropEffect ? args.backdrop :
                                     kind == PRIM_NativeCutout ? args.ordered_cutout :
                                     kind == PRIM_CustomMaterialOrMesh ? args.materials[(run.y >> 5u) & 63u] : args.quad;
    uint vertices = (run.y & rounded_key) || kind == PRIM_NativeCutout ? 54u : 6u;
    record_draw(args, index + ranges[1].x, pipeline, vertices, next_start - run.x, run.x);
}
