use super::*;

#[test]
fn one_device_records_into_independent_output_formats() {
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb};

    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let device = gpu.device().clone();
    let glass = shader_backdrop(
        "
fn octara_backdrop(uv: vec2f, params: vec4f, time: f32, pixel: vec2f, bg: texture_2d<f32>) -> vec4f {
    return vec4f(0.0);
}",
    );
    let color = material(PARAM_MATERIAL);
    let paint = |x| Item::Custom(program_box(Rect::new(x, 0.0, 8.0, 8.0), color.clone(), [0.25, 0.5, 0.75, 1.0]));
    let list = picture([
        paint(0.0),
        Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
        paint(8.0),
        Item::PopLayer,
        Item::Custom(program_box(Rect::new(0.0, 0.0, 8.0, 8.0), glass, [0.0; 4])),
        Item::Quad(solid(Rect::new(16.0, 0.0, 8.0, 8.0), Color::BLACK)),
        Item::Quad(solid(Rect::new(16.0, 0.0, 8.0, 8.0), Color::WHITE.with_alpha(0.5))),
    ]);
    for (format, encoding, group) in [
        (Bgra8UnormSrgb, OutputColor::SrgbOpaque, [99, 137, 165, 128]),
        (Rgba8UnormSrgb, OutputColor::SrgbOpaque, [99, 137, 165, 128]),
        (Rgba8Unorm, OutputColor::SrgbOpaque, [99, 137, 165, 128]),
        (Bgra8Unorm, OutputColor::SrgbStraight, [137, 188, 225, 128]),
        (Rgba8UnormSrgb, OutputColor::SrgbStraight, [137, 188, 225, 128]),
        (Bgra8UnormSrgb, OutputColor::SrgbPremultiplied, [68, 94, 112, 128]),
        (Bgra8UnormSrgb, OutputColor::SrgbOpaque, [99, 137, 165, 128]),
    ] {
        let direct = encoding == OutputColor::SrgbOpaque && format.is_srgb();
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 32, height: 24, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let encoder = device.create_command_encoder(&Default::default());
        let input = FrameInput { list: &list, scale: 1.0, sample: None };
        let output = FrameTarget { texture: &target, color: encoding };
        let (mut frame, profile) = gpu.record(encoder, output, input, FrameProfileRequest::Gpu(Box::new(|_| {}))).unwrap();
        assert_eq!(profile.unwrap().output_pixels, if direct { 0 } else { 32 * 24 });
        assert!(frame.paint_receipts().iter().all(|receipt| receipt.outcome == PaintOutcome::Rendered));
        for (x, offset) in [(4, 0), (12, 4), (20, 8), (28, 12)] {
            frame.encoder().copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x, y: 4, z: 0 }, ..target.as_image_copy() },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: None, rows_per_image: None },
                },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
        }
        let submission = frame.submit();
        buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).unwrap();
        let pixels = buffer.get_mapped_range(..).unwrap();
        let expected = [[137, 188, 225, 255], group, [188, 188, 188, 255], [0; 4]];
        for (&[r, g, b, a], expected) in pixels.as_chunks::<4>().0.iter().zip(expected) {
            let rgba = if format.remove_srgb_suffix() == Bgra8Unorm { [b, g, r, a] } else { [r, g, b, a] };
            close(rgba, expected);
        }
    }
    assert_eq!(gpu.pipelines.formats.len(), 3);
    let capture = gpu.render(&list, 1.0);
    close(capture.pixel(4, 4).unwrap(), [137, 188, 225, 255]);
    close(capture.pixel(12, 4).unwrap(), [137, 188, 225, 128]);
    close(capture.pixel(20, 4).unwrap(), [188, 188, 188, 255]);
    assert_eq!(capture.pixel(28, 4).unwrap(), [0; 4]);
}

