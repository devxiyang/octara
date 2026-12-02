#![cfg(target_os = "macos")]

#[path = "tile_and_extensions/effects.rs"]
mod effects;

use objc2_metal::*;
use octara_render::{
    GpuScene,
    abi::{ABI_METAL_HEADER, EXTENSION_MESH, EXTENSION_TILE, ExtensionPayload, GPU_SCENE_ABI_VERSION, PrimHeader, PrimKind},
    extensions::{
        ComputeContext, ComputeDispatch, ComputePhase, ComputePipelineId, FrameGpuTimings, GpuBufferHandle, GpuComputeExtension,
        GpuMaterialExtension, GpuMeshExtension, GpuProfilerHook, MaterialBlend, MaterialId, MeshPipelineId, ResidencyStats, ShaderBinary,
        ShaderEntry, SlabStats,
    },
};
use octara_render_metal::{FrameParameters, GpuContext, WindowGpuState};
use std::{
    path::Path,
    process::Command,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

fn library() -> Vec<u8> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = std::env::temp_dir().join(format!("octara-metal-extension-test-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("gpu_scene_abi.metal.h"), ABI_METAL_HEADER).unwrap();
    let object = cache.join("extensions.air");
    let library = cache.join("extensions.metallib");
    let status = Command::new("xcrun")
        .args(["-sdk", "macosx", "metal", "-std=metal3.2", "-mmacosx-version-min=15.4", "-O2", "-I"])
        .arg(&cache)
        .arg("-I")
        .arg(base.join("src/shaders"))
        .arg("-c")
        .arg(base.join("tests/tile_and_extensions/extensions.metal"))
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("xcrun").args(["-sdk", "macosx", "metallib"]).arg(&object).arg("-o").arg(&library).status().unwrap();
    assert!(status.success());
    let shaders = std::fs::read(&library).unwrap();
    std::fs::remove_dir_all(&cache).unwrap();
    shaders
}

fn shader<'a>(bytes: &'a [u8], name: &'a str) -> ShaderEntry<'a> {
    ShaderEntry { binary: ShaderBinary::MetalLibrary(bytes), entry: name, scene_abi: GPU_SCENE_ABI_VERSION }
}

struct Material<'a>(&'a [u8], bool);

impl GpuMaterialExtension for Material<'_> {
    fn id(&self) -> MaterialId {
        MaterialId(if self.1 { 19 } else { 17 })
    }
    fn fragment(&self) -> ShaderEntry<'_> {
        shader(self.0, "material_color")
    }
    fn tile(&self) -> Option<ShaderEntry<'_>> {
        self.1.then(|| shader(self.0, "material_tile"))
    }
    fn blend(&self) -> MaterialBlend {
        MaterialBlend::Replace
    }
}

struct Mesh<'a>(&'a [u8]);

impl GpuMeshExtension for Mesh<'_> {
    fn id(&self) -> MeshPipelineId {
        MeshPipelineId(18)
    }
    fn object(&self) -> Option<ShaderEntry<'_>> {
        None
    }
    fn mesh(&self) -> ShaderEntry<'_> {
        shader(self.0, "native_triangle")
    }
    fn fragment(&self) -> ShaderEntry<'_> {
        shader(self.0, "mesh_color")
    }
}

struct Hook {
    phase: ComputePhase,
    id: ComputePipelineId,
    output: GpuBufferHandle,
}

impl GpuComputeExtension for Hook {
    fn phase(&self) -> ComputePhase {
        self.phase
    }

    fn encode(&self, _: &octara_render::abi::SceneRoot, encoder: &mut dyn ComputeContext) {
        encoder.dispatch(ComputeDispatch { pipeline: self.id, workgroups: [1; 3], threads_per_workgroup: [1; 3], buffers: &[self.output] });
    }
}

type Samples = Arc<Mutex<Vec<(u64, FrameGpuTimings, SlabStats, ResidencyStats)>>>;

struct Profile(Samples);

impl GpuProfilerHook for Profile {
    fn record(&mut self, frame: u64, timings: FrameGpuTimings, slab: SlabStats, residency: ResidencyStats) {
        self.0.lock().unwrap().push((frame, timings, slab, residency));
    }
}

