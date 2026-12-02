//! On-device verification of retained pixels across two queued frames.

#![cfg(target_os = "macos")]

use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::{
    capture::PaintSample,
    geometry::{Rect, Size, Vec2},
    identity::NodeId,
    paint::{ChunkRef, FrameScene, Item, Part, Quad, ScrollPlacement},
    theme::{Color, rgb},
};
use octara_render::{OutputColor, RenderOptFlags};
use octara_render_metal::{MetalRenderer, MetalSurfaceId, MetalSurfaceTarget};
use std::time::Duration;

struct Unblock<'a>(&'a ProtocolObject<dyn MTLSharedEvent>);

impl Drop for Unblock<'_> {
    fn drop(&mut self) {
        self.0.setSignaledValue(1);
    }
}

#[test]
fn preserves_scroll_damage_and_the_isolated_layer_while_a_previous_write_is_pending() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().expect("FIFO test queue");
        let mut renderer = MetalRenderer::with_optimizations(device.clone(), RenderOptFlags::ALL).unwrap();
        let id = MetalSurfaceId::default();
        // This descriptor supplies a supported 2D render target with a small fixed extent.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::BGRA8Unorm_sRGB, 96, 64, false)
        };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let first_output = device.newTextureWithDescriptor(&descriptor).unwrap();
        let second_output = device.newTextureWithDescriptor(&descriptor).unwrap();
        let gate = device.newSharedEvent().expect("FIFO test event");
        let unblock = Unblock(&gate);
        let mut list = scene();
        let mut encode = |command: &ProtocolObject<dyn MTLCommandBuffer>, output: &ProtocolObject<dyn MTLTexture>, offset, revision| {
            let sample = Some(PaintSample { revision, sampled_at: Duration::ZERO });
            let target = MetalSurfaceTarget { id: &id, texture: output, color: OutputColor::SrgbOpaque };
            list.scrolls.set(NodeId::default(), Some(ScrollPlacement { offset: Vec2::new(0.0, offset), scrollbars: [None, None] }));
            renderer.encode_surface(command, target, &list, 1.0, sample).unwrap().profile
        };

        let first = queue.commandBuffer().expect("first frame command");
        first.encodeWaitForEvent_value(ProtocolObject::from_ref(&*gate), 1);
        let seeded = encode(&first, &first_output, 0.0, 1);
        assert!(seeded.layer_pixels > 0, "{seeded:?}");
        first.commit();

        let second = queue.commandBuffer().expect("second frame command");
        assert!(matches!(first.status(), MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled));
        let scrolled = encode(&second, &second_output, -3.0, 2);
        assert!(scrolled.partial_raster && (0.0..0.02).contains(&scrolled.damage_area_ratio), "{scrolled:?}");
        assert_eq!(scrolled.layer_pixels, 0, "{scrolled:?}");
        assert!(matches!(first.status(), MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled));

        let buffer = device.newBufferWithLength_options(512, MTLResourceOptions::StorageModeShared).unwrap();
        let blit = second.blitCommandEncoder().expect("FIFO test readback");
        for (origin, offset) in [(MTLOrigin { x: 22, y: 17, z: 0 }, 0), (MTLOrigin { x: 22, y: 20, z: 0 }, 256)] {
            // Both one-pixel copies fit the texture and the two aligned buffer rows.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                    &second_output, 0, 0, origin, MTLSize { width: 1, height: 1, depth: 1 }, &buffer, offset, 256, 0,
                );
            }
        }
        blit.endEncoding();
        second.commit();
        drop(unblock);
        second.waitUntilCompleted();
        assert_eq!(first.status(), MTLCommandBufferStatus::Completed, "{:?}", first.error());
        assert_eq!(second.status(), MTLCommandBufferStatus::Completed, "{:?}", second.error());
        let pixels = [0, 256].map(|offset| {
            // The successful blit initialized the four-byte pixel at this offset.
            unsafe { buffer.contents().cast::<u8>().as_ptr().add(offset).cast::<[u8; 4]>().read() }
        });
        assert_eq!(pixels, [[255, 0, 0, 255], [188, 188, 255, 255]]);
    });
}

fn scene() -> FrameScene {
    let source = NodeId::default();
    let quad = |rect, fill| {
        Item::Quad(Quad {
            source,
            rect,
            radius: [0.0; 4],
            fill: Some(fill),
            gradient: None,
            border: [0.0; 4],
            border_color: Color::TRANSPARENT,
        })
    };
    let parts = [
        Part::item(Item::PushLayer { source, opacity: 0.5 }),
        Part::item(quad(Rect::new(8.0, 8.0, 48.0, 40.0), rgb(0xff0000))),
        Part::item(quad(Rect::new(12.0, 12.0, 40.0, 32.0), rgb(0xff0000))),
        Part::item(Item::PopLayer),
        Part::item(Item::PushClip { source, rect: Rect::new(20.0, 12.0, 5.0, 13.0), radius: [0.0; 4] }),
        Part::Chunk(ChunkRef::new([Part::item(quad(Rect::new(21.0, 19.0, 2.0, 2.0), rgb(0x0000ff)))].into()).attached(1, source)),
        Part::item(Item::PopClip),
    ];
    FrameScene::new(Size::new(96.0, 64.0), Color::WHITE, parts.into())
}