#[test]
fn retained_scroll_submits_sparse_offsets_with_shared_atlas_pixels() {
    use octara_model::geometry::Vec2;
    use octara_model::image::Image;
    use octara_model::paint::{ImagePaint, ScrollPlacement, ScrollPlacements};

    let Some(mut gpu) = WgpuRenderer::new() else {
        assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a GPU adapter is required");
        return;
    };
    let source = NodeId::default();
    let rect = Rect::new(3.0, 11.0, 12.0, 8.0);
    let image = Image::rgba(1, 1, [255, 0, 0, 255]);
    let chunks: Arc<[ChunkRef]> = Arc::from([ChunkRef::new(Arc::from([
        Part::item(Item::PushClip { source, rect: Rect::new(2.0, 7.0, 14.0, 12.0), radius: [0.0; 4] }),
        Part::Chunk(
            ChunkRef::new(Arc::from([Part::item(Item::Image(ImagePaint {
                source,
                image: image.sample(),
                rect,
                bounds: rect,
                radius: [0.0; 4],
                opacity: 1.0,
            }))]))
            .attached(91, source)
            .with_scrollbars(Vec2::default()),
        ),
        Part::item(Item::PopClip),
    ]))]);
    let scene = |x, y| {
        let mut scrolls = ScrollPlacements::default();
        scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(x, y), scrollbars: [None, None] }));
        FrameScene::from_chunks(PICTURE_SIZE, Color::TRANSPARENT, chunks.clone(), scrolls)
    };
    let first_list = scene(0.0, 0.0);
    let scrolled_list = scene(0.25, -5.6);
    let discarded = gpu.record_capture(&first_list, 1.0, None).unwrap();
    drop(discarded);
    assert!(gpu.prepared.is_none());

    let mut first = gpu.record_capture(&first_list, 1.0, None).unwrap().submit().unwrap();
    let mut second = gpu.record_capture(&scrolled_list, 1.0, None).unwrap().submit().unwrap();
    assert!(first.upload_bytes() > 2 * size_of::<crate::CompositorSlot>() as u64);
    assert_eq!(second.upload_bytes(), size_of::<crate::CompositorSlot>() as u64);
    gpu.device().poll(wgpu::PollType::Wait { submission_index: Some(second.submission().clone()), timeout: None }).unwrap();
    let first = first.take_mapped().unwrap().unwrap().finish().unwrap().picture;
    let second = second.take_mapped().unwrap().unwrap().finish().unwrap().picture;
    for x in [4, 10] {
        assert_eq!(first.pixel(x, 8), Some([0; 4]));
        assert_eq!(second.pixel(x, 8), Some([255, 0, 0, 255]));
        assert_eq!(second.pixel(x, 6), Some([0; 4]));
        assert_eq!(first.pixel(x, 16), Some([255, 0, 0, 255]));
        assert_eq!(second.pixel(x, 16), Some([0; 4]));
    }

    gpu.set_target_generation(1);
    assert!(gpu.prepared.is_none());
    let target = device_target(gpu.device(), wgpu::TextureUsages::COPY_SRC);
    let (first, profile) = profile_frame(&mut gpu, &target, &first_list, 1.0, 1);
    assert!(!profile.retained_prepare && profile.instance_upload_bytes > 0);
    first.submit();
    let (abandoned, profile) = profile_frame(&mut gpu, &target, &scrolled_list, 1.0, 2);
    assert!(profile.retained_prepare);
    assert_eq!(
        (profile.instance_upload_bytes, profile.spatial_upload_bytes, profile.atlas_upload_bytes),
        (0, size_of::<crate::CompositorSlot>() as u64, 0)
    );
    drop(abandoned);
    // A discarded recording cannot publish its new offsets as submitted data.
    let (next, profile) = profile_frame(&mut gpu, &target, &scrolled_list, 1.0, 3);
    assert!(!profile.retained_prepare && profile.instance_upload_bytes > 0);
    next.submit();
}

