#ifndef OCTARA_METAL_SCENE_COMPUTE
#define OCTARA_METAL_SCENE_COMPUTE
#include "scene_read.h"

constant uint scene_lanes = primitives_per_page;

static device SceneRoot &compute_scene(constant SceneRootPush &push)
{
    return *reinterpret_cast<device SceneRoot *>(push.scene_root_ptr);
}

static void write_rect(device const SceneRoot &root, uint reference, float4 rect)
{
    device DynamicPrimitive *output = dynamic_primitive(root, reference);
    if (output != nullptr) {
        output->rect = packed_float4(rect);
        output->overrides |= dynamic_rect;
    }
}

static void write_color(device const SceneRoot &root, uint reference, uint color)
{
    device DynamicPrimitive *output = dynamic_primitive(root, reference);
    if (output != nullptr) {
        output->color = color;
        output->overrides |= dynamic_color;
    }
}

#endif
