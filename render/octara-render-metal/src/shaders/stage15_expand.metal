#include "scene_compute.h"

constant uint missing_primitive = 0xffffffffu;

static uint output_primitive(device const SceneRoot &root, uint page_order_start, uint lane)
{
    uint order = page_order_start + lane / scene_lanes;
    if (order >= root.page_order_count) {
        return missing_primitive;
    }
    uint page = reinterpret_cast<device const uint *>(root.page_order_ptr)[order];
    uint count = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr)[page].segment_and_count & 255u;
    uint slot = lane % scene_lanes;
    return slot < count ? page * scene_lanes + slot : missing_primitive;
}

static float2 cached_glyph_origin(device const PrimHeader &header, device const PrimPayload &payload, float2 shaped)
{
    return (header.kind_and_flags & PRIM_GLYPH_ORIGIN_CACHED)
        ? as_type<float2>(uint2(payload.words[6], payload.words[7]))
        : primitive_rect(payload).xy - shaped;
}

static void move_glyph(device const SceneRoot &root, uint reference, float2 shaped, float2 position)
{
    device PrimHeader &header = primitive_header(root, reference);
    device PrimPayload &payload = primitive_payload(root, reference);
    float4 rect = primitive_rect(payload);
    float2 offset = cached_glyph_origin(header, payload, shaped);
    uint2 bits = as_type<uint2>(offset);
    payload.words[6] = bits.x;
    payload.words[7] = bits.y;
    header.kind_and_flags |= PRIM_GLYPH_ORIGIN_CACHED;
    float2 start = position + offset;
    set_primitive_rect(payload, float4(start, start + rect.zw - rect.xy));
}

struct Line {
    uint end;
    uint groups;
    float width;
    bool mandatory;
};

static Line measure_line(device const WordSpan *words, uint first, uint count, float available)
{
    uint end = first;
    uint groups = 0u;
    float advance = 0.0f;
    float width = 0.0f;
    bool mandatory = false;
    while (end < count) {
        uint next = end;
        float candidate = advance;
        do {
            candidate += words[next].advance_px + words[next].trailing_ws_px;
            ++next;
        } while (next < count && (words[next].flags & WORD_CONTINUATION));
        float trimmed = candidate - words[next - 1u].trailing_ws_px;
        if (end > first && trimmed > available) {
            break;
        }
        advance = candidate;
        width = trimmed;
        end = next;
        ++groups;
        if (words[end - 1u].flags & WORD_MANDATORY_BREAK) {
            mandatory = true;
            break;
        }
    }
    return {end, groups, width, mandatory};
}

kernel void octara_wrap_paragraphs(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index >= root.dirty_paragraph_count) {
        return;
    }
    device ParagraphDesc &paragraph = reinterpret_cast<device ParagraphDesc *>(root.paragraphs_ptr)[index];
    if (!(paragraph.flags & PARAGRAPH_REFLOW)) {
        return;
    }
    device const WordSpan *words = reinterpret_cast<device const WordSpan *>(root.word_spans_ptr) + paragraph.word_offset;
    uint count = paragraph.word_count;
    float2 origin = float2(paragraph.origin);
    float remaining = max(root.viewport_px.x / max(root.scale_factor, 1.0e-6f) - origin.x, 0.0f);
    float width = paragraph.max_width_px > 0.0f ? min(paragraph.max_width_px, remaining) : remaining;
    uint start = 0u;
    uint line_index = 0u;
    while (start < count) {
        Line line = measure_line(words, start, count, width);
        float remaining = max(width - line.width, 0.0f);
        float x = origin.x;
        float justify = 0.0f;
        if (paragraph.alignment == PARAGRAPH_CENTER) {
            x += remaining * 0.5f;
        } else if (paragraph.alignment == PARAGRAPH_END) {
            x += remaining;
        } else if (paragraph.alignment == PARAGRAPH_JUSTIFY && line.end < count && line.groups > 1u && !line.mandatory) {
            justify = remaining / float(line.groups - 1u);
        }
        float y = origin.y + float(line_index) * paragraph.line_height_px;
        for (uint word = start; word < line.end; ++word) {
            device const WordSpan &span = words[word];
            if (span.glyph_count != 0u) {
                mark_dynamic_page(root, span.glyph_start);
            }
            for (uint glyph = 0; glyph < span.glyph_count; ++glyph) {
                move_glyph(root, span.glyph_start + glyph, float2(span.origin), float2(x, y));
            }
            x += span.advance_px + span.trailing_ws_px;
            if (word + 1u < line.end && !(words[word + 1u].flags & WORD_CONTINUATION)) {
                x += justify;
            }
        }
        start = line.end;
        ++line_index;
    }
    paragraph.out_height_px = float(line_index) * paragraph.line_height_px;
}

