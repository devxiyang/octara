use super::*;

fn retained_color(draws: Arc<AtomicUsize>) -> PaintProgram {
    gpu_pass(CustomPassMode::Retained, move |frame| {
        draws.fetch_add(1, Ordering::Relaxed);
        assert_eq!((frame.rect.x, frame.rect.y, frame.sampled_at), (0.0, 0.0, None));
        let [r, g, b, a] = frame.input.params.map(f64::from);
        if r < 0.0 {
            let copy_source = frame.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("retained canvas validation probe"),
                size: 4,
                usage: wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            frame.encoder.clear_buffer(&copy_source, 0, None);
        } else {
            drop(color_pass(frame.encoder, frame.target, wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), None));
        }
    })
}

#[test]
fn independent_canvas_updates_keep_exact_inputs_and_drop_superseded_recordings() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let draws = Arc::new(AtomicUsize::new(0));
    let program = retained_color(draws.clone());
    let mut first = program_box(Rect::new(0.0, 0.0, 6.0, 6.0), program.clone(), [1.0, 0.0, 0.0, 1.0]);
    let second = program_box(Rect::new(12.0, 3.0, 6.0, 6.0), program.clone(), [0.0, 0.0, 1.0, 1.0]);
    let clipped = program_box(Rect::new(26.0, 3.0, 6.0, 6.0), program, [1.0; 4]);
    let volatile = program_box(Rect::new(3.0, 11.0, 6.0, 6.0), gpu_pass(CustomPassMode::Volatile, |_| {}), [1.0; 4]);
    let source = NodeId::default();
    let list = picture_parts(vec![
        Part::item(Item::PushClip { source, rect: Rect::new(1.0, 1.0, 20.0, 18.0), radius: [0.0; 4] }),
        Part::placed_item(Item::Custom(first.clone()), octara_model::geometry::Vec2::new(3.0, 3.0), 1.0),
        Part::item(Item::Custom(second)),
        Part::item(Item::Custom(clipped)),
        Part::item(Item::Custom(volatile)),
        Part::item(Item::PopClip),
    ]);

    let mut updates = gpu.canvas_updates(&list, 1.0);
    assert!(gpu.prepare_next_canvas(&mut updates, 10, || true).unwrap());
    assert_eq!(draws.load(Ordering::Relaxed), 1);
    assert!(!updates.is_empty());
    assert!(gpu.prepare_next_canvas(&mut updates, 10, || true).unwrap());
    assert!(updates.is_empty(), "only visible retained canvases became independent work");

    let mut reusable = gpu.canvas_updates(&list, 1.0);
    assert!(!gpu.prepare_next_canvas(&mut reusable, 10, || true).unwrap());
    assert_eq!(draws.load(Ordering::Relaxed), 2);

    first.input.params = [0.0, 1.0, 0.0, 1.0];
    first.fallback.rect = Rect::new(3.0, 3.0, 6.0, 6.0);
    let newer = picture([Item::Custom(first)]);
    let mut cancelled = gpu.canvas_updates(&newer, 1.0);
    assert!(!gpu.prepare_next_canvas(&mut cancelled, 20, || false).unwrap());

    let old = gpu.paint_with_receipts(&list, 1.0, None).unwrap();
    assert!(old.effects[..2].iter().all(|receipt| receipt.outcome == PaintOutcome::Retained { revision: Some(10) }));
    close(old.picture.pixel(5, 5).unwrap(), [255, 0, 0, 255]);
    close(old.picture.pixel(14, 5).unwrap(), [0, 0, 255, 255]);
    let new = gpu.paint_with_receipts(&newer, 1.0, None).unwrap();
    assert_eq!(new.effects[0].outcome, PaintOutcome::Rendered);
    close(new.picture.pixel(5, 5).unwrap(), [0, 255, 0, 255]);
}

