#pragma once

#include <metal_stdlib>
using namespace metal;
#include "gpu_scene_abi.metal.h"

constant uint primitives_per_page = 64u;
constant uint opaque_core_flag = 1u << 31;
constant uint premultiplied = 1u << 30;
constant uint embedded_color_glyph = 1u << 31u;

struct MediaSampling {
    uint chroma;
    uint flags;
};

struct TextureTable {
    array<texture2d<half>, 16384> textures;
    array<MediaSampling, 16384> media;
};
static_assert(__builtin_offsetof(TextureTable, media) == 16384 * 8, "bindless metadata offset");

struct Primitive {
    PrimHeader header;
    PrimPayload payload;
    uint order;
};

struct alignas(16) PrimitiveTables {
    ulong textures;
    ulong glyphs;
    ulong dynamic_pages;
    ulong dynamic;
    uint page_count;
    uint texture_count;
    uint pad[6];
};
static_assert(sizeof(PrimitiveTables) == 64, "primitive table stride");

struct GlyphBinding {
    uint outline_id;
    uint texture_id;
};

struct OutlineTable {
    ulong outlines;
    ulong curves;
};

constant uint dynamic_rect = 1u;
constant uint dynamic_color = 2u;
constant uint dynamic_flags = 4u;
constant uint dynamic_quad = 8u;

struct DynamicPrimitive {
    packed_float4 rect;
    uint overrides;
    uint kind_and_flags;
    uint spatial_id;
    uint color;
};
static_assert(sizeof(DynamicPrimitive) == 32, "dynamic primitive stride");

static device const SceneRoot &scene(constant SceneRootPush &push)
{
    return *reinterpret_cast<device const SceneRoot *>(push.scene_root_ptr);
}

static device const OutlineTable &glyph_outlines(device const SceneRoot &root)
{
    return *reinterpret_cast<device const OutlineTable *>(root.glyph_table_ptr);
}

static GlyphOutline glyph_outline(device const OutlineTable &table, uint id)
{
    return reinterpret_cast<device const GlyphOutline *>(table.outlines)[id];
}

static float4 unpack_visual_half4(uint2 values)
{
    return float4(float2(as_type<half2>(values.x)), float2(as_type<half2>(values.y)));
}

static device DynamicPrimitive *dynamic_primitive(device const SceneRoot &root, uint reference)
{
    device const PrimitiveTables &tables = *reinterpret_cast<device const PrimitiveTables *>(root.primitive_tables_ptr);
    uint page = reference / primitives_per_page;
    if (!tables.dynamic_pages || page >= tables.page_count) {
        return nullptr;
    }
    uint offset = reinterpret_cast<device const uint *>(tables.dynamic_pages)[page];
    if (offset == 0xffffffffu) {
        return nullptr;
    }
    return reinterpret_cast<device DynamicPrimitive *>(tables.dynamic) + offset + (reference % primitives_per_page);
}

static void set_primitive_rect(thread PrimPayload &payload, float4 rect)
{
    uint4 geometry = as_type<uint4>(rect);
    for (uint index = 0; index < 4u; ++index) {
        payload.words[index] = geometry[index];
    }
}

static Primitive authored_primitive(device const SceneRoot &root, uint reference)
{
    reference &= ~opaque_core_flag;
    device const PrimPageDesc *pages = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr);
    device const SegmentTable &table = *reinterpret_cast<device const SegmentTable *>(root.segment_table_ptr);
    device const PrimPageDesc &page = pages[reference / primitives_per_page];
    uint slot = reference % primitives_per_page;
    uint segment = (page.segment_and_count >> 8) & 255;
    device const PrimHeader *headers = reinterpret_cast<device const PrimHeader *>(table.header_segments[segment]);
    device const PrimPayload *payloads = reinterpret_cast<device const PrimPayload *>(table.payload_segments[segment]);
    PrimHeader header = headers[page.page_in_segment * primitives_per_page + slot];
    return { header, payloads[page.payload_page_slot * primitives_per_page + header.payload_slot], page.z_base + slot };
}

