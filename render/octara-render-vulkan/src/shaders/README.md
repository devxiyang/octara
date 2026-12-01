# Vulkan shader artifacts

The renderer loads the checked-in SPIR-V binaries. The offline generator
compiles the portable WGSL sources from `octara-render` in an isolated build
directory. Default Linux application builds have no shader compiler dependency.

Run this command from the repository root after changing the portable shader
sources or the native backdrop vertex:

```sh
sh render/octara-render-vulkan/src/shaders/regenerate.sh
```

Install SPIRV-Tools on the build machine to validate all generated modules
against Vulkan 1.3. The generator preserves the portable descriptor bindings,
uses push constants for pass globals, and lowers built-in chunk-header loads
to the physical buffer address supplied at offset 16. AOT material fragments
keep the portable uniform and storage bindings on the same pipeline layout.

Install glslang to regenerate the Dual-Kawase pair, the hollow mesh shader, and
the subgroup compaction shader during the same command.
The script runs these compiler invocations:

```sh
glslangValidator --target-env vulkan1.3 -V render/octara-render-vulkan/src/shaders/kawase.vert -o render/octara-render-vulkan/src/shaders/kawase.vert.spv
glslangValidator --target-env vulkan1.3 -V render/octara-render-vulkan/src/shaders/kawase.frag -o render/octara-render-vulkan/src/shaders/kawase.frag.spv
glslangValidator --target-env vulkan1.2 -V render/octara-render-vulkan/src/shaders/hollow.mesh -o render/octara-render-vulkan/src/shaders/hollow.mesh.spv
glslangValidator --target-env vulkan1.2 -V render/octara-render-vulkan/src/shaders/compaction.comp -o render/octara-render-vulkan/src/shaders/compaction.comp.spv
```