#[test]
fn retained_canvas_tracks_data_versions_through_discard_and_capture() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let program = gpu_pass(CustomPassMode::Retained, |frame| {
        let color = *frame.input.data::<wgpu::Color>().expect("published canvas color");
        drop(color_pass(frame.encoder, frame.target, wgpu::LoadOp::Clear(color), None));
    });
    let paint = program_box(Rect::new(2.0, 2.0, 8.0, 8.0), program, [0.0; 4]);
    let list = |color| {
        let input = PaintInput::with_data([0.0; 4], Arc::new(color));
        picture([Item::Custom(CustomPaint { input, ..paint.clone() })])
    };
    let old = list(wgpu::Color::RED);
    let discarded = list(wgpu::Color::BLUE);
    let current = list(wgpu::Color::GREEN);
    let target = device_target(gpu.device(), wgpu::TextureUsages::empty());
    profile_frame(&mut gpu, &target, &old, 1.0, 10).0.submit();
    drop(profile_frame(&mut gpu, &target, &discarded, 1.0, 20).0);

    let still_old = gpu.paint_with_receipts(&old, 1.0, None).unwrap();
    assert_eq!(still_old.effects[0].outcome, PaintOutcome::Retained { revision: Some(10) });
    close(still_old.picture.pixel(4, 4).unwrap(), [255, 0, 0, 255]);
    let (recorded, _) = profile_frame(&mut gpu, &target, &current, 1.0, 30);
    assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Rendered, "only the author's data version changed");
    recorded.submit();

    let replay = gpu.paint_with_receipts(&old, 1.0, None).unwrap();
    assert_eq!(replay.effects[0].outcome, PaintOutcome::Rendered);
    assert_eq!(replay.picture, still_old.picture);
    let live = gpu.paint_with_receipts(&current, 1.0, None).unwrap();
    assert_eq!(live.effects[0].outcome, PaintOutcome::Retained { revision: Some(30) });
    close(live.picture.pixel(4, 4).unwrap(), [0, 255, 0, 255]);
}

#[test]
fn retained_canvas_reuses_pixels_through_scroll_clip_and_group_opacity() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let draws = Arc::new(AtomicUsize::new(0));
    let mut paint = program_box(Rect::new(2.0, 3.0, 6.25, 7.25), retained_color(draws.clone()), [1.0, 0.0, 0.0, 1.0]);
    paint.fallback.radius = [0.5; 4];
    let target = device_target(gpu.device(), wgpu::TextureUsages::empty());
    let first = picture([Item::Custom(paint.clone())]);
    let (recorded, profile) = profile_frame(&mut gpu, &target, &first, 1.0, 10);
    assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    assert_eq!((profile.canvas_pixels, profile.retained_canvases, profile.render_passes), (56, 0, 1));
    recorded.submit();

    let source = NodeId::default();
    let moved = picture_parts(vec![
        Part::item(Item::PushClip { source, rect: Rect::new(13.0, 8.0, 6.0, 9.0), radius: [0.0; 4] }),
        Part::item(Item::PushLayer { source, opacity: 0.5 }),
        Part::placed_item(Item::Custom(paint.clone()), octara_model::geometry::Vec2::new(10.0, 5.0), 1.0),
        Part::item(Item::PopLayer),
        Part::item(Item::PopClip),
    ]);
    let hit = PaintOutcome::Retained { revision: Some(10) };
    let (recorded, profile) = profile_frame(&mut gpu, &target, &moved, 1.0, 20);
    assert_eq!(recorded.paint_receipts()[0].outcome, hit);
    assert_eq!((profile.canvas_pixels, profile.retained_canvases, profile.render_passes), (0, 1, 2));
    recorded.submit();
    let capture = gpu.paint_with_receipts(&moved, 1.0, None).unwrap();
    assert_eq!(capture.effects[0].outcome, hit);
    assert_eq!(draws.load(Ordering::Relaxed), 1);
    close(capture.picture.pixel(15, 11).unwrap(), [255, 0, 0, 128]);
    assert_eq!(capture.picture.pixel(12, 11).unwrap(), [0; 4]);
    assert_eq!(capture.picture.pixel(4, 5).unwrap(), [0; 4]);

    let mut variants = vec![];
    paint.fallback.rect.w = 6.5; // The logical box changed while its pixel extent stayed 7×8.
    variants.push((paint.clone(), 1.0));
    paint.fallback.radius = [1.5; 4];
    variants.push((paint.clone(), 1.0));
    variants.push((paint.clone(), 1.05)); // This scale also preserves the pixel extent.
    paint.input.params = [0.0, 1.0, 0.0, 1.0];
    variants.push((paint.clone(), 1.05));
    paint.mount = PaintMount::default();
    variants.push((paint.clone(), 1.05));
    paint.program = retained_color(draws.clone());
    variants.push((paint, 1.05));
    for (index, (paint, scale)) in variants.iter().enumerate() {
        let list = picture([Item::Custom(paint.clone())]);
        let (recorded, profile) = profile_frame(&mut gpu, &target, &list, *scale, 30 + index as u64);
        assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Rendered, "changed input {index}");
        assert_eq!((profile.canvas_pixels, profile.retained_canvases), (56, 0));
        recorded.submit();
    }
    assert_eq!(draws.load(Ordering::Relaxed), 1 + variants.len());
}

