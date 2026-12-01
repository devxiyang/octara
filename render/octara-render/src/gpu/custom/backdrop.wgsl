struct OctaraBackdropUniforms {
    params: vec4f,
    size_and_offset: vec4f,
    time: f32,
};

@group(0) @binding(0) var<uniform> octara_backdrop_uniforms: OctaraBackdropUniforms;
@group(0) @binding(1) var octara_backdrop_background: texture_2d<f32>;

@fragment
fn octara_backdrop_fs(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let uniforms = octara_backdrop_uniforms;
    let uv = position.xy / uniforms.size_and_offset.xy;
    let pixel = position.xy - uniforms.size_and_offset.zw;
    let color = octara_backdrop(uv, uniforms.params, uniforms.time, pixel, octara_backdrop_background);
    let alpha = clamp(color.a, 0.0, 1.0);
    return vec4f(color.rgb * alpha, alpha);
}
