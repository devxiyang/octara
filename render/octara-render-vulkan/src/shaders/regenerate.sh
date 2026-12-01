#!/bin/sh
# Compile Vulkan shaders ahead of time. The compiler lives outside the workspace.
set -eu

shader_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repository=$(CDPATH= cd -- "$shader_dir/../../../.." && pwd)
shader_work=$(mktemp -d "${TMPDIR:-/tmp}/octara-vulkan-shaders.XXXXXX")
trap 'rm -rf -- "$shader_work"' EXIT HUP INT TERM

cat > "$shader_work/Cargo.toml" <<'EOF'
[package]
name = "octara-vulkan-shader-generator"
version = "0.1.0"
edition = "2024"

[[bin]]
name = "octara-vulkan-shader-generator"
path = "generator.rs"

[dependencies]
naga = { version = "=30.0.2", default-features = false, features = ["wgsl-in", "spv-out"] }
spirv = "=0.4.0"
EOF
cp "$repository/Cargo.lock" "$shader_work/Cargo.lock"
cp "$shader_dir/generator.rs" "$shader_dir/physical.rs" "$shader_work/"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repository/target/vulkan-shaders}" \
    cargo run --quiet --release --manifest-path "$shader_work/Cargo.toml" -- "$repository"

if command -v glslangValidator >/dev/null 2>&1; then
    for stage in vert frag; do
        glslangValidator --target-env vulkan1.3 -V "$shader_dir/kawase.$stage" -o "$shader_dir/kawase.$stage.spv"
    done
    # SPIR-V 1.5 encodes literal workgroup sizes without requiring maintenance4.
    glslangValidator --target-env vulkan1.2 -V "$shader_dir/hollow.mesh" -o "$shader_dir/hollow.mesh.spv"
    # Keep a fixed default subgroup width by targeting SPIR-V 1.5.
    glslangValidator --target-env vulkan1.2 -V "$shader_dir/compaction.comp" -o "$shader_dir/compaction.comp.spv"
else
    printf '%s\n' 'GLSL artifacts kept as-is because glslangValidator is unavailable.' >&2
fi

if command -v spirv-val >/dev/null 2>&1; then
    for shader in "$shader_dir"/*.spv; do
        spirv-val --target-env vulkan1.3 "$shader"
    done
fi
