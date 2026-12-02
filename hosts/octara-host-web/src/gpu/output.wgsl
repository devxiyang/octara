@group(0) @binding(0) var web_source: texture_2d<f32>;
override srgb_attachment: bool = false;

fn web_encode_srgb(rgb: vec3f) -> vec3f {
    let value = clamp(rgb, vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(value, vec3f(1.0 / 2.4)) - 0.055, 12.92 * value, value <= vec3f(0.0031308));
}

fn web_decode_srgb(rgb: vec3f) -> vec3f {
    return select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
}

@fragment
fn web_fragment(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let color = textureLoad(web_source, vec2i(pixel.xy), 0);
    if color.a < 0.5 / 255.0 {
        return vec4f(0.0);
    }
    let premultiplied = web_encode_srgb(color.rgb / color.a) * color.a;
    return vec4f(select(premultiplied, web_decode_srgb(premultiplied), srgb_attachment), color.a);
}