#[test]
fn native_extensions_use_gpu_programs_and_report_hardware_profiles() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() && error.diagnostic().is_some() => return,
            Err(error) => panic!("{error}"),
        };
        let binary = library();
        let before = ComputePipelineId(17);
        let after = ComputePipelineId(18);
        let mismatch = ShaderEntry { scene_abi: GPU_SCENE_ABI_VERSION ^ 1, ..shader(&binary, "check_pre_cull") };
        assert!(context.register_compute_pipeline(before, mismatch).unwrap_err().to_string().contains("scene shader ABI"));
        context.register_compute_pipeline(before, shader(&binary, "check_pre_cull")).unwrap();
        context.register_compute_pipeline(after, shader(&binary, "check_pre_render")).unwrap();
        context.register_material(&Material(&binary, false)).unwrap();
        context.register_material(&Material(&binary, true)).unwrap();
        context.register_mesh(&Mesh(&binary)).unwrap();
        let mut state = WindowGpuState::new(context.clone()).unwrap();
        let argument = state.create_gpu_buffer(&[255; 8]).unwrap();
        state.add_compute_extension(Box::new(Hook { phase: ComputePhase::PreCull, id: before, output: argument }));
        state.add_compute_extension(Box::new(Hook { phase: ComputePhase::PreRender, id: after, output: argument }));
        let samples = Samples::default();
        state.set_gpu_profiler(Some(Box::new(Profile(samples.clone())))).unwrap();
        let mut scene = GpuScene::new();
        scene.extension_parameters.push([1.0, 0.0, 0.0, 1.0]);
        let material = ExtensionPayload { rect: [0.0, 0.0, 8.0, 16.0], pipeline_id: 17, flags: 0, parameters_ptr: 1 };
        let mesh = ExtensionPayload { rect: [8.0, 0.0, 16.0, 16.0], pipeline_id: 18, flags: EXTENSION_MESH, parameters_ptr: 0 };
        let tile = ExtensionPayload { rect: [0.0, 0.0, 4.0, 4.0], pipeline_id: 19, flags: EXTENSION_TILE, parameters_ptr: 0 };
        scene
            .alloc_page(
                0,
                u32::MAX,
                [0.0, 0.0, 16.0, 16.0],
                &[
                    (PrimHeader::new(PrimKind::CustomMaterialOrMesh, 0, 0, 0), material.into()),
                    (PrimHeader::new(PrimKind::CustomMaterialOrMesh, 0, 0, 1), mesh.into()),
                    (PrimHeader::new(PrimKind::CustomMaterialOrMesh, 0, 0, 2), tile.into()),
                ],
            )
            .unwrap();
        state.update_scene(&scene).unwrap();

        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm_sRGB, 16, 16, false)
        };
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        descriptor.setStorageMode(MTLStorageMode::Shared);
        let texture = context.device().newTextureWithDescriptor(&descriptor).unwrap();
        let command = context.queue().commandBuffer().unwrap();
        let frame = state.encode(&command, &texture, FrameParameters::default()).unwrap();
        command.commit();
        command.waitUntilCompleted();
        assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
        assert!(state.ready_for_frame());
        let buffer = state.completed_gpu_buffer(argument).unwrap();
        assert_eq!(u32::from_ne_bytes(buffer[..4].try_into().unwrap()), 0);
        assert_eq!(u32::from_ne_bytes(buffer[4..8].try_into().unwrap()), 1);
        let mut rgba = [0u8; 16 * 16 * 4];
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 16, height: 16, depth: 1 } };
        unsafe { texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(&mut rgba).cast(), 64, region, 0) };
        let at = |x: usize, y: usize| &rgba[(y * 16 + x) * 4..][..4];
        assert_eq!(at(2, 8), [255, 0, 0, 255]);
        assert_eq!(at(12, 8), [0, 0, 255, 255]);
        assert_eq!(at(2, 2), [0, 255, 0, 255]);
        let samples = samples.lock().unwrap();
        assert_eq!(samples.len(), 1);
        let (index, timing, slab, residency) = samples[0];
        assert_eq!(index, frame.frame_index);
        assert!(timing.motion_ns > 0 && timing.cull_ns > 0 && timing.prepare_ns > 0 && timing.render_ns > 0, "{timing:?}");
        assert_eq!(slab.live_pages, 1);
        assert!(residency.window_bytes > 0);
        state.release_gpu_buffer(argument).unwrap();
        assert!(state.completed_gpu_buffer(argument).is_none());
    });
}
