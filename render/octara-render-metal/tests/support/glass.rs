use super::*;

use octara_model::backdrop::BackdropFilter;

fn box_paint(rect: Rect, color: Color) -> Item {
    Item::Quad(fixtures::quad(rect, 0.0, color))
}

fn glass(rect: Rect, radius: f32, filter: BackdropFilter) -> Item {
    Item::Custom(CustomPaint {
        fallback: fixtures::quad(rect, radius, Color::TRANSPARENT),
        program: filter.into(),
        mount: PaintMount::default(),
        exiting: false,
        input: Default::default(),
        opacity: 1.0,
    })
}

#[test]
fn glass_pixel_reads_the_prefix_in_one_ui_pass() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let rect = Rect::new(4.0, 4.0, 78.0, 58.0);
        let red = Color::new([1.0, 0.0, 0.0, 1.0]);
        let blue = Color::new([0.0, 0.0, 1.0, 1.0]);
        let list = fixtures::list(
            (88.0, 68.0),
            red,
            [
                box_paint(Rect::new(48.0, 0.0, 40.0, 68.0), Color::WHITE),
                glass(rect, 9.0, BackdropFilter { saturation: 0.0, ..BackdropFilter::new(0.0) }),
                box_paint(Rect::new(26.0, 8.0, 10.0, 10.0), blue),
                box_paint(Rect::new(27.0, 24.0, 20.0, 20.0), blue.multiply_alpha(0.5)),
            ],
        );
        let (picture, frame) = metal.capture(&list, 1.0, None);
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(frame.profile.backdrop_filter_passes, 0);
        assert_eq!(frame.profile.backdrop_copy_pixels, 0);
        assert_eq!(frame.profile.render_passes, 2, "{:?}", frame.profile);
        for x in [12, 30, 31, 32, 33, 40] {
            assert_eq!(picture.pixel(x, 49), Some([127, 127, 127, 255]));
        }
        assert_eq!(picture.pixel(4, 4), Some([255, 0, 0, 255]));
        assert_eq!(picture.pixel(52, 32), Some([255; 4]));
        assert_eq!(picture.pixel(31, 11), Some([0, 0, 255, 255]));
        assert_eq!(picture.pixel(31, 31), Some([92, 92, 204, 255]));

        // The BGRA8 sRGB target must supply the same linear backdrop color.
        let (bytes, srgb) = raw_target(&mut metal, &list, MTLPixelFormat::BGRA8Unorm_sRGB, OutputColor::SrgbOpaque, 4);
        assert_eq!(srgb.profile.render_passes, 1, "{:?}", srgb.profile);
        let index = (49 * 88 + 31) * 4;
        assert_eq!(&bytes[index..index + 4], &[127, 127, 127, 255]);
    });
}

#[test]
fn glass_blur_crosses_tiles_and_damage_replays_its_painter_prefix() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let source = NodeId::default();
        let effect = glass(Rect::new(8.0, 23.0, 104.0, 39.0), 7.0, BackdropFilter::new(16.0));
        let second = glass(Rect::new(20.0, 48.0, 86.0, 24.0), 4.0, BackdropFilter::new(6.0));
        let make = |near, far| {
            fixtures::list(
                (190.0, 116.0),
                Color::BLACK,
                [
                    box_paint(Rect::new(64.0, 0.0, 126.0, 116.0), Color::WHITE),
                    box_paint(Rect::new(26.0, 17.0, 6.0, 4.0), near),
                    Item::PushClip { source, rect: Rect::new(3.0, 19.0, 122.0, 66.0), radius: [4.0; 4] },
                    effect.clone(),
                    box_paint(Rect::new(47.0, 32.0, 4.0, 29.0), Color::new([1.0, 0.0, 0.0, 0.75])),
                    second.clone(),
                    Item::PopClip,
                    box_paint(Rect::new(50.0, 27.0, 6.0, 29.0), Color::new([0.0, 1.0, 0.0, 0.5])),
                    box_paint(Rect::new(174.0, 100.0, 4.0, 4.0), far),
                ],
            )
        };
        let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::ZERO });
        let (initial, first) = metal.capture(&make(Color::BLACK, Color::BLACK), 1.0, sample(1));
        assert_eq!(first.profile.backdrop_filter_passes, 4);
        assert_eq!(first.profile.backdrop_copy_pixels, 0);
        assert!(first.profile.backdrop_filter_pixels < 190 * 116);
        let left = initial.pixel(63, 42).unwrap()[0];
        let right = initial.pixel(64, 42).unwrap()[0];
        assert!(left > 95 && right < 220 && left.abs_diff(right) < 30, "{left}, {right}");
        assert_eq!(initial.pixel(63, 14), Some([0, 0, 0, 255]));
        assert_eq!(initial.pixel(64, 14), Some([255; 4]));

        let updated = make(Color::WHITE, Color::BLACK);
        let (partial, frame) = metal.capture(&updated, 1.0, sample(2));
        assert!(frame.profile.partial_raster, "{:?}", frame.profile);
        assert!(frame.profile.backdrop_copy_pixels > 24, "{:?}", frame.profile);
        assert_ne!(partial.pixel(27, 25), initial.pixel(27, 25));
        let mut fresh = Metal::new().unwrap();
        exact(&fresh.capture(&updated, 1.0, None).0, &partial);

        let distant = make(Color::WHITE, Color::WHITE);
        let (partial, frame) = metal.capture(&distant, 1.0, sample(3));
        assert!(frame.profile.partial_raster, "{:?}", frame.profile);
        assert_eq!(frame.profile.backdrop_filter_passes, 0, "{:?}", frame.profile);
        assert_eq!(frame.profile.backdrop_copy_pixels, 0);
        exact(&fresh.capture(&distant, 1.0, None).0, &partial);
    });
}

