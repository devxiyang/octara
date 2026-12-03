#include <metal_stdlib>
using namespace metal;
#include "gpu_scene_abi.metal.h"
#include "extension_material.metal.h"

kernel void check_pre_cull(constant SceneRootPush &push [[buffer(0)]], device uint *output [[buffer(1)]])
{
    device const SceneRoot &root = *reinterpret_cast<device const SceneRoot *>(push.scene_root_ptr);
    device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
    output[0] = feedback.visible_alpha_count;
}

kernel void check_pre_render(constant SceneRootPush &push [[buffer(0)]], device uint *output [[buffer(1)]])
{
    device const SceneRoot &root = *reinterpret_cast<device const SceneRoot *>(push.scene_root_ptr);
    device const GpuFrameFeedback &feedback = *reinterpret_cast<device const GpuFrameFeedback *>(root.frame_feedback_ptr);
    output[1] = feedback.visible_alpha_count;
}

fragment half4 material_color(OctaraMaterialInput input [[stage_in]], half4 background [[color(0)]])
{
    return mix(background, half4(input.parameters), input.opacity * octara_material_coverage(input));
}

struct Point { float4 position [[position]]; };
using ExtensionMesh = mesh<Point, void, 3, 1, topology::triangle>;

[[mesh]]
void native_triangle(ExtensionMesh geometry)
{
    geometry.set_vertex(0, {float4(0.2f, -0.7f, 0.1f, 1.0f)});
    geometry.set_vertex(1, {float4(0.95f, -0.7f, 0.1f, 1.0f)});
    geometry.set_vertex(2, {float4(0.575f, 0.7f, 0.1f, 1.0f)});
    geometry.set_index(0, 0);
    geometry.set_index(1, 1);
    geometry.set_index(2, 2);
    geometry.set_primitive_count(1);
}

fragment half4 mesh_color()
{
    return half4(0, 0, 1, 1);
}

struct TilePixel { half4 rgba [[color(0)]]; };

kernel void material_tile(imageblock<TilePixel, imageblock_layout_implicit> image,
                          ushort2 cell [[thread_position_in_threadgroup]])
{
    if (all(cell < 4u)) {
        image.write(TilePixel{half4(0, 1, 0, 1)}, cell);
    }
}
