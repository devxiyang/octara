#![cfg(target_os = "macos")]

use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue};
use octara_render::GpuScene;
use octara_render::abi::{PrimHeader, PrimKind, SolidPayload};
use octara_render_metal::{GpuContext, WindowGpuState};
use std::sync::Arc;

fn context() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default() {
        Ok(context) => Some(context),
        Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_some_and(|value| value == "1") => panic!("{error}"),
        Err(error) if error.diagnostic().is_some() => None,
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn two_offscreen_windows_share_the_device_and_capture_scene_pages() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let first = WindowGpuState::new(context.clone()).unwrap();
        let second = WindowGpuState::new(context.clone()).unwrap();
        assert!(Arc::ptr_eq(first.context(), second.context()));

        let mut scene = GpuScene::new();
        let rect = [1.0, 1.0, 3.0, 3.0];
        let header = PrimHeader::new(PrimKind::SolidOpaque, 0, 0, 0);
        let payload = SolidPayload { rect, color: 0xff00_00ff, ..SolidPayload::default() };
        scene.alloc_page(0, 0, rect, &[(header, payload.into())]).unwrap();
        let output = octara_gpu::capture(&scene, 8, 8, 2.0, 0.0).unwrap();
        assert_eq!(output.pixel(4, 4), Some([255, 0, 0, 255]));
        assert_eq!(output.pixel(0, 0), Some([0, 0, 0, 0]));

        let completion = context.queue().commandBuffer().unwrap();
        completion.commit();
        completion.waitUntilCompleted();
        assert_eq!(completion.status(), MTLCommandBufferStatus::Completed);
    });
}