static Primitive bind_primitive(device const SceneRoot &root, uint reference)
{
    reference &= ~opaque_core_flag;
    Primitive prim = authored_primitive(root, reference);
    device const PrimitiveTables &tables = *reinterpret_cast<device const PrimitiveTables *>(root.primitive_tables_ptr);
    uint kind = prim.header.kind_and_flags & 15u;
    if (kind == PRIM_GlyphPrim) {
        GlyphBinding binding = {NO_TEXTURE, NO_TEXTURE};
        if (tables.glyphs && reference / primitives_per_page < tables.page_count) {
            binding = reinterpret_cast<device const GlyphBinding *>(tables.glyphs)[reference];
        }
        if (binding.outline_id == NO_TEXTURE) {
            prim.payload.words[5] = NO_TEXTURE;
        } else {
            float2 origin = as_type<float2>(uint2(prim.payload.words[0], prim.payload.words[1]));
            float size = as_type<float>(prim.payload.words[7]);
            float4 ink = float4(glyph_outline(glyph_outlines(root), binding.outline_id).bounds) * size;
            set_primitive_rect(prim.payload, origin.xyxy + ink);
            prim.payload.words[5] = binding.texture_id == NO_TEXTURE ? binding.outline_id : binding.texture_id;
            if (binding.texture_id != NO_TEXTURE) {
                prim.header.kind_and_flags |= embedded_color_glyph;
            }
        }
    } else if ((kind == PRIM_SolidOpaque || kind == PRIM_RoundedQuad) && !(prim.header.kind_and_flags & PRIM_LINEAR_GRADIENT)) {
        uint logical = prim.payload.words[5];
        if (logical != NO_TEXTURE) {
            prim.payload.words[5] = logical < tables.texture_count
                ? reinterpret_cast<device const uint *>(tables.textures)[logical]
                : NO_TEXTURE;
        }
    }
    return prim;
}

static Primitive get_primitive(device const SceneRoot &root, uint reference)
{
    reference &= ~opaque_core_flag;
    Primitive prim = bind_primitive(root, reference);
    device const DynamicPrimitive *output = dynamic_primitive(root, reference);
    if (output != nullptr) {
        uint overrides = output->overrides;
        if (overrides & dynamic_rect) {
            set_primitive_rect(prim.payload, float4(output->rect));
        }
        if (overrides & dynamic_color) {
            prim.payload.words[4] = output->color;
        }
        if (overrides & dynamic_flags) {
            prim.header.kind_and_flags = output->kind_and_flags;
        }
        if (overrides & dynamic_quad) {
            prim.header.spatial_id = output->spatial_id;
            prim.payload.words[5] = NO_TEXTURE;
            prim.payload.words[6] = overrides >> 16u;
            prim.payload.words[7] = 0u;
        }
    }
    return prim;
}

static device const WorldSpatial &spatial(device const SceneRoot &root, Primitive prim)
{
    return reinterpret_cast<device const WorldSpatial *>(root.world_spatial_ptr)[prim.header.spatial_id];
}

static float4 rect_for(Primitive prim)
{
    return as_type<float4>(uint4(prim.payload.words[0], prim.payload.words[1], prim.payload.words[2], prim.payload.words[3]));
}

static float4 world_rect(device const WorldSpatial &world, float4 local)
{
    return local * float2(world.world_scale).xyxy + float2(world.world_origin).xyxy;
}

static float shadow_outset(Primitive primitive)
{
    return max(float(as_type<half2>(primitive.payload.words[5]).y), 0.0f) * 3.0f + abs(float(as_type<half2>(primitive.payload.words[6]).x));
}

static float4 opaque_core(device const SceneRoot &root, Primitive prim, float4 bounds)
{
    float radius = clamp(float(as_type<half2>(prim.payload.words[6]).x), 0.0f, 0.5f * min(bounds.z - bounds.x, bounds.w - bounds.y));
    float inset = radius * (1.0f - M_SQRT1_2_F) + 0.5f / root.scale_factor;
    return bounds + float4(inset, inset, -inset, -inset);
}
