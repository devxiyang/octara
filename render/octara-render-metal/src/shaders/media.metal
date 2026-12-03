#include <metal_stdlib>
using namespace metal;

kernel void octara_prepare_image(
    texture2d<half, access::read> input [[texture(0)]],
    texture2d<half, access::write> output [[texture(1)]],
    uint2 pixel [[thread_position_in_grid]])
{
    half4 rgba = input.read(pixel);
    output.write(half4(rgba.rgb * rgba.a, rgba.a), pixel);
}
