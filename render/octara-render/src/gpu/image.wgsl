@group(0) @binding(6) var<storage, read> draws: array<DrawInst>;

struct ImageInst {
    rect: vec4f,
    image_bounds: vec4f,
    radius_or_fill: vec4f,
    uv: vec2u, // two packed pairs of base-level atlas texel coordinates
    sample: u32, // layer, max LOD, kind
    opacity_or_gradient: u32,
};

@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var<storage, read> images: array<ImageInst>;
@group(0) @binding(3) var image_sampler: sampler;
@group(0) @binding(4) var layer: texture_2d<f32>;

const IMAGE: u32 = 0u;
const PATH: u32 = 1u;
const LAYER: u32 = 2u;
const CANVAS: u32 = 3u;
const EXTERNAL: u32 = 4u;
const NINE_SLICE: u32 = 5u;

fn atlas_coordinates(packed: u32) -> vec2u {
    return vec2u(packed & 0xffffu, packed >> 16u);
}

fn image_opacity(image: ImageInst) -> f32 {
    return bitcast<f32>(image.opacity_or_gradient);
}

fn image_uv_sample(uv: vec2f, image: ImageInst) -> vec4f {
    let size = vec2f(atlas_coordinates(image.uv.y));
    let footprint = size / image.rect.zw;
    let lod = clamp(log2(max(footprint.x, footprint.y)), 0.0, f32((image.sample >> 16u) & 0xffu));
    let texel = vec2f(atlas_coordinates(image.uv.x)) + uv * size;
    // The uploaded texels are premultiplied, with an edge-replicating gutter at each mip level.
    return textureSampleLevel(atlas, image_sampler, texel / vec2f(textureDimensions(atlas)), i32(image.sample & 0xffffu), lod);
}

fn image_sample(p: vec2f, image: ImageInst) -> vec4f {
    return image_uv_sample(quad_uv(p, image.rect), image);
}

fn slice_axis(p: f32, size: f32, source_size: f32, dest: vec2f, source: vec2f) -> f32 {
    var texel: f32;
    if p < dest.x {
        texel = source.x * clamp(p / max(dest.x, 0.000001), 0.0, 1.0);
    } else if p >= size - dest.y {
        texel = source_size - source.y * clamp((size - p) / max(dest.y, 0.000001), 0.0, 1.0);
    } else {
        let span = max(size - dest.x - dest.y, 0.000001);
        texel = source.x + (source_size - source.x - source.y) * clamp((p - dest.x) / span, 0.0, 1.0);
    }
    return texel / source_size;
}

fn layer_opacity(image: ImageInst) -> f32 {
    let index = image.opacity_or_gradient;
    if index == 0u {
        return 1.0;
    }
    return spatials[index].color_mul.a;
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) id: u32) -> VsOut {
    let draw_inst = draws[id];
    return draw_vertex(vi, id, draw_inst.bounds, draw_inst);
}

@vertex
fn vs_core(@builtin(vertex_index) vi: u32, @builtin(instance_index) id: u32) -> VsOut {
    let draw_inst = draws[id];
    return draw_vertex(vi, id, draw_inst.core, draw_inst);
}

