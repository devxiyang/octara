@group(0) @binding(0) var web_source: texture_2d<f32>;

fn web_encode_srgb(rgb: vec3f) -> vec3f {
    let value = clamp(rgb, vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(value, vec3f(1.0 / 2.4)) - 0.055, 12.92 * value, value <= vec3f(0.0031308));
}

@fragment
fn web_fragment(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let color = textureLoad(web_source, vec2i(pixel.xy), 0);
    if color.a < 0.5 / 255.0 {
        return vec4f(0.0);
    }
    let premultiplied = web_encode_srgb(color.rgb / color.a) * color.a;
    return vec4f(premultiplied, color.a);
}
