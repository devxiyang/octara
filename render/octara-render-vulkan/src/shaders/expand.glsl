vec2 glyph_offset(PrimHeader header, PrimPayload payload, vec2 shaped) {
    if ((header.kind_and_flags & PRIM_GLYPH_ORIGIN_CACHED) != 0u) {
        return uintBitsToFloat(uvec2(payload.words[6], payload.words[7]));
    }
    return primitive_rect(payload).xy - shaped;
}

void move_glyph(SceneRoot root, uint reference, vec2 shaped, vec2 position) {
    Page page = primitive_page(root, reference);
    PrimHeader header = header_at(page, reference);
    PrimPayload payload = payload_at(page, header);
    vec4 bounds = primitive_rect(payload);
    vec2 offset = glyph_offset(header, payload, shaped);
    uvec2 bits = floatBitsToUint(offset);
    uint slot = payload_index(page, header);
    page.payloads.item[slot].words[6] = bits.x;
    page.payloads.item[slot].words[7] = bits.y;
    page.headers.item[header_index(page,reference)].kind_and_flags |= PRIM_GLYPH_ORIGIN_CACHED;
    vec2 start = position + offset;
    set_rect(page, header, vec4(start,start + bounds.zw - bounds.xy));
}

struct Line { uint end; uint groups; float width; bool mandatory; };
Line measure_line(Spans words, uint start, uint end, float available) {
    Line line = Line(start, 0u, 0.0, false);
    float advance = 0.0;
    while (line.end < end) {
        uint next = line.end;
        float candidate = advance;
        do {
            candidate += words.item[next].advance_px + words.item[next].trailing_ws_px;
            ++next;
        } while (next < end && (words.item[next].flags & WORD_CONTINUATION) != 0u);
        float trimmed = candidate - words.item[next - 1u].trailing_ws_px;
        if (line.end > start && trimmed > available) { break; }
        advance = candidate;
        line.width = trimmed;
        line.end = next;
        ++line.groups;
        if ((words.item[next - 1u].flags & WORD_MANDATORY_BREAK) != 0u) {
            line.mandatory = true;
            break;
        }
    }
    return line;
}

void wrap(SceneRoot root, uint index) {
    if (index >= root.dirty_paragraph_count) { return; }
    Paragraphs paragraphs = Paragraphs(root.paragraphs_ptr);
    ParagraphDesc paragraph = paragraphs.item[index];
    if ((paragraph.flags & PARAGRAPH_REFLOW) == 0u) { return; }
    Spans words = Spans(root.word_spans_ptr);
    uint start = paragraph.word_offset;
    uint count = start + paragraph.word_count;
    vec2 origin = v2(paragraph.origin);
    float remaining = max(root.viewport_px[0] / root.scale_factor - origin.x, 0.0);
    float width = paragraph.max_width_px > 0.0 ? min(paragraph.max_width_px, remaining) : remaining;
    uint row = 0u;
    while (start < count) {
        Line line = measure_line(words, start, count, width);
        float extra = max(width - line.width, 0.0);
        float x = origin.x, justify = 0.0;
        if (paragraph.alignment == PARAGRAPH_CENTER) { x += extra * 0.5; }
        else if (paragraph.alignment == PARAGRAPH_END) { x += extra; }
        else if (paragraph.alignment == PARAGRAPH_JUSTIFY && line.end < count && line.groups > 1u && !line.mandatory) {
            justify = extra / float(line.groups - 1u);
        }
        float y = origin.y + float(row) * paragraph.line_height_px;
        for (uint i = start; i < line.end; ++i) {
            WordSpan word = words.item[i];
            if (word.glyph_count != 0u) { mark_dynamic(root, word.glyph_start); }
            for (uint g = 0u; g < word.glyph_count; ++g) {
                move_glyph(root, word.glyph_start + g, v2(word.origin), vec2(x,y));
            }
            x += word.advance_px + word.trailing_ws_px;
            if (i + 1u < line.end && (words.item[i + 1u].flags & WORD_CONTINUATION) == 0u) { x += justify; }
        }
        start = line.end;
        ++row;
    }
    paragraphs.item[index].out_height_px = float(row) * paragraph.line_height_px;
}


float reveal_alpha(vec4 state, bool fade, uint source_end) {
    float endpoint = float(source_end);
    if (endpoint > state.y) { return 0.0; }
    if (endpoint <= state.z) { return 1.0; }
    if (fade) { return saturate(state.x); }
    return state.w > 0.0 ? saturate((state.x - endpoint) / state.w) : float(endpoint <= state.x);
}