static float reveal_alpha(float4 state, bool fade, uint source_end)
{
    float endpoint = float(source_end);
    if (endpoint > state.y) {
        return 0.0f;
    }
    if (endpoint <= state.z) {
        return 1.0f;
    }
    if (fade) {
        return saturate(state.x);
    }
    return state.w > 0.0f ? saturate((state.x - endpoint) / state.w) : float(endpoint <= state.x);
}

kernel void octara_reveal_paragraphs(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    device const ParagraphDesc &paragraph = reinterpret_cast<device const ParagraphDesc *>(root.paragraphs_ptr)[index];
    uint track = paragraph.reveal_track_id;
    if (track >= root.active_track_count) {
        return;
    }
    device const MotionTrack &motion = reinterpret_cast<device const MotionTrack *>(root.tracks_ptr)[track];
    if (motion.kind != MOTION_TEXT_REVEAL) {
        return;
    }
    float4 state = reinterpret_cast<device const float4 *>(root.track_values_ptr)[track];
    device const WordSpan *words = reinterpret_cast<device const WordSpan *>(root.word_spans_ptr) + paragraph.word_offset;
    for (uint word_index = 0; word_index < paragraph.word_count; ++word_index) {
        device const WordSpan &word = words[word_index];
        uint opacity = uint(255.0f * reveal_alpha(state, motion.flags & MOTION_REVEAL_FADE, word.source_end) + 0.5f);
        for (uint lane = 0; lane < word.glyph_count; ++lane) {
            device PrimHeader &header = primitive_header(root, word.glyph_start + lane);
            header.kind_and_flags = (header.kind_and_flags & ~(255u << PRIM_TEXT_REVEAL_SHIFT))
                | PRIM_TEXT_REVEAL | (opacity << PRIM_TEXT_REVEAL_SHIFT);
        }
    }
}

static uint rgba8(float4 rgba)
{
    uint4 components = uint4(saturate(rgba) * 255.0f + 0.5f);
    return components.x | components.y << 8u | components.z << 16u | components.w << 24u;
}

static void paint_quad(
    device const SceneRoot &root, uint reference, uint spatial_id, float4 rect, uint color, float radius, uint flags)
{
    device PrimHeader &header = primitive_header(root, reference);
    device PrimPayload &payload = primitive_payload(root, reference);
    header.kind_and_flags = PRIM_RoundedQuad | flags;
    header.spatial_id = spatial_id;
    set_primitive_rect(payload, rect);
    payload.words[4] = color;
    payload.words[5] = NO_TEXTURE;
    payload.words[6] = as_type<uint>(radius);
    payload.words[7] = 0u;
    mark_dynamic_page(root, reference);
}

kernel void octara_expand_code_grids(constant SceneRootPush &push [[buffer(0)]], uint2 index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index.y >= root.code_grid_count) {
        return;
    }
    device const CodeGridDesc &grid = reinterpret_cast<device const CodeGridDesc *>(root.code_grids_ptr)[index.y];
    uint cell = index.x;
    if (cell >= grid.rows * grid.cols || !grid.cells_ptr || !grid.palette_ptr || !grid.cols) {
        return;
    }
    uint lane = grid.output_lane + cell * 2u;
    uint background = output_primitive(root, grid.output_page_order, lane);
    uint glyph = output_primitive(root, grid.output_page_order, lane + 1u);
    if (background == missing_primitive || glyph == missing_primitive) {
        return;
    }
    uint entry = reinterpret_cast<device const uint *>(grid.cells_ptr)[cell];
    device const float4 *palette = reinterpret_cast<device const float4 *>(grid.palette_ptr);
    float2 size = float2(grid.cell_size_px);
    float2 origin = float2(grid.origin_px) + float2(cell % grid.cols, cell / grid.cols) * size;
    uint background_ink = rgba8(palette[entry >> 24u]);
    float4 bounds = float4(origin, origin + size);
    paint_quad(root, background, grid.spatial_id, background_ink >> 24u != 0u ? bounds : float4(0.0f), background_ink, 0.0f, 0u);

    device PrimHeader &header = primitive_header(root, glyph);
    if ((header.kind_and_flags & 15u) == PRIM_GlyphPrim) {
        move_glyph(root, glyph, float2(0.0f), origin);
        mark_dynamic_page(root, glyph);
        primitive_payload(root, glyph).words[4] = (entry & 0xffffu) == 0xffffu ? 0u : rgba8(palette[(entry >> 16u) & 255u]);
    }
}