@fragment
fn fs_core(v: VsOut) -> @location(0) vec4f {
    let draw_inst = draws[v.inst_id];
    return image_sample(v.pos.xy + globals.origin - draw_offset(draw_inst), images[draw_inst.payload]);
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4f {
    let world = v.pos.xy + globals.origin;
    let draw_inst = draws[v.inst_id];
    let p = world - draw_offset(draw_inst);
    let image = images[draw_inst.payload];
    let clip = clip_coverage(world, draw_inst);

    let kind = image.sample >> 24u;
    switch kind {
        case IMAGE, NINE_SLICE: {
            if in_core(p, draw_inst.core) {
                return vec4f(0.0);
            }
            // Independently antialias the placed image and its rounded bounding box.
            let edge = coverage(sd_round_rect(p, image.rect, vec4f(0.0)));
            let inside = coverage(sd_round_rect(p, image.image_bounds, image.radius_or_fill));
            let alpha = edge * inside * image_opacity(image) * clip;
            if alpha <= 0.0 {
                return vec4f(0.0);
            }
            if kind == NINE_SLICE {
                let slices = images[draw_inst.payload + 1u];
                let src = slices.rect;
                let dst = slices.image_bounds;
                let local = p - image.rect.xy;
                if all(local >= dst.wx) && all(local < image.rect.zw - dst.yz) {
                    return vec4f(0.0);
                }
                let size = vec2f(atlas_coordinates(image.uv.y));
                let uv = vec2f(slice_axis(local.x, image.rect.z, size.x, dst.wy, src.wy),
                               slice_axis(local.y, image.rect.w, size.y, dst.xz, src.xz));
                return image_uv_sample(uv, image) * alpha;
            }
            return image_sample(p, image) * alpha;
        }
        case PATH: {
            var fill = premultiply(image.radius_or_fill);
            let gradient = image.opacity_or_gradient;
            if gradient != 0u {
                fill = gradient_at(p, image.image_bounds, gradients[gradient]);
            }
            let texel = vec2i(vec2f(atlas_coordinates(image.uv.x)) + floor(p - image.rect.xy));
            let mask = textureLoad(atlas, texel, i32(image.sample & 0xffffu), 0).r;
            return fill * (mask * clip);
        }
        case LAYER: {
            // An isolated layer already contains premultiplied pixels at the target resolution.
            return textureLoad(layer, vec2i(p - image.rect.xy), 0) * (layer_opacity(image) * clip);
        }
        case CANVAS: {
            let outer = coverage(sd_round_rect(p, image.rect, image.radius_or_fill));
            let color = textureSampleLevel(layer, image_sampler, quad_uv(p, image.image_bounds), 0.0);
            return color * (outer * image_opacity(image) * clip);
        }
        case EXTERNAL: {
            let edge = coverage(sd_round_rect(p, image.rect, vec4f(0.0)));
            let inside = coverage(sd_round_rect(p, image.image_bounds, image.radius_or_fill));
            let alpha = edge * inside * image_opacity(image) * clip;
            if alpha <= 0.0 {
                return vec4f(0.0);
            }
            let color = textureSampleLevel(layer, image_sampler, quad_uv(p, image.rect), 0.0);
            return color * alpha;
        }
        default: { return vec4f(0.0); }
    }
}

@group(0) @binding(9) var<uniform> projection: CompositorSlot;

const PROJECTIVE_NEAR_W: f32 = 0.00001;

struct ProjectedLayerVertex {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) inst_id: u32,
    @location(1) source: vec2f,
};

@vertex
fn vs_projected_layer(@builtin(vertex_index) vi: u32, @builtin(instance_index) id: u32) -> ProjectedLayerVertex {
    let corner = vec2f(f32(vi & 1u), f32(vi >> 1u));
    let source = corner * projection.clip_rect.zw;
    let pos = projection.transform * vec4f(projection.clip_rect.xy + source, 0.0, 1.0);
    let local = (pos.xy - globals.origin * pos.w) / globals.size;
    // Keep the painter depth constant after the perspective divide.
    let clip = vec4f(2.0 * local.x - pos.w, pos.w - 2.0 * local.y, draw_depth(draws[id]) * pos.w, pos.w);
    return ProjectedLayerVertex(clip, id, source);
}

@fragment
fn fs_projected_layer(v: ProjectedLayerVertex) -> @location(0) vec4f {
    // The rasterizer clips the eye plane. Apply the planner's positive-W guard as well.
    if v.pos.w * PROJECTIVE_NEAR_W > 1.0 {
        discard;
    }
    let world = v.pos.xy + globals.origin;
    let draw_inst = draws[v.inst_id];
    // A projected quad cannot clamp its vertices to a clip in the parent's pixel space.
    if (draw_inst.flags & (FRACTIONAL_CLIP | SPATIAL_CLIP)) == 0u &&
        (any(world < draw_inst.clip.xy) || any(world >= draw_inst.clip.xy + draw_inst.clip.zw)) {
        discard;
    }
    let clip = clip_coverage(world, draw_inst);
    let image = images[draw_inst.payload];
    // The sample footprint stops at the source raster even when the pooled texture is larger.
    let pixel = clamp(v.source, vec2f(0.5), projection.clip_rect.zw - vec2f(0.5));
    let color = textureSampleLevel(layer, image_sampler, pixel / vec2f(textureDimensions(layer)), 0.0);
    return color * (layer_opacity(image) * clip);
}
