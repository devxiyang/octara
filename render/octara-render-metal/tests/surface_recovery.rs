#![cfg(target_os = "macos")]

use octara_render::{
    GpuScene,
    abi::{PrimHeader, PrimKind, SolidPayload},
};
use octara_render_metal::GpuContext;
use std::sync::Arc;

#[test]
fn renewed_queue_reads_scene_pages_mapped_by_the_previous_context() {
    objc2::rc::autoreleasepool(|_| {
        let old = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").as_deref() != Some("1".as_ref()) => {
                return;
            }
            Err(error) => panic!("{error}"),
        };
        let mut scene = GpuScene::with_segment_allocator(old.page_allocator());
        let rect = [1.0, 1.0, 3.0, 3.0];
        let header = PrimHeader::new(PrimKind::SolidOpaque, 0, 0, 0);
        let payload = SolidPayload { rect, color: 0xff00_00ff, ..SolidPayload::default() };
        scene.alloc_page(0, 0, rect, &[(header, payload.into())]).unwrap();

        let fresh = old.renew_default().unwrap();
        assert_eq!(fresh.submit_backend(), old.submit_backend());
        assert_ne!(fresh.submit_queue_id(), old.submit_queue_id());
        assert!(std::ptr::eq(fresh.device(), old.device()));
        assert!(Arc::ptr_eq(&fresh, &GpuContext::system_default().unwrap()));
        drop(old);

        let output = fresh.capture_picture(&scene, 8, 8, 2.0, 0.0).unwrap();
        assert_eq!(output.pixel(4, 4), Some([255, 0, 0, 255]));
        assert_eq!(output.pixel(0, 0), Some([0, 0, 0, 0]));
    });
}
