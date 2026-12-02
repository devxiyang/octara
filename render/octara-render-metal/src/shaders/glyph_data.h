#pragma once

#include "scene_read.h"

constant uint atlas_max_px = 48u;
constant uint embedded_color_glyph = 1u << 31u;
constant uint analytic_glyph = 1u << 30u;
constant uint atlas_side = 2048u;
constant uint atlas_cell = 64u;
constant uint atlas_axis = atlas_side / atlas_cell;
constant uint atlas_slices = 4u;
constant uint atlas_slots_per_slice = atlas_axis * atlas_axis;
constant uint atlas_capacity = atlas_slots_per_slice * atlas_slices;

struct OutlineTable {
    ulong outlines;
    ulong curves;
};

struct GlyphAtlasEntry {
    uint slot;
    uint generation;
    atomic_uint request_epoch;
    atomic_uint requested_dimension;
};

struct GlyphAtlasSlot {
    uint owner;
    atomic_uint last_used_frame;
};

struct GlyphAtlasState {
    uint epoch;
    uint generation;
    uint used;
    uint _pad;
};

static device const OutlineTable &glyph_outlines(device const SceneRoot &root)
{
    return *reinterpret_cast<device const OutlineTable *>(root.glyph_table_ptr);
}

static GlyphOutline glyph_outline(device const OutlineTable &table, uint id)
{
    return reinterpret_cast<device const GlyphOutline *>(table.outlines)[id];
}

static float glyph_em_size(device const SceneRoot &root, Primitive prim)
{
    GlyphOutline outline = glyph_outline(glyph_outlines(root), prim.payload.words[5]);
    float4 em = float4(outline.bounds);
    float4 rect = rect_for(prim);
    return (rect.w - rect.y) / max(em.w - em.y, 1e-5f);
}

static bool uses_glyph_atlas(device const SceneRoot &root, Primitive prim)
{
    uint id = prim.payload.words[5];
    if (atlas_max_px == 0u || id == NO_TEXTURE || root.glyph_table_ptr == 0ul ||
        (prim.header.kind_and_flags & embedded_color_glyph) != 0u) {
        return false;
    }
    float2 scale = float2(spatial(root, prim).world_scale);
    if (any(abs(scale - 1.0f) > 1e-5f)) {
        return false;
    }
    return glyph_em_size(root, prim) * root.scale_factor <= float(atlas_max_px);
}

static inline uint2 glyph_cell(uint slot)
{
    uint cell = slot % atlas_slots_per_slice;
    return uint2(cell % atlas_axis, cell / atlas_axis) * atlas_cell;
}
