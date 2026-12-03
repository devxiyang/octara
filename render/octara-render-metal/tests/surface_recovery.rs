#![cfg(any(target_os = "macos", target_os = "ios"))]

use octara_render::frame::{assets::FrameAssets, *};
use octara_render_metal::{GpuContext, MetalFrameSession};

#[test]
fn renewed_queue_accepts_ram_frames_and_rejects_old_mapped_leases() {
    objc2::rc::autoreleasepool(|_| {
        let old = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(old.clone()).unwrap();
        let mut writer = session.mapped_writer([4.0; 2], 1.0).unwrap();
        emit(&mut writer);
        let old_mapped = writer.finish().unwrap();

        let renewed = old.renew_default_frame().unwrap();
        assert_ne!(renewed.submit_queue_id(), old.submit_queue_id());
        let mut new_session = MetalFrameSession::new(renewed).unwrap();
        assert!(new_session.capture_mapped(old_mapped, &FrameAssets::default()).is_err());

        let mut writer = RamFrameWriter::new([4.0; 2], 1.0);
        emit(&mut writer);
        let frame = writer.finish().unwrap();
        let assets = FrameAssets::default();
        let expected = session.capture(frame.view(), &assets).unwrap();
        let actual = new_session.capture(frame.view(), &assets).unwrap();
        assert_eq!(expected.rgba(), actual.rgba());
        assert_eq!(actual.pixel(2, 2), Some([255; 4]));

        let mut writer = new_session.mapped_writer([4.0; 2], 1.0).unwrap();
        emit(&mut writer);
        let mapped = writer.finish().unwrap();
        assert_eq!(new_session.capture_mapped(mapped, &assets).unwrap().rgba(), expected.rgba());
    });
}

fn emit(writer: &mut dyn FrameWriter) {
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 4.0, 4.0],
            CLIP_ROOT,
            0,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Quad(QuadDraw::default()),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
}