#[test]
fn retained_canvas_keeps_submitted_pixels_and_independent_outputs_for_duplicate_mounts() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let draws = Arc::new(AtomicUsize::new(0));
    let paint = program_box(Rect::new(2.0, 2.0, 8.0, 8.0), retained_color(draws.clone()), [1.0, 0.0, 0.0, 1.0]);
    let draw = |x: f32, w: f32, params: [f32; 4]| {
        let mut paint = CustomPaint { input: params.into(), ..paint.clone() };
        paint.fallback.rect.x = x;
        paint.fallback.rect.w = w;
        Item::Custom(paint)
    };
    let red = [1.0, 0.0, 0.0, 1.0];
    let green = [0.0, 1.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let submitted = picture([draw(2.0, 8.0, green)]);
    let device = gpu.device().clone();
    let target = device_target(&device, wgpu::TextureUsages::COPY_SRC);
    for (revision, frame) in [(10, picture([draw(2.0, 8.0, red)])), (20, submitted.clone())] {
        profile_frame(&mut gpu, &target, &frame, 1.0, revision).0.submit();
    }
    let unsubmitted = picture([draw(2.0, 8.0, blue)]);
    let (recorded, _) = profile_frame(&mut gpu, &target, &unsubmitted, 1.0, 30);
    assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    drop(recorded);
    let resized = picture([draw(2.0, 12.0, blue)]);
    let capture = gpu.paint_with_receipts(&resized, 1.0, None).unwrap();
    assert_eq!(capture.effects[0].outcome, PaintOutcome::Rendered);
    close(capture.picture.pixel(11, 4).unwrap(), [0, 0, 255, 255]);
    let (recorded, _) = profile_frame(&mut gpu, &target, &resized, 1.0, 40);
    assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    drop(recorded);

    let failed = picture([draw(2.0, 8.0, [-1.0, 0.0, 0.0, 1.0])]);
    let (recorded, profile) = profile_frame(&mut gpu, &target, &failed, 1.0, 50);
    assert_eq!(recorded.paint_receipts()[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::EncodingFailed });
    assert_eq!((profile.canvas_pixels, profile.retained_canvases), (0, 0));
    recorded.submit();
    let capture = gpu.paint_with_receipts(&submitted, 1.0, None).unwrap();
    assert_eq!(capture.effects[0].outcome, PaintOutcome::Retained { revision: Some(20) });
    close(capture.picture.pixel(4, 4).unwrap(), [0, 255, 0, 255]);
    assert_eq!(draws.load(Ordering::Relaxed), 6);

    // Both author draws precede the target pass. A shared working allocation would render
    // the last color at both positions when the renderer samples them.
    let duplicate = picture([draw(2.0, 8.0, blue), draw(16.0, 8.0, red)]);
    let (mut recorded, profile) = profile_frame(&mut gpu, &target, &duplicate, 1.0, 60);
    assert!(recorded.paint_receipts().iter().all(|receipt| receipt.outcome == PaintOutcome::Rendered));
    assert_eq!((profile.canvas_pixels, profile.retained_canvases), (128, 0));
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for (x, offset) in [(4, 0), (18, 8)] {
        recorded.encoder().copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x, y: 4, z: 0 }, ..target.as_image_copy() },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: None, rows_per_image: None },
            },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
    }
    let submission = recorded.submit();
    readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).unwrap();
    let expected = [[0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0]].map(half_pixel);
    assert_eq!(&*readback.get_mapped_range(..).unwrap(), expected.as_flattened());

    drop(submitted);
    drop(unsubmitted);
    drop(resized);
    drop(failed);
    drop(duplicate);
    drop(paint);
    gpu.render(&picture([]), 1.0);
    assert!(gpu.canvas_cache.is_empty());
}