static void paint_selection(
    device const SceneRoot &root, device const SelectionRange &selection, uint line, uint spatial_id, float4 rect)
{
    uint reference = output_primitive(root, selection.output_page_order, selection.output_lane + line);
    if (reference == missing_primitive) {
        return;
    }
    uint kind = selection.flags & 3u;
    float radius = kind == SELECTION_HIGHLIGHT || kind == SELECTION_SEARCH_HIT ? 2.0f : 0.0f;
    uint flags = 0u;
    if (kind == SELECTION_SQUIGGLE) {
        rect.y = max(rect.y, rect.w - 3.0f);
        flags |= PRIM_SQUIGGLY_UNDERLINE;
    }
    paint_quad(root, reference, spatial_id, rect, selection.color, radius, flags);
}

static uint select_grid(device const SceneRoot &root, device const SelectionRange &selection)
{
    if (selection.paragraph_or_grid_id >= root.code_grid_count || !root.code_grids_ptr) {
        return 0u;
    }
    device const CodeGridDesc &grid = reinterpret_cast<device const CodeGridDesc *>(root.code_grids_ptr)[selection.paragraph_or_grid_id];
    if (grid.cols == 0u || grid.rows == 0u) {
        return 0u;
    }
    uint count = grid.rows * grid.cols;
    uint start = min(selection.start_index, count);
    uint end = min(selection.end_index, count);
    float2 size = float2(grid.cell_size_px);
    float2 origin = float2(grid.origin_px);
    if ((selection.flags & 3u) == SELECTION_CARET && selection.output_capacity != 0u) {
        uint row = min(start / grid.cols, grid.rows - 1u);
        uint column = start - row * grid.cols;
        float2 point = origin + float2(column, row) * size;
        paint_selection(root, selection, 0u, grid.spatial_id, float4(point, point + float2(1.0f, size.y)));
        return 1u;
    }
    uint lines = 0u;
    while (start < end && lines < selection.output_capacity) {
        uint column = start % grid.cols;
        uint line_end = min(end, start + grid.cols - column);
        float2 point = origin + float2(column, start / grid.cols) * size;
        paint_selection(root, selection, lines++, grid.spatial_id, float4(point, point + float2(float(line_end - start) * size.x, size.y)));
        start = line_end;
    }
    return lines;
}

static uint paragraph_caret(
    device const SceneRoot &root, device const SelectionRange &selection, device const ParagraphDesc &paragraph,
    device const WordSpan *words)
{
    uint ordinal = 0u;
    uint reference = missing_primitive;
    float2 shaped = 0.0f;
    bool tail = true;
    for (uint i = 0u; i < paragraph.word_count; ++i) {
        device const WordSpan &word = words[i];
        if (word.glyph_count == 0u) {
            continue;
        }
        uint end = ordinal + word.glyph_count;
        tail = selection.start_index >= end;
        reference = word.glyph_start + (tail ? word.glyph_count - 1u : selection.start_index - ordinal);
        shaped = float2(word.origin);
        if (!tail) {
            break;
        }
        ordinal = end;
    }
    uint spatial_id;
    float2 point;
    if (reference == missing_primitive) {
        uint output = output_primitive(root, selection.output_page_order, selection.output_lane);
        if (output == missing_primitive) {
            return 0u;
        }
        spatial_id = primitive_header(root, output).spatial_id;
        point = float2(paragraph.origin);
    } else {
        device const PrimHeader &header = primitive_header(root, reference);
        device const PrimPayload &payload = primitive_payload(root, reference);
        float4 glyph = primitive_rect(payload);
        float2 offset = cached_glyph_origin(header, payload, shaped);
        spatial_id = header.spatial_id;
        point = float2(tail ? glyph.z : glyph.x, glyph.y - offset.y);
    }
    paint_selection(root, selection, 0u, spatial_id,
        float4(point.x, point.y - paragraph.line_height_px * 0.8f,
               point.x + 1.0f, point.y + paragraph.line_height_px * 0.2f));
    return 1u;
}