#[test]
fn retained_scroll_inherits_an_enclosing_translation() {
    use octara_model::geometry::Vec2;
    use octara_model::paint::{ScrollPlacement, ScrollPlacements};

    let Some(mut gpu) = WgpuRenderer::new() else {
        assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a GPU adapter is required");
        return;
    };
    let source = NodeId::default();
    let content = ChunkRef::new(Arc::from([Part::item(Item::Quad(solid(Rect::new(1.0, 8.0, 4.0, 4.0), Color::WHITE)))]))
        .attached(9, source)
        .with_scrollbars(Vec2::default());
    let chunks: Arc<[ChunkRef]> = Arc::from([ChunkRef::new(Arc::from([Part::Chunk(content)])).translated(7, Vec2::new(8.0, 0.0))]);
    let scene = |y| {
        let mut scrolls = ScrollPlacements::default();
        scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(0.0, y), scrollbars: [None, None] }));
        FrameScene::from_chunks(PICTURE_SIZE, Color::TRANSPARENT, chunks.clone(), scrolls)
    };
    let first = scene(0.0);
    let second = scene(-4.0);
    let first = gpu.render(&first, 1.0);
    assert_eq!(first.pixel(10, 9), Some([255; 4]));
    assert_eq!(first.pixel(2, 9), Some([0; 4]));
    let second = gpu.record_capture(&second, 1.0, None).unwrap().submit().unwrap();
    assert_eq!(second.upload_bytes(), size_of::<crate::CompositorSlot>() as u64);
}

