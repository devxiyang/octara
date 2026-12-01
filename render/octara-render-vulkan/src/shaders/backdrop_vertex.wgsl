struct Parameters {
    params: vec4f,
    size_and_offset: vec4f,
    time: vec4f,
};

var<immediate> uniforms: Parameters;

struct BackdropVertex {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) params: vec4f,
    @location(2) @interpolate(flat) time: f32,
    @location(3) pixel: vec2f,
};

@vertex
fn vs_backdrop(@builtin(vertex_index) index: u32) -> BackdropVertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    let clip = vec2f(2.0 * uv.x - 1.0, 1.0 - 2.0 * uv.y);
    let pixel = uv * uniforms.size_and_offset.xy - uniforms.size_and_offset.zw;
    return BackdropVertex(vec4f(clip, 0.0, 1.0), uv, uniforms.params, uniforms.time.x, pixel);
}