static uint select_paragraph(device const SceneRoot &root, device const SelectionRange &selection)
{
    if (!root.paragraphs_ptr || !root.word_spans_ptr || selection.output_capacity == 0u) {
        return 0u;
    }
    device const ParagraphDesc &paragraph = reinterpret_cast<device const ParagraphDesc *>(root.paragraphs_ptr)[selection.paragraph_or_grid_id];
    device const WordSpan *words = reinterpret_cast<device const WordSpan *>(root.word_spans_ptr) + paragraph.word_offset;
    if ((selection.flags & 3u) == SELECTION_CARET) {
        return paragraph_caret(root, selection, paragraph, words);
    }
    uint ordinal = 0u;
    uint lines = 0u;
    uint spatial_id = 0u;
    float baseline = 0.0f;
    float4 merged = 0.0f;
    bool has_line = false;
    uint first = selection.start_index;
    uint last = selection.end_index;
    for (uint i = 0u; i < paragraph.word_count && ordinal < last; ++i) {
        device const WordSpan &word = words[i];
        uint glyphs = word.glyph_count;
        uint end = min(ordinal + glyphs, last);
        for (uint selected = max(first, ordinal); selected < end; ++selected) {
            uint reference = word.glyph_start + selected - ordinal;
            device const PrimHeader &header = primitive_header(root, reference);
            device const PrimPayload &payload = primitive_payload(root, reference);
            float4 glyph = primitive_rect(payload);
            float next = glyph.y - cached_glyph_origin(header, payload, float2(word.origin)).y;
            float4 rect = float4(glyph.x, next - paragraph.line_height_px * 0.8f, glyph.z, next + paragraph.line_height_px * 0.2f);
            if (has_line && (abs(next - baseline) > 1.0e-3f || spatial_id != header.spatial_id)) {
                paint_selection(root, selection, lines++, spatial_id, merged);
                has_line = false;
                if (lines >= selection.output_capacity) {
                    return lines;
                }
            }
            merged = has_line ? float4(min(merged.xy, rect.xy), max(merged.zw, rect.zw)) : rect;
            spatial_id = header.spatial_id;
            baseline = next;
            has_line = true;
        }
        ordinal += glyphs;
    }
    if (has_line) {
        paint_selection(root, selection, lines++, spatial_id, merged);
    }
    return lines;
}

kernel void octara_expand_selections(constant SceneRootPush &push [[buffer(0)]], uint index [[thread_position_in_grid]])
{
    device const SceneRoot &root = compute_scene(push);
    if (index >= root.selection_count) {
        return;
    }
    device const SelectionRange &selection = reinterpret_cast<device const SelectionRange *>(root.selections_ptr)[index];
    uint count = (selection.flags & SELECTION_CODE_GRID) ? select_grid(root, selection) : select_paragraph(root, selection);
    for (uint line = count; line < selection.output_capacity; ++line) {
        uint reference = output_primitive(root, selection.output_page_order, selection.output_lane + line);
        if (reference != missing_primitive) {
            set_primitive_rect(primitive_payload(root, reference), float4(0.0f));
        }
    }
}

constant uint prefix_simd_width = 32u;
constant uint prefix_simd_count = PREFIX_SCAN_THREADS / prefix_simd_width;
constant uint prefix_rows_per_lane = PREFIX_SCAN_BLOCK_ROWS / PREFIX_SCAN_THREADS;

struct PrefixSum {
    float before;
    float total;
};

