struct alignas(32) GlyphInst {
    float2 pos;
    uint size;
    uint atlas_origin;
    uint color_rgba8;
    uint layer_flags;
    uint byte_end;
    uint reveal_slot;
};

struct GlyphDraw {
    float depth;
    uint clip;
};

struct GlyphClip {
    float4 rect;
    uint head;
    uint flags;
    uint2 pad;
};

static_assert(sizeof(GlyphInst) == 32 && alignof(GlyphInst) == 32, "GlyphInst stride");
static_assert(sizeof(GlyphDraw) == 8, "GlyphDraw stride");
static_assert(sizeof(GlyphClip) == 32, "GlyphClip stride");

constant uint COLOR_GLYPH = 0x80000000u;
constant uint OUTLINE_GLYPH = 0x80000000u;

static uint2 unpack_pair(uint pair) {
    return uint2(pair & 0xffffu, pair >> 16u);
}

static float glyph_scale(GlyphInst glyph) {
    float scale = float(as_type<half>(ushort((glyph.layer_flags >> 16u) & 0x7fffu)));
    return scale == 0.0f ? 1.0f : scale;
}

static uint2 outline_record(texture2d_array<float> atlas, uint layer, uint2 origin, uint index) {
    uint4 bytes = uint4(atlas.read(origin + uint2(index & 31u, index >> 5u), layer) * 255.0f + 0.5f);
    return bytes.xz | (bytes.yw << 8u);
}

static uint outline_bin(float y, float height) {
    return uint(clamp(y / height * 16.0f, 0.0f, 15.0f));
}

// Integrate the portion of a unit horizontal pixel span left of a moving edge.
static float average_edge_area(float a, float b) {
    float low = min(a, b);
    float high = max(a, b);
    if (low >= 1.0f) return 1.0f;
    if (high <= 0.0f) return 0.0f;
    if (low >= 0.0f && high <= 1.0f) return (low + high) * 0.5f;
    float2 clipped = saturate(float2(low, high));
    float trapezoid = (clipped.y + clipped.x) * (clipped.y - clipped.x) * 0.5f;
    return (trapezoid + max(0.0f, high - 1.0f)) / (high - low);
}

static float outline_coverage(texture2d_array<float> atlas, uint layer, uint2 origin, float2 extent, float2 p) {
    uint first = outline_bin(p.y - 0.5f, extent.y);
    uint last = outline_bin(p.y + 0.5f, extent.y);
    float2 units = extent / 65535.0f;
    float left = p.x - 0.5f;
    float band_height = extent.y / 16.0f;
    float area = 0.0f;
    for (uint bin = first; bin <= last; ++bin) {
        float low = max(p.y - 0.5f, float(bin) * band_height);
        float high = min(p.y + 0.5f, float(bin + 1u) * band_height);
        uint2 row = outline_record(atlas, layer, origin, bin);
        for (uint edge = 0u; edge < row.y; ++edge) {
            uint index = row.x + 2u * edge;
            float2 a = float2(outline_record(atlas, layer, origin, index)) * units;
            float2 b = float2(outline_record(atlas, layer, origin, index + 1u)) * units;
            float start_y = max(low, min(a.y, b.y));
            float end_y = min(high, max(a.y, b.y));
            if (start_y >= end_y || max(a.x, b.x) <= left) continue;
            float cover = 1.0f;
            if (min(a.x, b.x) < left + 1.0f) {
                float slope = (b.x - a.x) / (b.y - a.y);
                cover = average_edge_area(a.x - left + (start_y - a.y) * slope, a.x - left + (end_y - a.y) * slope);
            }
            area += (b.y > a.y ? cover : -cover) * (end_y - start_y);
        }
    }
    return saturate(abs(area));
}

