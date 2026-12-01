@vertex
fn octara_fullscreen_vs(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
    let corners = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(corners[vertex], 0.0, 1.0);
}
