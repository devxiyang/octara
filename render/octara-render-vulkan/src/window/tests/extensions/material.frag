#version 460
layout(location=2) in vec2 clip_corner;
layout(location=3) flat in vec4 parameters;
layout(location=6) flat in float opacity;
layout(location=0) out vec4 color;
void main() {
    float distance = length(max(clip_corner, 0.0)) - 1.0;
    float coverage = clamp(0.5 - distance / max(fwidth(distance), 1e-4), 0.0, 1.0);
    color = parameters * (coverage * opacity);
}
