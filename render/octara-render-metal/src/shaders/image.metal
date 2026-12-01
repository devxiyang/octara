struct alignas(64) ImageInst {
    float4 rect;
    float4 image_bounds;
    float4 radius_or_fill;
    uint2 uv;  // two packed pairs of base-level atlas texel coordinates
    uint sample;  // layer, max LOD, kind
    uint opacity_or_gradient;
};

static_assert(sizeof(ImageInst) == 64 && alignof(ImageInst) == 64, "ImageInst stride");

constant uint IMAGE = 0u;
constant uint PATH = 1u;
constant uint NINE_SLICE = 5u;

static uint2 atlas_coordinates(uint packed) {
    return uint2(packed & 0xffffu, packed >> 16u);
}

static float image_opacity(ImageInst image) {
    return as_type<float>(image.opacity_or_gradient);
}

static float layer_opacity(ImageInst image, constant CompositorSlot* slots) {
    uint index = image.opacity_or_gradient;
    return index == 0u ? 1.0f : slots[index].color_mul.a;
}

static float4 image_uv_sample(float2 uv, ImageInst image, texture2d_array<float> atlas, sampler image_sampler, uint layer) {
    float2 size = float2(atlas_coordinates(image.uv.y));
    float2 footprint = size / image.rect.zw;
    float lod = clamp(log2(max(footprint.x, footprint.y)), 0.0f, float((image.sample >> 16u) & 0xffu));
    float2 texel = float2(atlas_coordinates(image.uv.x)) + uv * size;
    // The premultiplied atlas has an edge-replicating gutter at each mip level.
    return atlas.sample(image_sampler, texel / float2(atlas.get_width(), atlas.get_height()), layer, level(lod));
}

static float4 image_sample(float2 p, ImageInst image, texture2d_array<float> atlas, sampler image_sampler, uint layer) {
    return image_uv_sample(quad_uv(p, image.rect), image, atlas, image_sampler, layer);
}

static float slice_axis(float p, float size, float source_size, float2 dest, float2 source) {
    float texel;
    if (p < dest.x) {
        texel = source.x * clamp(p / max(dest.x, 0.000001f), 0.0f, 1.0f);
    } else if (p >= size - dest.y) {
        texel = source_size - source.y * clamp((size - p) / max(dest.y, 0.000001f), 0.0f, 1.0f);
    } else {
        float span = max(size - dest.x - dest.y, 0.000001f);
        texel = source.x + (source_size - source.x - source.y) * clamp((p - dest.x) / span, 0.0f, 1.0f);
    }
    return texel / source_size;
}

fragment float4 image_core_fragment(
    DrawVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const DrawInst* draws [[buffer(6)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]], texture2d_array<float> bound [[texture(1)]],
    sampler image_sampler [[sampler(3)]], constant AtlasTable& table [[buffer(14)]], constant uint& indexed [[buffer(15)]]
) {
    DrawInst draw = draws[v.instance];
    float2 p = v.position.xy + globals.origin - draw_offset(draw, spatials, chunks);
    ImageInst image = images[draw.payload];
    return image_sample(p, image, atlas_texture(bound, table, image.sample, indexed), image_sampler,
                        image.sample & (indexed != 0u ? 1u : 0xffffu));
}

fragment float4 image_fragment(
    DrawVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const DrawInst* draws [[buffer(6)]], device const GradientInst* gradients [[buffer(7)]],
    constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]], texture2d_array<float> bound [[texture(1)]],
    sampler image_sampler [[sampler(3)]], constant AtlasTable& table [[buffer(14)]], constant uint& indexed [[buffer(15)]]
) {
    float2 world = v.position.xy + globals.origin;
    DrawInst draw = draws[v.instance];
    float2 p = world - draw_offset(draw, spatials, chunks);
    ImageInst image = images[draw.payload];
    float clip = clip_coverage(world, draw, clips, spatials, chunks);
    uint layer = image.sample & (indexed != 0u ? 1u : 0xffffu);
    texture2d_array<float> atlas = atlas_texture(bound, table, image.sample, indexed);

    uint kind = image.sample >> 24u;
    switch (kind) {
        case NINE_SLICE:
        case IMAGE: {
            if (in_core(p, draw.core)) {
                return float4(0.0f);
            }
            // Antialias placement and the rounded image bounds independently.
            float edge = coverage(sd_round_rect(p, image.rect, float4(0.0f)));
            float inside = coverage(sd_round_rect(p, image.image_bounds, image.radius_or_fill));
            float alpha = edge * inside * image_opacity(image) * clip;
            if (alpha <= 0.0f) {
                return float4(0.0f);
            }
            if (kind == NINE_SLICE) {
                ImageInst slices = images[draw.payload + 1u];
                float4 src = slices.rect;
                float4 dst = slices.image_bounds;
                float2 local = p - image.rect.xy;
                if (all(local >= dst.wx) && all(local < image.rect.zw - dst.yz)) {
                    return float4(0.0f);
                }
                float2 size = float2(atlas_coordinates(image.uv.y));
                float2 uv = float2(slice_axis(local.x, image.rect.z, size.x, dst.wy, src.wy),
                                   slice_axis(local.y, image.rect.w, size.y, dst.xz, src.xz));
                return image_uv_sample(uv, image, atlas, image_sampler, layer) * alpha;
            }
            return image_sample(p, image, atlas, image_sampler, layer) * alpha;
        }
        case PATH: {
            uint gradient = image.opacity_or_gradient;
            float4 fill = gradient == 0u ? premultiply(image.radius_or_fill) : gradient_at(p, image.image_bounds, gradients[gradient]);
            uint2 texel = uint2(float2(atlas_coordinates(image.uv.x)) + floor(p - image.rect.xy));
            float mask = atlas.read(texel, layer).r;
            return fill * (mask * clip);
        }
        default:
            return float4(0.0f);
    }
}