#[test]
fn fused_blur_matches_the_materialized_pipeline_bit_for_bit() {
    autoreleasepool(|_| {
        let Some(mut fused) = Metal::new() else { return };
        let mut reference = Metal::new().unwrap();
        reference.renderer.use_reference_backdrops();
        for radius in [2.0, 6.0, 16.0, 48.0] {
            let filter = BackdropFilter { chromatic: 0.0, ..BackdropFilter::liquid_glass(radius) };
            let scene = fixtures::list(
                (124.0, 108.0),
                Color::new([0.23, 0.18, 0.72, 0.9]),
                [
                    box_paint(Rect::new(62.0, 5.0, 42.0, 80.0), Color::new([0.09, 0.89, 0.4, 0.6])),
                    box_paint(Rect::new(22.0, 44.0, 76.0, 28.0), Color::new([0.99, 0.39, 0.12, 0.8])),
                    glass(Rect::new(17.25, 22.5, 79.5, 64.0), 10.0, filter),
                ],
            );
            let read = |metal| raw_target(metal, &scene, MTLPixelFormat::RGBA16Float, OutputColor::DisplayP3Extended, 8);
            let (actual, actual_frame) = read(&mut fused);
            let (expected, expected_frame) = read(&mut reference);
            let mismatched = actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0).enumerate().filter(|(_, (a, b))| a != b);
            let examples: Vec<_> =
                mismatched.clone().take(8).map(|(i, (a, b))| (i, u16::from_le_bytes(*a), u16::from_le_bytes(*b))).collect();
            assert_eq!(mismatched.count(), 0, "blur radius {radius}, channel mismatch (index, actual, expected): {examples:?}");
            assert_eq!(actual_frame.profile.backdrop_filter_passes + 1, expected_frame.profile.backdrop_filter_passes);
            assert!(actual_frame.profile.backdrop_filter_pixels < expected_frame.profile.backdrop_filter_pixels);
        }
    });
}

#[test]
fn glass_underlay_scroll_reuses_geometry_with_a_fixed_header() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let source = NodeId::default();
        let parts = Arc::from([
            Part::Chunk(
                ChunkRef::new(Arc::from([Part::item(box_paint(Rect::new(4.0, 45.0, 120.0, 40.0), Color::WHITE))])).attached(19, source),
            ),
            Part::item(glass(Rect::new(1.0, 3.0, 125.0, 61.0), 12.0, BackdropFilter::liquid_glass(12.0))),
        ]);
        let chunks: Arc<[ChunkRef]> = Arc::from([ChunkRef::new(parts)]);
        let make = |y| {
            let mut scrolls = ScrollPlacements::default();
            scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(0.0, y), scrollbars: [None, None] }));
            FrameScene::from_chunks(Size::new(128.0, 128.0), Color::BLACK, chunks.clone(), scrolls)
        };
        let first = metal.capture(&make(0.0), 1.0, None).0;
        let scrolled = make(-20.0);
        let (second, frame) = metal.capture(&scrolled, 1.0, None);
        assert!(frame.profile.retained_prepare, "{:?}", frame.profile);
        assert_eq!(frame.profile.instance_upload_bytes, 0);
        assert_eq!(frame.profile.spatial_upload_bytes, 128);
        assert_ne!(first.pixel(40, 34), second.pixel(40, 34));
        assert_eq!(first.pixel(1, 3), second.pixel(1, 3));
        let mut fresh = Metal::new().unwrap();
        exact(&fresh.capture(&scrolled, 1.0, None).0, &second);
    });
}

