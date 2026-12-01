@group(0) @binding(6) var<storage, read> draws: array<DrawInst>;

struct QuadInst {
    rect: vec4f,
    border: vec4f, // top, right, bottom, left
    radii: vec2u, // packed half floats or the first two full-precision radii
    fill: u32,
    border_color: u32,
    gradient_clip: u32,
    flags: u32,
    radii_tail: vec2u, // last two full-precision radii when EXACT_RADII is set
};

@group(0) @binding(2) var<storage, read> quads: array<QuadInst>;

const FILLED: u32 = 1u;
const EXACT_RADII: u32 = 2u;

fn gradient_index(quad: QuadInst) -> u32 {
    return (quad.gradient_clip & 0xffffu) | (quad.flags & 0xffff0000u);
}

fn quad_fill(p: vec2f, quad: QuadInst, index: u32) -> vec4f {
    if index == 0u {
        return premultiply(unpack_color(quad.fill));
    }
    let gradient = gradients[index];
    if gradient.params.w > 0.5 {
        return gradient_at(p, quad.rect, gradient);
    }
    return premultiply(gradient.start);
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
    let quad = quads[draw_inst.payload];
    return quad_fill(v.pos.xy + globals.origin - draw_offset(draw_inst), quad, gradient_index(quad));
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4f {
    let world = v.pos.xy + globals.origin;
    let draw_inst = draws[v.inst_id];
    let p = world - draw_offset(draw_inst);
    let quad = quads[draw_inst.payload];
    let b = quad.border;
    let has_border = any(b > vec4f(0.0));
    let on_core = in_core(p, draw_inst.core);
    if on_core && !has_border {
        return vec4f(0.0);
    }

    let grad = gradient_index(quad);
    var radii: vec4f;
    if (quad.flags & EXACT_RADII) != 0u {
        radii = bitcast<vec4f>(vec4u(quad.radii, quad.radii_tail));
    } else {
        radii = unpack_radii(quad.radii);
    }
    let outer = coverage(sd_round_rect(p, quad.rect, radii));
    var clipped = draw_inst;
    let clip_id = quad.gradient_clip >> 16u;
    if clip_id != 0xffffu {
        clipped.clip_head = clip_id;
    }
    let clip = clip_coverage(world, clipped);
    var fill = vec4f(0.0);
    if (quad.flags & FILLED) != 0u && !on_core {
        fill = quad_fill(p, quad, grad) * (outer * clip);
    }

    if !has_border {
        return fill;
    }
    let inner = vec4f(quad.rect.xy + b.wx, max(quad.rect.zw - b.wx - b.yz, vec2f(0.0)));
    var inside = 0.0;
    if all(inner.zw > vec2f(0.0)) {
        let inset = max(b.xxzz, b.wyyw);
        inside = coverage(sd_round_rect(p, inner, fit_radii(inner.zw, max(radii - inset, vec4f(0.0)))));
    }
    let border_coverage = max(outer - inside, 0.0) * clip;
    if on_core && border_coverage == 0.0 {
        return vec4f(0.0);
    }
    var border_color: vec4f;
    if grad == 0u {
        border_color = unpack_color(quad.border_color);
    } else {
        border_color = gradients[grad].border_color;
    }
    let border = premultiply(border_color) * border_coverage;
    return border + fill * (1.0 - border.a);
}
