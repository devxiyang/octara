use std::mem::{align_of, offset_of, size_of};

use octara_core::model::diagnostics::{Severity, codes};
use octara_render::abi::*;
use octara_render::capabilities::{VulkanCapabilities, require_apple7};
use octara_render::extensions::{ShaderBinary, ShaderEntry};

#[test]
fn scene_root_and_primitive_layout_match_the_shader_abi() {
    assert_eq!((size_of::<SceneRootPush>(), align_of::<SceneRootPush>()), (8, 8));
    assert_eq!((size_of::<SceneRoot>(), align_of::<SceneRoot>()), (320, 16));
    assert_eq!(offset_of!(SceneRoot, frame_time_s), 152);
    assert_eq!(offset_of!(SceneRoot, frame_index), 160);
    assert_eq!(offset_of!(SceneRoot, scale_factor), 192);
    assert_eq!(offset_of!(SceneRoot, flags), 240);
    assert_eq!(offset_of!(SceneRoot, code_grid_count), 244);
    assert_eq!(offset_of!(SceneRoot, track_values_ptr), 248);
    assert_eq!(offset_of!(SceneRoot, prefix_lists_ptr), 256);
    assert_eq!(offset_of!(SceneRoot, prefix_list_count), 264);
    assert_eq!(offset_of!(SceneRoot, backdrop_parameters_ptr), 272);
    assert_eq!(offset_of!(SceneRoot, extension_parameters_ptr), 280);
    assert_eq!(offset_of!(SceneRoot, spatial_extras_ptr), 288);
    assert_eq!(offset_of!(SceneRoot, primitive_tables_ptr), 296);
    assert_eq!(offset_of!(SceneRoot, track_velocities_ptr), 304);
    assert_eq!((size_of::<PrefixListDesc>(), align_of::<PrefixListDesc>()), (64, 16));
    assert_eq!((size_of::<PrimHeader>(), align_of::<PrimHeader>()), (16, 16));
    assert_eq!((size_of::<PrimPayload>(), align_of::<PrimPayload>()), (32, 16));
    assert_eq!((size_of::<GlyphOutline>(), align_of::<GlyphOutline>()), (32, 16));
    assert_eq!((size_of::<BackdropParameters>(), align_of::<BackdropParameters>()), (32, 16));
    assert_eq!((size_of::<PrimPageDesc>(), align_of::<PrimPageDesc>()), (64, 16));
    assert_eq!((size_of::<WorldSpatial>(), align_of::<WorldSpatial>()), (64, 16));
    assert_eq!((size_of::<GpuFrameFeedback>(), align_of::<GpuFrameFeedback>()), (32, 16));
    assert_eq!(offset_of!(GpuFrameFeedback, indirect_draw_count), 24);
    assert_eq!(offset_of!(SpatialNode, depth), 4);
    assert_eq!(offset_of!(SpatialNode, flags), 6);
    assert_eq!(offset_of!(CodeGridDesc, cells_ptr), 8);
    assert_eq!(offset_of!(GpuMotionTrack, start_time_s), 8);

    let solid = SolidPayload { rect: [1.0, 2.0, 3.0, 4.0], color: 0xff23_4567, ..SolidPayload::default() };
    let packed = PrimPayload::from(solid);
    assert_eq!(packed.words[4], solid.color);
    assert_eq!(packed.words[5], NO_TEXTURE);
    assert_eq!(SolidPayload::from(packed), solid);
}

#[test]
fn abi_version_fingerprints_both_shader_headers_and_validates_extensions() {
    assert_eq!(GPU_SCENE_ABI_VERSION, 0xec79_2b33_5fca_3f8b);
    assert!(ABI_METAL_HEADER.contains("0xec792b335fca3f8bul"));
    assert!(ABI_GLSL_HEADER.contains("uvec2(0x5fca3f8bu, 0xec792b33u)"));
    assert!(ABI_METAL_HEADER.contains("ulong frame_time_s;"));
    assert!(ABI_GLSL_HEADER.contains("uvec2 frame_time_s;"));
    let entry = ShaderEntry { binary: ShaderBinary::Spirv(&[]), entry: "main", scene_abi: GPU_SCENE_ABI_VERSION };
    assert_eq!(entry.validate_abi(), Ok(()));
    assert_ne!(ShaderEntry { scene_abi: 0, ..entry }.validate_abi().unwrap_err().shader, GPU_SCENE_ABI_VERSION);
}

#[test]
fn hardware_floor_uses_the_registered_structured_diagnostic() {
    let code = codes::lookup("UNSUPPORTED_GPU_HARDWARE").unwrap();
    let apple = require_apple7(false).unwrap_err().0;
    assert_eq!(apple.code, code);
    assert_eq!(apple.severity(), Severity::Error);
    assert!(apple.message.contains("Apple7"));
    assert!(require_apple7(true).is_ok());

    let vulkan = VulkanCapabilities::default().validate().unwrap_err().0;
    assert_eq!(vulkan.code, code);
    for feature in ["Vulkan 1.3", "runtimeDescriptorArray", "bufferDeviceAddress", "shaderFloat16", "timelineSemaphore"] {
        assert!(vulkan.message.contains(feature));
    }
}