#[test]
fn glass_small_radius_and_distant_damage_inside_an_opacity_layer() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let source = NodeId::default();
        let effect = glass(Rect::new(8.0, 8.0, 60.0, 44.0), 0.0, BackdropFilter::new(0.5));
        let make = |far| {
            fixtures::list(
                (180.0, 90.0),
                Color::BLACK,
                [
                    Item::PushLayer { source, opacity: 0.7 },
                    box_paint(Rect::new(0.0, 0.0, 180.0, 90.0), Color::BLACK),
                    box_paint(Rect::new(32.0, 0.0, 58.0, 70.0), Color::WHITE),
                    effect.clone(),
                    box_paint(Rect::new(151.0, 71.0, 3.0, 3.0), far),
                    Item::PopLayer,
                ],
            )
        };
        let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::ZERO });
        let (first, frame) = metal.capture(&make(Color::BLACK), 1.0, sample(1));
        assert_eq!(frame.profile.backdrop_filter_passes, 1);
        assert_eq!(first.pixel(31, 3), Some([0, 0, 0, 255]));
        assert!(first.pixel(31, 26).unwrap()[0] > 0);
        let distant = make(Color::WHITE);
        let (partial, frame) = metal.capture(&distant, 1.0, sample(2));
        assert!(frame.profile.partial_raster);
        assert_eq!(frame.profile.backdrop_filter_passes, 0);
        let mut fresh = Metal::new().unwrap();
        exact(&fresh.capture(&distant, 1.0, None).0, &partial);
    });
}

#[test]
fn glass_replays_once_when_two_distant_strips_change() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let effect = glass(Rect::new(6.0, 8.0, 50.0, 42.0), 3.0, BackdropFilter::new(6.0));
        let scene = |color| {
            fixtures::list(
                (210.0, 100.0),
                Color::BLACK,
                [box_paint(Rect::new(14.0, 16.0, 8.0, 9.0), color), effect.clone(), box_paint(Rect::new(190.0, 82.0, 8.0, 9.0), color)],
            )
        };
        let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::ZERO });
        metal.capture(&scene(Color::WHITE), 1.0, sample(1));
        let changed = scene(Color::BLACK);
        let (partial, frame) = metal.capture(&changed, 1.0, sample(2));
        assert!(frame.profile.partial_raster && frame.profile.damage_area_ratio < 0.1, "{:?}", frame.profile);
        assert!(frame.profile.backdrop_filter_passes > 0, "{:?}", frame.profile);
        let mut fresh = Metal::new().unwrap();
        exact(&fresh.capture(&changed, 1.0, None).0, &partial);
    });
}

#[test]
fn glass_p3_resolve_preserves_premultiplied_edr_headroom() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let rect = Rect::new(0.0, 0.0, 3.0, 2.0);
        let list = fixtures::list(
            (3.0, 2.0),
            Color::TRANSPARENT,
            [
                Item::Custom(CustomPaint {
                    fallback: fixtures::quad(rect, 0.0, Color::TRANSPARENT),
                    program: super::material_program(),
                    mount: PaintMount::default(),
                    exiting: false,
                    input: [3.0, 0.25, 1.0, 0.5].into(),
                    opacity: 1.0,
                }),
                glass(rect, 0.0, BackdropFilter::new(0.0)),
            ],
        );
        let (pixels, frame) = raw_target(&mut metal, &list, MTLPixelFormat::RGBA16Float, OutputColor::DisplayP3Extended, 8);
        assert_eq!(frame.profile.render_passes, 2);
        let pixel = pixels[0..8].as_chunks::<2>().0.iter().map(|bytes| half_value(u16::from_le_bytes(*bytes))).collect::<Vec<_>>();
        let expected = [
            0.8224621 * 1.5 + 0.177_538 * 0.125,
            0.0331941 * 1.5 + 0.9668058 * 0.125,
            0.0170827 * 1.5 + 0.0723974 * 0.125 + 0.9105199 * 0.5,
            0.5,
        ];
        assert!(pixel[0] > 1.0);
        for (actual, expected) in pixel.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
        }
    });
}

