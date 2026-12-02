#ifndef OCTARA_METAL_SCENE_COMPUTE
#define OCTARA_METAL_SCENE_COMPUTE
#include <metal_stdlib>
using namespace metal;
#include "gpu_scene_abi.metal.h"

constant uint scene_lanes = 64u;

static device SceneRoot &compute_scene(constant SceneRootPush &push)
{
    return *reinterpret_cast<device SceneRoot *>(push.scene_root_ptr);
}

static device PrimHeader &primitive_header(device const SceneRoot &root, uint reference)
{
    device const SegmentTable &table = *reinterpret_cast<device const SegmentTable *>(root.segment_table_ptr);
    device const PrimPageDesc &page = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr)[reference / scene_lanes];
    uint segment = (page.segment_and_count >> 8u) & 255u;
    device PrimHeader *headers = reinterpret_cast<device PrimHeader *>(table.header_segments[segment]);
    return headers[page.page_in_segment * scene_lanes + reference % scene_lanes];
}

static device PrimPayload &primitive_payload(device const SceneRoot &root, uint reference)
{
    device const SegmentTable &table = *reinterpret_cast<device const SegmentTable *>(root.segment_table_ptr);
    device const PrimPageDesc &page = reinterpret_cast<device const PrimPageDesc *>(root.page_descs_ptr)[reference / scene_lanes];
    uint segment = (page.segment_and_count >> 8u) & 255u;
    device PrimPayload *payloads = reinterpret_cast<device PrimPayload *>(table.payload_segments[segment]);
    return payloads[page.payload_page_slot * scene_lanes + primitive_header(root, reference).payload_slot];
}

static float4 primitive_rect(device const PrimPayload &payload)
{
    return as_type<float4>(uint4(payload.words[0], payload.words[1], payload.words[2], payload.words[3]));
}

static void set_primitive_rect(device PrimPayload &payload, float4 rect)
{
    uint4 geometry = as_type<uint4>(rect);
    for (uint index = 0; index < 4u; ++index) {
        payload.words[index] = geometry[index];
    }
}

static void mark_dynamic_page(device const SceneRoot &root, uint reference)
{
    device PrimPageDesc &page = reinterpret_cast<device PrimPageDesc *>(root.page_descs_ptr)[reference / scene_lanes];
    atomic_fetch_or_explicit(reinterpret_cast<device atomic_uint *>(&page.flags), PAGE_DYNAMIC_GEOMETRY, memory_order_relaxed);
}
#endif