void reveal_paragraph(SceneRoot root, uint index) {
    if (index >= root.dirty_paragraph_count) { return; }
    ParagraphDesc paragraph = Paragraphs(root.paragraphs_ptr).item[index];
    uint track = paragraph.reveal_track_id;
    if (track >= root.active_track_count) { return; }
    GpuMotionTrack motion = Tracks(root.tracks_ptr).item[track];
    if (motion.kind != MOTION_TEXT_REVEAL) { return; }
    vec4 state = Quads(root.track_values_ptr).item[track];
    bool fade = (motion.flags & MOTION_REVEAL_FADE) != 0u;
    Spans words = Spans(root.word_spans_ptr);
    for (uint index = 0u; index < paragraph.word_count; ++index) {
        WordSpan word = words.item[paragraph.word_offset + index];
        uint opacity = uint(255.0 * reveal_alpha(state,fade,word.source_end) + 0.5);
        for (uint lane = 0u; lane < word.glyph_count; ++lane) {
            uint reference = word.glyph_start + lane;
            Page page = primitive_page(root,reference);
            uint slot = header_index(page,reference);
            uint flags = page.headers.item[slot].kind_and_flags;
            page.headers.item[slot].kind_and_flags = (flags & ~(255u << PRIM_TEXT_REVEAL_SHIFT))
                | PRIM_TEXT_REVEAL | (opacity << PRIM_TEXT_REVEAL_SHIFT);
        }
    }
}

void paint_quad(SceneRoot root, uint reference, uint spatial, vec4 bounds, uint rgba, float radius, uint flags) {
    Page page = primitive_page(root, reference);
    uint index = header_index(page, reference);
    PrimHeader header = page.headers.item[index];
    header.kind_and_flags = PRIM_RoundedQuad | flags;
    header.spatial_id = spatial;
    page.headers.item[index] = header;
    uint slot = payload_index(page, header);
    set_rect(page, header, bounds);
    page.payloads.item[slot].words[4] = rgba;
    page.payloads.item[slot].words[5] = NO_TEXTURE;
    page.payloads.item[slot].words[6] = packHalf2x16(vec2(radius, 0.0));
    page.payloads.item[slot].words[7] = 0u;
    mark_dynamic(root, reference);
}

void expand_grid(SceneRoot root, uint cell, uint index) {
    if (index >= root.code_grid_count) { return; }
    CodeGridDesc grid = Grids(root.code_grids_ptr).item[index];
    if (grid.cols == 0u || cell >= grid.cols * grid.rows || all(equal(grid.cells_ptr,uvec2(0))) || all(equal(grid.palette_ptr,uvec2(0)))) { return; }
    uint lane = grid.output_lane + cell * 2u;
    uint background = output_reference(root, grid.output_page_order, lane);
    uint glyph = output_reference(root, grid.output_page_order, lane + 1u);
    if (background == 0xffffffffu || glyph == 0xffffffffu) { return; }
    uint entry = Words(grid.cells_ptr).item[cell];
    Quads palette = Quads(grid.palette_ptr);
    vec2 size = v2(grid.cell_size_px);
    vec2 origin = v2(grid.origin_px) + vec2(cell % grid.cols, cell / grid.cols) * size;
    uint ink = packUnorm4x8(palette.item[entry >> 24u]);
    paint_quad(root, background, grid.spatial_id, ink >> 24u != 0u ? vec4(origin,origin + size) : vec4(0), ink, 0.0, 0u);
    Page page = primitive_page(root, glyph);
    PrimHeader header = header_at(page, glyph);
    if ((header.kind_and_flags & 15u) == PRIM_GlyphPrim) {
        move_glyph(root, glyph, vec2(0), origin);
        mark_dynamic(root, glyph);
        page.payloads.item[payload_index(page,header)].words[4] = (entry & 0xffffu) == 0xffffu ? 0u
            : packUnorm4x8(palette.item[(entry >> 16u) & 255u]);
    }
}

void paint_selection(SceneRoot root, SelectionRange selection, uint output_line, uint spatial, vec4 bounds) {
    uint reference = output_reference(root, selection.output_page_order, selection.output_lane + output_line);
    if (reference == 0xffffffffu) { return; }
    uint kind = selection.flags & 3u;
    uint flags = 0u;
    float radius = kind == SELECTION_HIGHLIGHT || kind == SELECTION_SEARCH_HIT ? 2.0 : 0.0;
    if (kind == SELECTION_SQUIGGLE) {
        bounds.y = max(bounds.y, bounds.w - 3.0);
        flags = PRIM_SQUIGGLY_UNDERLINE;
    }
    paint_quad(root, reference, spatial, bounds, selection.color, radius, flags);
}