fn half_value(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = f32::from(bits & 0x3ff) / 1024.0;
    sign * (1.0 + fraction) * 2.0f32.powi(exponent - 15)
}

#[test]
fn srgb_glass_keeps_a_four_byte_root_and_small_edits_skip_shader_resolve() {
    autoreleasepool(|_| {
        let effect = glass(Rect::new(14.0, 16.0, 48.0, 40.0), 4.0, BackdropFilter::new(12.0));
        let make = |caret| {
            fixtures::list(
                (2560.0, 1600.0),
                Color::new([0.04, 0.08, 0.12, 0.5]),
                [
                    box_paint(Rect::new(30.0, 15.0, 40.0, 60.0), Color::WHITE),
                    effect.clone(),
                    box_paint(Rect::new(201.0, 86.0, 2.0, 16.0), caret),
                ],
            )
        };
        for color in [OutputColor::SrgbOpaque, OutputColor::SrgbPremultiplied] {
            let Some(mut metal) = Metal::new() else { return };
            let capture = |metal: &mut Metal, list: &FrameScene, revision: Option<u64>| {
                let sample = revision.map(|revision| PaintSample { revision, sampled_at: Duration::ZERO });
                raw_target_sampled(metal, list, MTLPixelFormat::BGRA8Unorm_sRGB, color, 4, sample)
            };
            let (_, first) = capture(&mut metal, &make(Color::WHITE), Some(1));
            assert_eq!(first.profile.root_color_bytes_per_pixel, 4);
            assert!(first.profile.backdrop_filter_passes > 0);

            let changed = make(Color::BLACK);
            let (partial, frame) = capture(&mut metal, &changed, Some(2));
            assert!(frame.profile.partial_raster && frame.profile.damage_area_ratio < 0.01, "{:?}", frame.profile);
            assert_eq!(frame.profile.root_color_bytes_per_pixel, 4);
            assert_eq!(frame.profile.output_blits, 1);
            assert_eq!(frame.profile.backdrop_filter_passes, 0);
            if color == OutputColor::SrgbOpaque {
                assert_eq!(frame.profile.output_resolve_pixels, 0);
            } else {
                assert!((1..1000).contains(&frame.profile.output_resolve_pixels), "{:?}", frame.profile);
            }
            assert!(capture(&mut Metal::new().unwrap(), &changed, None).0 == partial, "full {color:?} output differed from partial");
        }
    });
}

fn raw_target(
    metal: &mut Metal,
    list: &FrameScene,
    format: MTLPixelFormat,
    color: OutputColor,
    pixel_size: usize,
) -> (Vec<u8>, MetalEncodedFrame) {
    raw_target_sampled(metal, list, format, color, pixel_size, None)
}

fn raw_target_sampled(
    metal: &mut Metal,
    list: &FrameScene,
    format: MTLPixelFormat,
    color: OutputColor,
    pixel_size: usize,
    sample: Option<PaintSample>,
) -> (Vec<u8>, MetalEncodedFrame) {
    let (width, height) = (list.size.width as usize, list.size.height as usize);
    let descriptor =
        unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, width, height, false) };
    descriptor.setStorageMode(MTLStorageMode::Private);
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    let target = metal.device.newTextureWithDescriptor(&descriptor).unwrap();
    let command = metal.queue.commandBuffer().unwrap();
    let frame = metal.renderer.encode(&command, &target, list, 1.0, color, sample).unwrap();
    let row_bytes = width * pixel_size;
    let pitch = row_bytes.next_multiple_of(256);
    let buffer = metal.device.newBufferWithLength_options(height * pitch, MTLResourceOptions::StorageModeShared).unwrap();
    let blit = command.blitCommandEncoder().unwrap();
    // The padded shared buffer has one row for each row of the source texture.
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            &target, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, MTLSize { width, height, depth: 1 }, &buffer, 0, pitch, 0,
        );
    }
    blit.endEncoding();
    command.commit();
    command.waitUntilCompleted();
    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
    let mut bytes = Vec::with_capacity(row_bytes * height);
    for y in 0..height {
        // The completed blit initialized this row, excluding its pitch padding.
        let row = unsafe { std::slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr().add(y * pitch), row_bytes) };
        bytes.extend_from_slice(row);
    }
    (bytes, frame)
}