#[test]
fn profiled_frames_measure_recorded_work_and_read_back_asynchronously() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let Ok(adapter) = crate::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let features = adapter.features() & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
    let Ok((device, queue)) =
        crate::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: features, ..Default::default() }))
    else {
        eprintln!("no GPU device: skipped");
        return;
    };
    let mut gpu = WgpuRenderer::with_device(device.clone(), queue);
    let timestamps_supported = features.contains(wgpu::Features::TIMESTAMP_QUERY);
    if timestamps_supported {
        let mut held: Vec<_> = (0..3).map(|_| gpu.timestamps.begin(&device, &gpu.queue).unwrap()).collect();
        assert!(gpu.timestamps.begin(&device, &gpu.queue).is_none());
        drop(held.pop());
        assert!(gpu.timestamps.begin(&device, &gpu.queue).is_some());
        drop(held);
    }
    let target = device_target(&device, wgpu::TextureUsages::COPY_SRC);
    let quad = |x, y| Item::Quad(solid(Rect::new(x, y, 4.0, 4.0), Color::WHITE));
    let material = material(PARAM_MATERIAL);
    let render = |frame: &mut WgpuPass<'_>, name| {
        drop(frame.begin_render_pass(
            name,
            &wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: frame.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            },
        ));
    };
    let canvas_program = gpu_pass(CustomPassMode::Volatile, move |frame| {
        let device = frame.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        {
            let mut pass = frame.begin_compute_pass("test_compute", &Default::default());
            pass.set_pipeline(&pipeline);
            pass.dispatch_workgroups(1, 1, 1);
        }
        render(frame, "test_render");
    });
    let failing_canvas = gpu_pass(CustomPassMode::Volatile, move |frame| {
        let device = frame.device;
        let source = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        render(frame, "test_discarded");
        frame.encoder.clear_buffer(&source, 0, None);
    });
    let backdrop = shader_backdrop(COPY_BACKDROP);
    let material_box = |x| Item::Custom(program_box(Rect::new(x, 6.0, 4.0, 4.0), material.clone(), [1.0; 4]));
    let effect = program_box(Rect::new(3.0, 4.0, 8.0, 8.0), backdrop, [0.0; 4]);
    let dl = picture([
        quad(0.0, 0.0),
        Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
        quad(10.0, 0.0),
        Item::PopLayer,
        material_box(0.0),
        material_box(5.0),
        Item::Custom(program_box(Rect::new(2.0, 2.0, 4.0, 4.0), canvas_program, [0.0; 4])),
        Item::Custom(effect.clone()),
        quad(0.0, 0.0),
        Item::Custom(program_box(Rect::new(2.0, 2.0, 4.0, 4.0), failing_canvas, [0.0; 4])),
    ]);
    let encoder = || device.create_command_encoder(&Default::default());
    let input = FrameInput { list: &dl, scale: 1.0, sample: None };
    let (discard, _) = gpu
        .record(
            encoder(),
            linear_target(&target),
            input,
            FrameProfileRequest::Gpu(Box::new(|_| panic!("discarded frame reported a GPU sample"))),
        )
        .unwrap();
    drop(discard);
    assert!(!gpu.profile_pending());

    let (send, receive) = std::sync::mpsc::channel();
    let (frame, profile) = gpu
        .record(encoder(), linear_target(&target), input, FrameProfileRequest::Gpu(Box::new(move |sample| send.send(sample).unwrap())))
        .unwrap();
    let profile = profile.expect("a profiled frame");
    assert_eq!((profile.draw_batches, profile.material_batches, profile.render_passes), (7, 1, 5));
    assert_eq!((profile.layer_pixels, profile.canvas_pixels, profile.backdrop_copy_pixels), (768, 80, 64));
    assert_eq!(profile.retained_backdrops, 0);
    assert_eq!(profile.gpu_sampled, timestamps_supported);
    let (_, pending) = frame.submit_for_presentation();
    gpu.accept_presentation(pending);
    let deadline = Instant::now() + Duration::from_secs(5);
    while gpu.poll_profile() {
        assert!(Instant::now() < deadline, "timestamp mapping did not complete");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    if profile.gpu_sampled {
        let sample = receive.try_recv().expect("submitted frame reported GPU timings");
        eprintln!("{:?} GPU timings: {sample:?}", adapter.get_info().backend);
        let kinds: Vec<_> = sample.passes.iter().map(|pass| pass.kind).collect();
        let measured_span = sample.measured_pass_span.expect("reported passes have a measured interval");
        assert!(sample.passes.iter().all(|pass| pass.duration <= measured_span));
        assert_eq!(kinds.iter().filter(|&&kind| kind == GpuPassKind::Ui).count(), 4);
        assert!(kinds.contains(&GpuPassKind::Layer));
        if features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS) {
            assert_eq!(
                kinds,
                [
                    GpuPassKind::Canvas,
                    GpuPassKind::Author("test_compute"),
                    GpuPassKind::Author("test_render"),
                    GpuPassKind::Layer,
                    GpuPassKind::Ui, // Opaque cores of the prefix.
                    GpuPassKind::Ui,
                    GpuPassKind::BackdropCopy,
                    GpuPassKind::Backdrop,
                    GpuPassKind::Ui, // Backdrop composite.
                    GpuPassKind::Ui  // Opaque cores of the next segment.
                ]
            );
            assert!(sample.span.is_some());
        } else {
            assert_eq!(
                kinds,
                [
                    GpuPassKind::CanvasClear,
                    GpuPassKind::Author("test_compute"),
                    GpuPassKind::Author("test_render"),
                    GpuPassKind::Layer,
                    GpuPassKind::Ui, // Opaque cores of the prefix.
                    GpuPassKind::Ui,
                    GpuPassKind::Backdrop,
                    GpuPassKind::Ui, // Backdrop composite.
                    GpuPassKind::Ui  // Opaque cores of the next segment.
                ]
            );
            assert!(sample.span.is_none());
        }
        assert!(!sample.truncated);
    } else {
        assert!(receive.try_recv().is_err());
    }

    let exit = picture([Item::Custom(CustomPaint { exiting: true, ..effect })]);
    let input = FrameInput { list: &exit, scale: 1.0, sample: None };
    let (frame, profile) = gpu.record(encoder(), linear_target(&target), input, FrameProfileRequest::Gpu(Box::new(|_| {}))).unwrap();
    let profile = profile.expect("a profiled frame");
    assert_eq!((profile.retained_backdrops, profile.backdrop_copy_pixels, profile.canvas_pixels), (1, 0, 0));
    drop(frame);
    assert!(!gpu.profile_pending());
}