static float4 reveal_glyph(float4 color, uint byte_end, constant CompositorSlot& slot) {
    if (byte_end > slot.reveal_byte_limit) {
        return float4(0.0f);
    }
    uint opaque_through = uint(slot.clip_rect.z) | (uint(slot.clip_rect.w) << 16u);
    if (byte_end <= opaque_through) {
        return color;
    }
    float alpha = slot.clip_radius;
    if ((slot.flags & 3u) == 2u) {
        float distance = slot.clip_rect.x + float(slot.reveal_byte_limit - byte_end);
        float trail = slot.clip_rect.y;
        alpha = trail == 0.0f ? float(distance >= 0.0f) : saturate(distance / trail);
    }
    if ((slot.flags & 4u) != 0u && alpha < 1.0f) {
        color.rgb = mix(slot.reveal_tint.rgb, color.rgb, alpha);
    }
    color.a *= alpha;
    return floor(saturate(color) * 255.0f + 0.5f) / 255.0f;
}

struct GlyphVertex {
    float4 position [[position]];
    uint instance [[flat]];
    half4 color [[flat]];
};

vertex GlyphVertex glyph_vertex(
    uint vertex_id [[vertex_id]], uint id [[instance_id]], constant Globals& globals [[buffer(0)]], constant uint2& ranks [[buffer(1)]],
    device const GlyphInst* glyphs [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const GlyphDraw* draws [[buffer(6)]], device const GlyphClip* glyph_clips [[buffer(7)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]]
) {
    GlyphDraw draw = draws[id];
    GlyphInst glyph = glyphs[id];
    float4 rect = float4(glyph.pos, float2(unpack_pair(glyph.size)) * glyph_scale(glyph));
    GlyphClip clip = {float4(-1.0e6f, -1.0e6f, 2.0e6f, 2.0e6f), 0u, 0u, uint2(0u)};
    if (draw.clip != 0u) {
        clip = glyph_clips[draw.clip];
    }
    DrawInst geometry = {rect, clip.rect, float4(0.0f), draw.depth, id, clip.head, clip.flags};
    DrawVertex geometry_vertex = pull_vertex(vertex_id, id, rect, geometry, globals, clips, spatials, chunks, ranks);
    float4 color = unpack_unorm4x8_to_float(glyph.color_rgba8);
    if (glyph.reveal_slot != 0u) {
        color = reveal_glyph(color, glyph.byte_end, spatials[glyph.reveal_slot]);
    }
    return {geometry_vertex.position, geometry_vertex.instance, half4(float4(srgb_to_linear(color.rgb), color.a))};
}

fragment float4 glyph_fragment(
    GlyphVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const GlyphInst* glyphs [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const GlyphDraw* draws [[buffer(6)]], device const GlyphClip* glyph_clips [[buffer(7)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]], texture2d_array<float> bound [[texture(1)]],
    constant AtlasTable& table [[buffer(14)]], constant uint& indexed [[buffer(15)]]
) {
    GlyphInst glyph = glyphs[v.instance];
    float2 p = v.position.xy + globals.origin;
    uint clip_index = draws[v.instance].clip;
    float2 delta = float2(0.0f);
    float clip_alpha = 1.0f;
    if (clip_index != 0u) {
        GlyphClip clip = glyph_clips[clip_index];
        DrawInst geometry = {float4(0.0f), clip.rect, float4(0.0f), 0.0f, 0u, clip.head, clip.flags};
        delta = draw_offset(geometry, spatials, chunks);
        clip_alpha = clip_coverage(p, geometry, clips, spatials, chunks);
    }
    float2 local = p - delta - glyph.pos;
    uint2 origin = unpack_pair(glyph.atlas_origin & ~OUTLINE_GLYPH);
    uint layer = glyph.layer_flags & (indexed != 0u ? 1u : 0xffffu);
    auto atlas = atlas_texture(bound, table, glyph.layer_flags, indexed);
    float scale = glyph_scale(glyph);
    if ((glyph.atlas_origin & OUTLINE_GLYPH) != 0u) {
        float alpha = outline_coverage(atlas, layer, origin, float2(unpack_pair(glyph.size)) * scale, local) * float(v.color.a) * clip_alpha;
        return float4(float3(v.color.rgb) * alpha, alpha);
    }
    uint2 texel = origin + uint2(floor(local / scale));
    float4 sample = atlas.read(texel, layer);
    float alpha = sample.a * float(v.color.a) * clip_alpha;
    float3 rgb = (glyph.layer_flags & COLOR_GLYPH) != 0u ? sample.rgb : float3(v.color.rgb);
    return float4(rgb * alpha, alpha);
}