fragment float4 layer_fragment(
    DrawVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const DrawInst* draws [[buffer(6)]], constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    texture2d<float, access::read> layer [[texture(4)]]
) {
    float2 world = v.position.xy + globals.origin;
    DrawInst draw = draws[v.instance];
    float2 p = world - draw_offset(draw, spatials, chunks);
    ImageInst image = images[draw.payload];
    // An isolated layer holds premultiplied pixels at the target resolution.
    return layer.read(uint2(p - image.rect.xy)) * (layer_opacity(image, spatials) * clip_coverage(world, draw, clips, spatials, chunks));
}

struct ProjectedLayerVertex {
    float4 position [[position]];
    float2 texel [[center_perspective]];  // Large targets need sub-texel precision here.
    uint instance [[flat]];
    float near_plane [[clip_distance]];
};

vertex ProjectedLayerVertex projected_layer_vertex(
    uint vertex_id [[vertex_id]], uint id [[instance_id]], constant Globals& globals [[buffer(0)]],
    device const DrawInst* draws [[buffer(6)]], constant CompositorSlot& projection [[buffer(9)]], device const ChunkHeader* chunks [[buffer(10)]]
) {
    float2 texel = float2(vertex_id & 1u, vertex_id >> 1u) * projection.clip_rect.zw;
    float4 point = projection.transform * float4(projection.clip_rect.xy + texel, 0.0f, 1.0f);
    float2 local = (point.xy - globals.origin * point.w) / globals.size;
    // Keep the scheduler's painter depth after the perspective divide.
    return {float4(2.0f * local.x - point.w, point.w - 2.0f * local.y, draw_depth(draws[id], chunks) * point.w, point.w),
            texel, id, point.w - 0.00001f};
}

fragment float4 projected_layer_fragment(
    ProjectedLayerVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const DrawInst* draws [[buffer(6)]], constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    texture2d<float> layer [[texture(4)]], sampler image_sampler [[sampler(3)]]
) {
    float2 world = v.position.xy + globals.origin;
    DrawInst draw = draws[v.instance];
    // The projected quad's vertices cannot be clamped in the parent clip's axes.
    float pad = (draw.flags & FRACTIONAL_CLIP) != 0u ? 0.5f : 0.0f;
    if (any(world < draw.clip.xy - pad) || any(world >= draw.clip.xy + draw.clip.zw + pad)) {
        return float4(0.0f);
    }
    float alpha = layer_opacity(images[draw.payload], spatials) * clip_coverage(world, draw, clips, spatials, chunks);
    if (alpha <= 0.0f) {
        return float4(0.0f);
    }
    float2 uv = v.texel / float2(layer.get_width(), layer.get_height());
    return layer.sample(image_sampler, uv, level(0.0f)) * alpha;
}

fragment float4 external_fragment(
    DrawVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const DrawInst* draws [[buffer(6)]], constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    texture2d<float> image_texture [[texture(4)]], sampler image_sampler [[sampler(3)]]
) {
    float2 world = v.position.xy + globals.origin;
    DrawInst draw = draws[v.instance];
    float2 p = world - draw_offset(draw, spatials, chunks);
    ImageInst image = images[draw.payload];
    float edge = coverage(sd_round_rect(p, image.rect, float4(0.0f)));
    float inside = coverage(sd_round_rect(p, image.image_bounds, image.radius_or_fill));
    float alpha = edge * inside * image_opacity(image) * clip_coverage(world, draw, clips, spatials, chunks);
    if (alpha <= 0.0f) {
        return float4(0.0f);
    }
    return image_texture.sample(image_sampler, quad_uv(p, image.rect), level(0.0f)) * alpha;
}

fragment float4 custom_pass_fragment(
    DrawVertex v [[stage_in]], constant Globals& globals [[buffer(0)]],
    device const ImageInst* images [[buffer(2)]], device const ClipNode* clips [[buffer(5)]],
    device const DrawInst* draws [[buffer(6)]], constant CompositorSlot* spatials [[buffer(8)]], device const ChunkHeader* chunks [[buffer(10)]],
    texture2d<float> source [[texture(4)]], sampler image_sampler [[sampler(3)]]
) {
    float2 world = v.position.xy + globals.origin;
    DrawInst draw = draws[v.instance];
    float2 p = world - draw_offset(draw, spatials, chunks);
    ImageInst image = images[draw.payload];
    float outer = coverage(sd_round_rect(p, image.rect, image.radius_or_fill));
    float4 color = source.sample(image_sampler, quad_uv(p, image.rect), level(0.0f));
    return color * (outer * image_opacity(image) * clip_coverage(world, draw, clips, spatials, chunks));
}