#[test]
fn metal_profiles_share_following_work_and_flush_when_idle() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let Ok(adapter) = crate::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    if adapter.get_info().backend != wgpu::Backend::Metal || !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        return;
    }
    let (device, queue) = crate::block_on(
        adapter.request_device(&wgpu::DeviceDescriptor { required_features: wgpu::Features::TIMESTAMP_QUERY, ..Default::default() }),
    )
    .unwrap();
    let mut gpu = WgpuRenderer::with_device(device.clone(), queue);
    let target = device_target(&device, wgpu::TextureUsages::empty());
    let list = picture([Item::Quad(solid(Rect::new(2.0, 2.0, 8.0, 8.0), Color::WHITE))]);
    let wait = |submission_index| {
        device.poll(wgpu::PollType::Wait { submission_index, timeout: Some(Duration::from_secs(2)) }).unwrap();
    };
    let profile = |gpu: &mut WgpuRenderer| {
        let (send, receive) = mpsc::channel();
        let encoder = device.create_command_encoder(&Default::default());
        let input = FrameInput { list: &list, scale: 1.0, sample: None };
        let (frame, profile) = gpu
            .record(encoder, linear_target(&target), input, FrameProfileRequest::Gpu(Box::new(move |sample| send.send(sample).unwrap())))
            .unwrap();
        assert!(profile.unwrap().gpu_sampled);
        wait(Some(frame.submit()));
        assert!(gpu.profile_resolves_ready());
        assert!(!gpu.profile_needs_poll());
        receive
    };

    let first = profile(&mut gpu);
    assert!(first.try_recv().is_err());
    let green = picture([Item::Quad(solid(Rect::new(2.0, 2.0, 8.0, 8.0), rgb(0x00ff00)))]);
    let mut capture = gpu.record_capture(&green, 1.0, None).unwrap().submit().unwrap();
    assert!(!gpu.profile_resolves_ready());
    wait(Some(capture.submission().clone()));
    let captured = capture.take_mapped().unwrap().unwrap().finish().unwrap();
    assert_eq!(captured.picture.pixel(4, 4).unwrap(), [0, 255, 0, 255]);
    assert_eq!(first.try_recv().expect("the following capture carried the resolve").passes[0].kind, GpuPassKind::Ui);

    let idle = profile(&mut gpu);
    assert_eq!(gpu.flush_profile_resolves().unwrap(), 1);
    assert_eq!(gpu.flush_profile_resolves().unwrap(), 0);
    wait(None);
    assert_eq!(idle.try_recv().expect("the idle flush delivered the sample").passes[0].kind, GpuPassKind::Ui);

    let rejected = profile(&mut gpu);
    let (commands, error) = custom::with_error_scopes(&device, || {
        let mut encoder = device.create_command_encoder(&Default::default());
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        encoder.clear_buffer(&buffer, 0, None);
        encoder.finish()
    });
    assert!(error.is_some());
    assert!(gpu.submit_commands([commands]).is_err());
    wait(None);
    assert!(matches!(rejected.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    assert!(!gpu.profile_pending());
}

#[test]
fn offscreen_readbacks_keep_their_own_pixels_and_receipts() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let paint = program_box(Rect::new(0.0, 0.0, 4.0, 4.0), PaintProgram::new(()), [0.0; 4]);
    let source = paint.fallback.source;
    let red = FrameScene { background: rgb(0xff0000), ..picture([Item::Custom(paint)]) };
    let blue = FrameScene { background: rgb(0x0000ff), ..picture([]) };
    let mut first = gpu.record_capture(&red, 1.0, None).unwrap().submit().unwrap();
    let mut second = gpu.record_capture(&blue, 2.0, None).unwrap().submit().unwrap();

    gpu.device().poll(wgpu::PollType::Wait { submission_index: Some(second.submission().clone()), timeout: None }).unwrap();
    let blue = second.take_mapped().expect("second buffer mapped").unwrap().finish().unwrap();
    assert_eq!((blue.picture.width(), blue.picture.height()), (64, 48));
    assert_eq!(blue.picture.pixel(63, 47).unwrap(), [0, 0, 255, 255]);
    assert!(blue.effects.is_empty());
    let red = first.take_mapped().expect("first buffer mapped").unwrap().finish().unwrap();
    assert_eq!((red.picture.width(), red.picture.height()), (32, 24));
    assert_eq!(red.picture.pixel(31, 23).unwrap(), [255, 0, 0, 255]);
    assert_eq!(red.effects, [PaintReceipt { source, outcome: PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram } }]);
    assert!(first.take_mapped().is_none());
    assert!(second.take_mapped().is_none());
}
