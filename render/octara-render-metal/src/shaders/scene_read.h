#pragma once

#include <metal_stdlib>
using namespace metal;
#include "gpu_scene_abi.metal.h"

constant uint primitives_per_page = 64u;
constant uint opaque_core_flag = 1u << 31;
constant uint premultiplied = 1u << 30;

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

static device const SceneRoot &scene(constant SceneRootPush &push)
{
    return *reinterpret_cast<device const SceneRoot *>(push.scene_root_ptr);
}

static Primitive get_primitive(device const SceneRoot &root, uint reference)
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
    return max(as_type<float>(primitive.payload.words[6]), 0.0f) * 3.0f + abs(as_type<float>(primitive.payload.words[7]));
}

static float4 opaque_core(device const SceneRoot &root, Primitive prim, float4 bounds)
{
    float radius = clamp(as_type<float>(prim.payload.words[6]), 0.0f, 0.5f * min(bounds.z - bounds.x, bounds.w - bounds.y));
    float inset = radius * (1.0f - M_SQRT1_2_F) + 0.5f / root.scale_factor;
    return bounds + float4(inset, inset, -inset, -inset);
}
