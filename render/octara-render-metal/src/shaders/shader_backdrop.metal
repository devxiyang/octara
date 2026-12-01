struct BackdropInst {
    float4 rect;
    float4 radius;
    float4 params;
    float opacity;
};

static_assert(sizeof(BackdropInst) == 64, "BackdropInst stride");

fragment float4 shader_backdrop_fragment(
    DrawVertex v [[stage_in]],
    constant Globals& globals [[buffer(0)]], device const BackdropInst* instances [[buffer(2)]],
    device const ClipNode* clips [[buffer(5)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    constant float4& input [[buffer(11)]], texture2d<float> background [[texture(0)]]
) {
    DrawInst draw = draws[v.instance];
    BackdropInst paint = instances[draw.payload];
    float2 world = v.position.xy + globals.origin;
    float2 local = world - draw_offset(draw, spatials, chunks);
    float mask = paint.opacity * coverage(sd_round_rect(local, paint.rect, paint.radius));
    mask *= clip_coverage(world, draw, clips, spatials, chunks);
    float2 pixel = (local - floor(paint.rect.xy)) * input.w - input.xy;
    float4 color = octara_backdrop(quad_uv(local, paint.rect), paint.params, input.z, pixel, background);
    float alpha = clamp(color.a, 0.0f, 1.0f) * mask;
    return float4(color.rgb * alpha, alpha);
}
