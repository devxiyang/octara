use super::*;
use octara_render::{
    GPU_SCENE_ABI_VERSION,
    abi::{ABI_GLSL_HEADER, EXTENSION_MESH, ExtensionPayload, SceneRoot},
    extensions::{
        ComputeContext, ComputeDispatch, ComputePipelineId, FrameGpuTimings, GpuMaterialExtension, GpuMeshExtension, MaterialId,
        MeshPipelineId, ShaderBinary, ShaderEntry, SlabStats,
    },
};
use std::{io::Cursor, path::Path, process::Command, sync::Mutex};

fn shader(words: &[u32]) -> ShaderEntry<'_> {
    ShaderEntry { binary: ShaderBinary::Spirv(words), entry: "main", scene_abi: GPU_SCENE_ABI_VERSION }
}

fn fixtures() -> [Vec<u32>; 4] {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/window/tests/extensions");
    let cache = std::env::temp_dir().join(format!("octara-vulkan-extension-test-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("gpu_scene_abi.glsl"), ABI_GLSL_HEADER).unwrap();
    let compiler = std::env::var_os("GLSLANG_VALIDATOR").unwrap_or_else(|| "glslangValidator".into());
    let shaders = ["phase.comp", "material.frag", "triangle.mesh", "mesh_color.frag"].map(|source| {
        let output = cache.join(format!("{source}.spv"));
        let status = Command::new(&compiler)
            .args(["--target-env", "vulkan1.3", "-V", "-Os"])
            .arg(format!("-I{}", cache.display()))
            .arg(directory.join(source))
            .arg("-o")
            .arg(&output)
            .status()
            .unwrap();
        assert!(status.success());
        let data = std::fs::read(output).unwrap();
        ash::util::read_spv(&mut Cursor::new(data)).unwrap()
    });
    std::fs::remove_dir_all(&cache).unwrap();
    shaders
}

struct Material<'a>(&'a [u32]);

impl GpuMaterialExtension for Material<'_> {
    fn id(&self) -> MaterialId {
        MaterialId(17)
    }
    fn fragment(&self) -> ShaderEntry<'_> {
        shader(self.0)
    }
    fn tile(&self) -> Option<ShaderEntry<'_>> {
        None
    }
}

struct Mesh<'a>(&'a [u32], &'a [u32]);

impl GpuMeshExtension for Mesh<'_> {
    fn id(&self) -> MeshPipelineId {
        MeshPipelineId(18)
    }
    fn object(&self) -> Option<ShaderEntry<'_>> {
        None
    }
    fn mesh(&self) -> ShaderEntry<'_> {
        shader(self.0)
    }
    fn fragment(&self) -> ShaderEntry<'_> {
        shader(self.1)
    }
}

struct Hook(ComputePhase, GpuBufferHandle);

impl GpuComputeExtension for Hook {
    fn phase(&self) -> ComputePhase {
        self.0
    }

    fn encode(&self, _: &SceneRoot, encoder: &mut dyn ComputeContext) {
        encoder.dispatch(ComputeDispatch {
            pipeline: ComputePipelineId(17),
            workgroups: [1; 3],
            threads_per_workgroup: [1; 3],
            buffers: &[self.1],
        });
    }
}

type Reports = Arc<Mutex<Vec<(u64, FrameGpuTimings, SlabStats, ResidencyStats)>>>;

struct Profile(Reports);

impl GpuProfilerHook for Profile {
    fn record(&mut self, frame: u64, timings: FrameGpuTimings, slab: SlabStats, residency: ResidencyStats) {
        self.0.lock().unwrap().push((frame, timings, slab, residency));
    }
}