uint grid_selection(SceneRoot root, SelectionRange selection) {
    if (selection.paragraph_or_grid_id >= root.code_grid_count || selection.output_capacity == 0u) { return 0u; }
    CodeGridDesc grid = Grids(root.code_grids_ptr).item[selection.paragraph_or_grid_id];
    if (grid.cols == 0u || grid.rows == 0u) { return 0u; }
    uint size = grid.cols * grid.rows;
    uint start = min(selection.start_index,size), end = min(selection.end_index,size);
    vec2 width = v2(grid.cell_size_px), origin = v2(grid.origin_px);
    if ((selection.flags & 3u) == SELECTION_CARET) {
        uint row = min(start / grid.cols,grid.rows - 1u);
        vec2 point = origin + vec2(start - row * grid.cols,row) * width;
        paint_selection(root,selection,0u,grid.spatial_id,vec4(point,point + vec2(1.0,width.y)));
        return 1u;
    }
    uint lines = 0u;
    while (start < end && lines < selection.output_capacity) {
        uint column = start % grid.cols;
        uint next = min(end, start + grid.cols - column);
        vec2 point = origin + vec2(column,start / grid.cols) * width;
        paint_selection(root,selection,lines++,grid.spatial_id,vec4(point,point + vec2(float(next-start)*width.x,width.y)));
        start = next;
    }
    return lines;
}

uint paragraph_selection(SceneRoot root, SelectionRange selection) {
    if (selection.output_capacity == 0u || all(equal(root.paragraphs_ptr,uvec2(0))) || all(equal(root.word_spans_ptr,uvec2(0)))) { return 0u; }
    ParagraphDesc paragraph = Paragraphs(root.paragraphs_ptr).item[selection.paragraph_or_grid_id];
    Spans words = Spans(root.word_spans_ptr);
    bool caret = (selection.flags & 3u) == SELECTION_CARET;
    uint first = selection.start_index, last = caret ? first + 1u : selection.end_index;
    uint ordinal = 0u, lines = 0u, spatial = 0u;
    float baseline = 0.0;
    bool has_line = false;
    vec4 merged = vec4(0);
    for (uint i = 0u; i < paragraph.word_count && ordinal < last; ++i) {
        WordSpan word = words.item[paragraph.word_offset + i];
        for (uint selected = max(first,ordinal); selected < min(ordinal + word.glyph_count,last); ++selected) {
            uint reference = word.glyph_start + selected - ordinal;
            Page page = primitive_page(root,reference);
            PrimHeader header = header_at(page,reference);
            PrimPayload payload = payload_at(page,header);
            vec4 content = primitive_rect(payload);
            GlyphFrameData glyphs = glyph_frame(root);
            uint outline = glyph_id(glyphs,reference);
            float right = outline == 0u ? content.z : glyph_rect(glyphs,outline,reference,payload).z;
            float line = content.y - glyph_offset(header,payload,v2(word.origin)).y;
            vec4 bounds = vec4(content.x,line - paragraph.line_height_px * 0.8,
                caret ? content.x + 1.0 : max(content.x + 1.0,right),line + paragraph.line_height_px * 0.2);
            if (has_line && (abs(line - baseline) > 1.e-3 || spatial != header.spatial_id)) {
                paint_selection(root,selection,lines++,spatial,merged);
                has_line = false;
                if (lines >= selection.output_capacity) { return lines; }
            }
            merged = has_line ? vec4(min(merged.xy,bounds.xy),max(merged.zw,bounds.zw)) : bounds;
            spatial = header.spatial_id;
            baseline = line;
            has_line = true;
        }
        ordinal += word.glyph_count;
    }
    if (has_line) { paint_selection(root, selection, lines++, spatial, merged); }
    return lines;
}

void expand_selection(SceneRoot root, uint index) {
    if (index >= root.selection_count) { return; }
    SelectionRange selection = Selections(root.selections_ptr).item[index];
    uint written = (selection.flags & SELECTION_CODE_GRID) != 0u
        ? grid_selection(root, selection) : paragraph_selection(root, selection);
    for (uint i = written; i < selection.output_capacity; ++i) {
        uint reference = output_reference(root, selection.output_page_order, selection.output_lane + i);
        if (reference != 0xffffffffu) {
            Page page = primitive_page(root, reference);
            set_rect(page, header_at(page,reference), vec4(0));
        }
    }
}
