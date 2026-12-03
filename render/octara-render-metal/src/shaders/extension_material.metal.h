#pragma once

// Shared varying layout for precompiled fragment extensions.
// Colors are linear and premultiplied. Use opacity and clip coverage in the fragment.
struct OctaraMaterialInput {
    float4 position [[position]];
    half2 coords;
    half2 rounded_clip;
    float4 parameters [[flat]];
    half opacity [[flat]];
};

static half octara_material_coverage(OctaraMaterialInput input)
{
    float distance = length(max(float2(input.rounded_clip), 0.0f)) - 1.0f;
    return half(saturate(0.5f - distance / max(fwidth(distance), 1e-4f)));
}