#[test]
fn canvas_uses_clip_group_opacity_frame_params_and_validation_fallback() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let draws = Arc::new(AtomicUsize::new(0));
    let program = gpu_pass(CustomPassMode::Volatile, {
        let draws = draws.clone();
        move |frame| {
            draws.fetch_add(1, Ordering::Relaxed);
            assert_eq!(frame.size, [(21.0 * frame.scale) as u32; 2]);
            if frame.input.params[3] < 0.0 {
                let copy_source = frame.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("test canvas copy source"),
                    size: 4,
                    usage: wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                frame.encoder.clear_buffer(&copy_source, 0, None);
                return;
            }
            if frame.input.params[3] > 0.0 {
                let [r, g, b, a] = frame.input.params.map(f64::from);
                drop(frame.begin_render_pass(
                    "test_canvas_fill",
                    &wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: frame.target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Store },
                        })],
                        ..Default::default()
                    },
                ));
            }
        }
    });
    let draw = |params: [f32; 4]| {
        let mut dl = picture([
            Item::PushClip { source: NodeId::default(), rect: Rect::new(3.0, 3.0, 16.0, 16.0), radius: [6.0; 4] },
            Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
            Item::Custom(CustomPaint {
                fallback: solid(Rect::new(1.0, 1.0, 21.0, 21.0), rgb(0x00ff00)),
                program: program.clone(),
                input: params.into(),
                opacity: 1.0,
                mount: PaintMount::default(),
                exiting: false,
            }),
            Item::Quad(solid(Rect::new(10.0, 8.0, 4.0, 4.0), Color::BLACK)),
            Item::PopLayer,
            Item::PopClip,
            Item::Quad(solid(Rect::new(14.0, 7.0, 4.0, 6.0), rgb(0x0000ff))),
        ]);
        dl.background = Color::WHITE;
        dl
    };
    for scale in [1, 2] {
        let frame = gpu.render(&draw([0.5, 0.0, 0.0, 0.5]), scale as f32);
        let pixel = |x: u32, y: u32| frame.pixel(x * scale, y * scale).unwrap();
        close(pixel(3, 3), [255; 4]); // Rounded clip corner, inside the canvas's own box.
        close(pixel(8, 10), [255, 225, 225, 255]); // Alpha is applied in linear light.
        close(pixel(11, 10), [188, 188, 188, 255]); // The group's black quad fully covers the canvas.
        close(pixel(15, 10), [0, 0, 255, 255]); // Quad after the layer.
        let empty = gpu.render(&draw([0.0; 4]), scale as f32); // Reuses a cleared allocation.
        close(empty.pixel(8 * scale, 10 * scale).unwrap(), [255; 4]);
    }
    let failed = gpu.render(&draw([0.0, 0.0, 0.0, -1.0]), 2.0);
    close(failed.pixel(16, 20).unwrap(), [188, 255, 188, 255]);
    close(failed.pixel(30, 20).unwrap(), [0, 0, 255, 255]);
    assert_eq!(draws.load(Ordering::Relaxed), 5);
}
