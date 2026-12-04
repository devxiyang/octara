#pragma once

struct BackdropGrade {
    half4 tint;
    half4 levels;
    half2 detail;
    uint blend;
};

static half3 backdrop_blend(half3 backdrop, half3 tint, uint mode)
{
    switch (mode) {
    case 1u:
        return backdrop * tint;
    case 2u:
        return select(1.0h - 2.0h * (1.0h - backdrop) * (1.0h - tint), 2.0h * backdrop * tint, backdrop <= 0.5h);
    case 3u:
        return min(backdrop / max(1.0h - tint, 0.0005h), 1.0h);
    default:
        return tint;
    }
}

static half backdrop_noise(float2 pixel)
{
    uint2 coordinate = uint2(pixel);
    uint hash = coordinate.x * 1597334677u ^ coordinate.y * 3812015801u;
    hash = (hash ^ (hash >> 16u)) * 0x7feb352du;
    return half(float(hash & 65535u) / 65535.0f - 0.5f);
}

static half4 grade_backdrop(half4 source, BackdropGrade grade, float2 pixel, float2 uv, float distance)
{
    half3 straight = source.a > 0.0h ? source.rgb / source.a : half3(0.0h);
    half luma = dot(straight, half3(0.2126h, 0.7152h, 0.0722h));
    straight = mix(half3(luma), straight, grade.levels.x);
    straight = (straight - 0.5h) * grade.levels.y + 0.5h + grade.levels.z;
    straight += backdrop_noise(pixel) * grade.levels.w;
    half3 tint = grade.tint.a > 0.0h ? grade.tint.rgb / grade.tint.a : half3(0.0h);
    tint = mix(tint, backdrop_blend(straight, tint, grade.blend), source.a);
    half4 mixed = half4(straight * source.a, source.a) * (1.0h - grade.tint.a) + half4(tint, 1.0h) * grade.tint.a;
    half rim = half(exp2(-abs(distance) * 1.3f) * (1.0f - dot(uv, float2(0.35f, 0.65f)))) * grade.detail.x;
    mixed = mix(mixed, half4(1.0h), saturate(rim));
    half silhouette = half(exp2(-abs(distance) * 2.0f)) * saturate((luma - 0.55h) * 2.0h) * grade.detail.x * 0.3h;
    return half4(mixed.rgb * (1.0h - silhouette), mixed.a);
}