#[test]
fn vulkan_extensions_use_real_gpu_draws_and_timestamps() {
    let context = match GpuContext::headless() {
        Ok(context) => context,
        Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
        Err(error) => panic!("{error}"),
    };
    if context.device.mesh_shader.is_none() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() {
        return;
    }
    let [phase, material, mesh, mesh_color] = fixtures();
    let rejected = ShaderEntry { scene_abi: GPU_SCENE_ABI_VERSION ^ 1, ..shader(&phase) };
    assert!(context.register_compute_pipeline(ComputePipelineId(17), rejected).unwrap_err().to_string().contains("scene shader ABI"));
    context.register_compute_pipeline(ComputePipelineId(17), shader(&phase)).unwrap();
    context.register_material(&Material(&material)).unwrap();
    context.register_mesh(&Mesh(&mesh, &mesh_color)).unwrap();
    let mut window = WindowGpuState::new(context.clone()).unwrap();
    let argument = window.create_gpu_buffer(&[255; 8]).unwrap();
    window.add_compute_extension(Box::new(Hook(ComputePhase::PreCull, argument)));
    window.add_compute_extension(Box::new(Hook(ComputePhase::PreRender, argument)));
    let samples = Reports::default();
    window.set_gpu_profiler(Some(Box::new(Profile(samples.clone())))).unwrap();

    let mut scene = GpuScene::new();
    scene.extension_parameters.push([1.0, 0.0, 0.0, 1.0]);
    let material = ExtensionPayload { rect: [0.0, 0.0, 8.0, 16.0], pipeline_id: 17, flags: 0, parameters_ptr: 1 };
    let mesh = ExtensionPayload { rect: [8.0, 0.0, 16.0, 16.0], pipeline_id: 18, flags: EXTENSION_MESH, parameters_ptr: 0 };
    let alpha = QuadPayload { rect: [14.0, 14.0, 16.0, 16.0], color: u32::from_le_bytes([0, 255, 0, 128]), ..QuadPayload::default() };
    scene
        .alloc_page(
            NO_SPATIAL_NODE,
            u32::MAX,
            [0.0, 0.0, 16.0, 16.0],
            &[
                (PrimHeader::new(PrimKind::CustomMaterialOrMesh, 0, NO_SPATIAL_NODE, 0), material.into()),
                (PrimHeader::new(PrimKind::CustomMaterialOrMesh, 0, NO_SPATIAL_NODE, 1), mesh.into()),
                (PrimHeader::new(PrimKind::RoundedQuad, 0, NO_SPATIAL_NODE, 2), alpha.into()),
            ],
        )
        .unwrap();
    window.update_scene(&scene).unwrap();

    let format = vk::Format::R8G8B8A8_SRGB;
    let extent = vk::Extent2D { width: 16, height: 16 };
    let image = Image::new(
        &context.device,
        extent,
        format,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        vk::ImageAspectFlags::COLOR,
    )
    .unwrap();
    let pixels = Buffer::new(&context.device, 16 * 16 * 4, vk::BufferUsageFlags::TRANSFER_DST, true).unwrap();
    let frame = window
        .encode(
            Target { image: image.raw, view: image.view, extent, format, acquire: None, copy: Some(&pixels) },
            FrameParameters::default(),
        )
        .unwrap();
    frame.completion.wait().unwrap();
    let argument_bytes = window.completed_gpu_buffer(argument).unwrap();
    assert_eq!(u32::from_ne_bytes(argument_bytes[..4].try_into().unwrap()), 1);
    assert_eq!(u32::from_ne_bytes(argument_bytes[4..8].try_into().unwrap()), 2);
    // The timeline released the image copy before CPU readback.
    let data = unsafe { pixels.read::<u8>(16 * 16 * 4) };
    let pixel = |x: usize, y: usize| &data[(y * 16 + x) * 4..][..4];
    assert_eq!(pixel(2, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(12, 8), [0, 0, 255, 255]);
    assert!(pixel(15, 15)[1] > 0);

    let reports = samples.lock().unwrap();
    assert_eq!(reports.len(), 1);
    let (index, timing, slab, residency) = reports[0];
    assert_eq!(index, frame.frame_index);
    assert!(timing.motion_ns > 0 && timing.cull_ns > 0 && timing.prepare_ns > 0 && timing.render_ns > 0, "{timing:?}");
    assert_eq!(slab.live_pages, 1);
    assert!(residency.window_bytes > 0);
    drop(reports);
    window.release_gpu_buffer(argument).unwrap();
    assert!(window.completed_gpu_buffer(argument).is_none());
}
