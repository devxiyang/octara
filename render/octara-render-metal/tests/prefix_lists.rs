#![cfg(target_os = "macos")]

use objc2_metal::*;
use octara_render::pages::{GpuScene, PrefixList};
use octara_render_metal::{FrameParameters, GpuContext, WindowGpuState};

#[test]
fn changed_list_offsets_publish_after_the_gpu_completes() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, 4, 4, false)
        };
        desc.setUsage(MTLTextureUsage::RenderTarget);
        desc.setStorageMode(MTLStorageMode::Private);
        let target = context.device().newTextureWithDescriptor(&desc).unwrap();
        let mut window = WindowGpuState::new(context.clone()).unwrap();
        let mut scene = GpuScene::new();
        assert!(window.completed_prefix_offsets(0).is_none());

        let mut previous: Option<&[f32]> = None;
        let updates: [(Option<PrefixList>, Option<&[f32]>); 3] = [
            (Some(PrefixList { extents: vec![3.0, 8.0, 1.25], origin: -1.0 }), Some(&[-1.0, 2.0, 10.0, 11.25])),
            (Some(PrefixList { extents: vec![5.0, 4.0, 2.0, 3.5], origin: 2.5 }), Some(&[2.5, 7.5, 11.5, 13.5, 17.0])),
            (None, None),
        ];
        for (input, expected) in updates {
            scene.prefix_lists.clear();
            scene.prefix_lists.extend(input);
            window.update_scene(&scene).unwrap();
            let command = context.queue().commandBuffer().unwrap();
            window.encode(&command, &target, FrameParameters::default()).unwrap();
            assert_eq!(window.completed_prefix_offsets(0), previous);
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
            assert_eq!(window.completed_prefix_offsets(0), expected);
            assert!(window.completed_prefix_offsets(1).is_none());
            previous = expected;
        }
    });
}