static PrefixSum scan_prefix_group(float value, uint subgroup, uint lane, threadgroup float *sums)
{
    float within = simd_prefix_exclusive_sum(value);
    float subtotal = simd_sum(value);
    if (lane == 0u) {
        sums[subgroup] = subtotal;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (subgroup == 0u) {
        float input = lane < prefix_simd_count ? sums[lane] : 0.0f;
        float prefix = simd_prefix_exclusive_sum(input);
        float total = simd_sum(input);
        if (lane < prefix_simd_count) {
            sums[lane] = prefix;
        }
        if (lane == 0u) {
            sums[prefix_simd_count] = total;
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    return {within + sums[subgroup], sums[prefix_simd_count]};
}

static device const PrefixListDesc &prefix_list(device const SceneRoot &root, uint index)
{
    return reinterpret_cast<device const PrefixListDesc *>(root.prefix_lists_ptr)[index];
}

kernel void octara_prefix_list_blocks(
    constant SceneRootPush &push [[buffer(0)]], uint2 group [[threadgroup_position_in_grid]],
    uint index [[thread_index_in_threadgroup]], uint simd [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    device const SceneRoot &root = compute_scene(push);
    if (group.y >= root.prefix_list_count) {
        return;
    }
    device const PrefixListDesc &list = prefix_list(root, group.y);
    if (group.x >= list.block_count) {
        return;
    }
    device const float *extents = reinterpret_cast<device const float *>(list.extents_ptr);
    device float *offsets = reinterpret_cast<device float *>(list.offsets_ptr);
    uint start = group.x * PREFIX_SCAN_BLOCK_ROWS + index * prefix_rows_per_lane;
    float row_extents[prefix_rows_per_lane];
    float subtotal = 0.0f;
    for (uint row = 0u; row < prefix_rows_per_lane; ++row) {
        row_extents[row] = start + row < list.row_count ? extents[start + row] : 0.0f;
        subtotal += row_extents[row];
    }
    threadgroup float sums[prefix_simd_count + 1u];
    PrefixSum sum = scan_prefix_group(subtotal, simd, lane, sums);
    float before = sum.before;
    for (uint row = 0u; row < prefix_rows_per_lane && start + row < list.row_count; ++row) {
        offsets[start + row] = before;
        before += row_extents[row];
    }
    if (index == 0u) {
        reinterpret_cast<device float *>(list.block_totals_ptr)[group.x] = sum.total;
    }
}

kernel void octara_prefix_list_totals(
    constant SceneRootPush &push [[buffer(0)]], uint list_index [[threadgroup_position_in_grid]],
    uint index [[thread_index_in_threadgroup]], uint simd [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    device const SceneRoot &root = compute_scene(push);
    if (list_index >= root.prefix_list_count) {
        return;
    }
    device const PrefixListDesc &list = prefix_list(root, list_index);
    uint count = list.block_count;
    device float *offsets = reinterpret_cast<device float *>(list.offsets_ptr);
    if (count == 0u) {
        if (index == 0u) {
            offsets[0] = list.origin;
        }
        return;
    }
    device float *blocks = reinterpret_cast<device float *>(list.block_totals_ptr);
    uint lane_count = (count + PREFIX_SCAN_THREADS - 1u) / PREFIX_SCAN_THREADS;
    uint start = index * lane_count;
    uint end = min(start + lane_count, count);
    float subtotal = 0.0f;
    for (uint block = start; block < end; ++block) {
        subtotal += blocks[block];
    }
    threadgroup float sums[prefix_simd_count + 1u];
    PrefixSum sum = scan_prefix_group(subtotal, simd, lane, sums);
    float before = sum.before;
    for (uint block = start; block < end; ++block) {
        float extent = blocks[block];
        blocks[block] = before;
        before += extent;
    }
    if (index == 0u) {
        offsets[list.row_count] = list.origin + sum.total;
    }
}

kernel void octara_prefix_list_offsets(
    constant SceneRootPush &push [[buffer(0)]], uint2 group [[threadgroup_position_in_grid]], uint index [[thread_index_in_threadgroup]])
{
    device const SceneRoot &root = compute_scene(push);
    if (group.y >= root.prefix_list_count) {
        return;
    }
    device const PrefixListDesc &list = prefix_list(root, group.y);
    if (group.x >= list.block_count) {
        return;
    }
    float before = list.origin + reinterpret_cast<device const float *>(list.block_totals_ptr)[group.x];
    device float *offsets = reinterpret_cast<device float *>(list.offsets_ptr);
    uint start = group.x * PREFIX_SCAN_BLOCK_ROWS + index * prefix_rows_per_lane;
    for (uint row = 0u; row < prefix_rows_per_lane && start + row < list.row_count; ++row) {
        offsets[start + row] += before;
    }
}
