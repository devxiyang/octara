struct WebPaint {
    params: vec4f,
    radii: vec4f,
    extent: vec2f,
    time: f32,
};

@group(0) @binding(0) var<uniform> web_paint: WebPaint;

fn web_corner_distance(distance: f32, pixel: vec2f, radius: f32) -> f32 {
    if all(pixel < vec2f(radius)) {
        return length(pixel - radius) - radius;
    }
    return distance;
}

fn web_coverage(pixel: vec2f) -> f32 {
    let far = web_paint.extent - pixel;
    let edge = -min(pixel, far);
    let radii = web_paint.radii;
    var distance = length(max(edge, vec2f(0.0))) + min(max(edge.x, edge.y), 0.0);
    distance = web_corner_distance(distance, pixel, radii.x);
    distance = web_corner_distance(distance, vec2f(far.x, pixel.y), radii.y);
    distance = web_corner_distance(distance, far, radii.z);
    distance = web_corner_distance(distance, vec2f(pixel.x, far.y), radii.w);
    return clamp(0.5 - distance, 0.0, 1.0);
}

@fragment
fn web_fragment(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let uv = clamp(pixel.xy / web_paint.extent, vec2f(0.0), vec2f(1.0));
    let color = octara_material(uv, web_paint.params, web_paint.time);
    let alpha = clamp(color.a, 0.0, 1.0) * web_coverage(pixel.xy);
    return vec4f(color.rgb * alpha, alpha);
}
