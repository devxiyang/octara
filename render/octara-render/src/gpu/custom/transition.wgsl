struct Placement {
    output: vec4f,
    old: vec4f,
    incoming: vec4f,
    extents: vec4f,
};

@group(0) @binding(0) var<uniform> placement: Placement;
@group(0) @binding(1) var old_image: texture_2d<f32>;
@group(0) @binding(2) var new_image: texture_2d<f32>;

fn sample(image: texture_2d<f32>, bounds: vec4f, extent: vec2f, point: vec2f) -> vec4f {
    let pixel = floor(point * bounds.z - bounds.xy);
    if any(pixel < vec2f(0.0)) || any(pixel >= extent) {
        return vec4f(0.0);
    }
    return textureLoad(image, vec2i(pixel), 0);
}

@fragment
fn fs(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let point = (placement.output.xy + position.xy) / placement.output.z;
    return mix(
        sample(old_image, placement.old, placement.extents.xy, point),
        sample(new_image, placement.incoming, placement.extents.zw, point),
        placement.output.w,
    );
}
