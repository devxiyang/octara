use super::*;

#[test]
fn materials_batch_in_painter_order_with_per_instance_params() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let custom = |rect: Rect, program, params| Item::Custom(program_box(rect, program, params));
    let dl = picture([
        Item::PushClip { source: NodeId::default(), rect: Rect::new(2.0, 2.0, 17.0, 13.0), radius: [5.0; 4] },
        custom(Rect::new(2.0, 2.0, 13.0, 12.0), material(PARAM_MATERIAL), [1.0, 0.0, 0.0, 1.0]),
        custom(Rect::new(8.0, 2.0, 9.0, 13.0), material(PARAM_MATERIAL), [0.0, 1.0, 0.0, 0.5]),
        Item::PopClip,
        Item::Quad(solid(Rect::new(10.0, 6.0, 4.0, 8.0), rgb(0x0000ff))),
        custom(Rect::new(20.0, 2.0, 8.0, 12.0), material(PARAM_MATERIAL), [0.0, 0.5, 1.0, 1.0]),
        custom(Rect::new(20.0, 15.0, 8.0, 6.0), material("invalid WGSL"), [1.0; 4]),
        custom(Rect::new(2.0, 16.0, 8.0, 6.0), PaintProgram::new(()), [1.0; 4]),
    ]);
    let output = TargetInfo { extent: [32, 24], scale: 1.0, max_texture_dimension: 4096, copyable: true, encode_output: false };
    let FramePlan { passes, mut requests, resources, clips, .. } = plan::plan_frame(&dl, output);
    assert!(requests.custom_passes.is_empty() && requests.backdrops.is_empty());
    let bindings =
        crate::block_on(gpu.prepare_resources(&passes, &resources, &mut SceneTextures::default(), WORKING_FORMAT, &mut requests.receipts))
            .unwrap();
    let mut batches = Vec::new();
    plan::DrawScheduler::with_optimizations(false, crate::RenderOptFlags::NONE).schedule_bound_into(
        &passes[0],
        Rect::new(0.0, 0.0, 32.0, 24.0),
        &clips,
        &mut plan::Instances::default(),
        &mut batches,
        None,
        &mut Vec::new(),
        |paint, draw, emit| bindings.draw(&resources, &[], paint, draw, emit),
    );
    let material = material(PARAM_MATERIAL).downcast_ref::<ShaderMaterial>().unwrap().retain();
    assert_eq!(
        batches.into_iter().map(|batch| (batch.instances, batch.draw)).collect::<Vec<_>>(),
        [(0..2, Draw::Material(material.retain())), (2..3, Draw::Quad), (3..4, Draw::Material(material)), (4..6, Draw::Quad),]
    );
    let frame = gpu.render(&dl, 1.0);
    close(frame.pixel(2, 2).unwrap(), [0, 0, 0, 0]); // Rounded ancestor clip.
    close(frame.pixel(6, 8).unwrap(), [255, 0, 0, 255]);
    close(frame.pixel(8, 8).unwrap(), [188, 188, 0, 255]); // Blend in instance order.
    close(frame.pixel(12, 8).unwrap(), [0, 0, 255, 255]); // Ordinary quad covers both materials.
    close(frame.pixel(16, 8).unwrap(), [0, 255, 0, 128]); // Straight-alpha output.
    close(frame.pixel(22, 8).unwrap(), [0, 188, 255, 255]);
    close(frame.pixel(22, 18).unwrap(), [255, 0, 255, 255]); // Failed shader.
    close(frame.pixel(5, 18).unwrap(), [255, 0, 255, 255]); // Unrecognized back end.
}

#[test]
fn shader_material_samples_the_frame_clock_only_when_animated() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a GPU adapter is required");
        return;
    };
    let shader = ShaderMaterial::new(ShaderArtifact::Wgsl(
        "fn octara_material(uv: vec2f, params: vec4f, time: f32) -> vec4f { return vec4f(time, 0.0, 0.0, 1.0); }",
    ));
    let list = picture([
        Item::Custom(program_box(Rect::new(2.0, 2.0, 6.0, 6.0), shader.retain().into(), [0.0; 4])),
        Item::Custom(program_box(Rect::new(12.0, 2.0, 6.0, 6.0), shader.animated().into(), [0.0; 4])),
    ]);
    for (millis, red) in [(250, 137), (500, 188)] {
        let sample = Some(PaintSample { revision: 1, sampled_at: Duration::from_millis(millis) });
        let frame = gpu.paint_with_receipts(&list, 1.0, sample).unwrap();
        close(frame.picture.pixel(5, 5).unwrap(), [0, 0, 0, 255]);
        close(frame.picture.pixel(15, 5).unwrap(), [red, 0, 0, 255]);
        assert!(frame.effects.iter().all(|effect| effect.outcome == PaintOutcome::Rendered));
    }
}

#[test]
fn backdrops_read_the_painter_prefix_and_keep_surrounding_commands_in_order() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let blue = gpu_pass(CustomPassMode::Volatile, |frame| {
        drop(color_pass(frame.encoder, frame.target, wgpu::LoadOp::Clear(wgpu::Color::BLUE), None));
    });
    let transfer = shader_backdrop(
        "
fn octara_backdrop(uv: vec2f, params: vec4f, time: f32, pixel: vec2f, bg: texture_2d<f32>) -> vec4f {
    if any(vec2i(pixel) != vec2i(params.zw)) || any(textureDimensions(bg) != vec2u(14, 12)) {
        return vec4f(0.0);
    }
    return textureLoad(bg, vec2i(params.xy), 0);
}",
    );
    let rect = Rect::new(0.0, 0.0, 14.0, 12.0);
    let dl = picture([
        Item::Custom(program_box(Rect::new(2.0, 2.0, 4.0, 4.0), blue, [0.0; 4])),
        Item::Custom(program_box(rect, transfer.clone(), [3.0, 3.0, 8.0, 7.0])),
        Item::Custom(program_box(rect, transfer, [8.0, 7.0, 10.0, 9.0])),
        Item::Quad(solid(Rect::new(2.0, 2.0, 4.0, 4.0), rgb(0xff0000))),
    ]);
    let device = gpu.device().clone();
    let snapshot = color_texture(&device, "backdrop test readback", wgpu::TextureFormat::Rgba8UnormSrgb, [32, 24]);
    let snapshot_view = snapshot.create_view(&Default::default());
    let blit = resolve::Blit::new(&device, snapshot.format(), OutputColor::SrgbOpaque);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let copy_pixel = |encoder: &mut wgpu::CommandEncoder, x, y, offset| {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x, y, z: 0 }, ..snapshot.as_image_copy() },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: None, rows_per_image: None },
            },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
    };
    let expected = [[0, 255, 0, 255], [255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255]];
    for copyable in [true, false, true] {
        use wgpu::TextureUsages as Usage;
        let usage = if copyable { Usage::TEXTURE_BINDING | Usage::COPY_SRC } else { Usage::TEXTURE_BINDING };
        let texture = device_target(&device, usage);
        let view = texture.create_view(&Default::default());
        let bind = blit.bind(&device, &view);
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(color_pass(&mut encoder, &view, wgpu::LoadOp::Clear(wgpu::Color::GREEN), None));
        // Read the final attachment through sampling, even when it has no COPY_SRC usage.
        blit.encode(&mut encoder, &bind, &snapshot_view, None);
        copy_pixel(&mut encoder, 3, 3, 0);
        let input = FrameInput { list: &dl, scale: 1.0, sample: None };
        let (mut frame, profile) = gpu.record(encoder, linear_target(&texture), input, FrameProfileRequest::Gpu(Box::new(|_| {}))).unwrap();
        let profile = profile.unwrap();
        assert!(frame.paint_receipts().iter().all(|receipt| receipt.outcome == PaintOutcome::Rendered));
        assert_eq!(profile.render_passes, if copyable { 5 } else { 6 });
        assert_eq!(profile.output_pixels, if copyable { 0 } else { 32 * 24 });
        blit.encode(frame.encoder(), &bind, &snapshot_view, None);
        copy_pixel(frame.encoder(), 3, 3, 4);
        copy_pixel(frame.encoder(), 8, 7, 8);
        copy_pixel(frame.encoder(), 10, 9, 12);
        let submission = frame.submit();
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).unwrap();
        assert_eq!(&*readback.get_mapped_range(..).unwrap(), expected.as_flattened(), "copyable target: {copyable}");
        readback.unmap();
    }
}

#[test]
fn backdrop_crops_to_nested_clips_and_the_resized_attachment() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let transfer = shader_backdrop(
        "
fn octara_backdrop(uv: vec2f, params: vec4f, time: f32, pixel: vec2f, bg: texture_2d<f32>) -> vec4f {
    let scale = params.y;
    if any(textureDimensions(bg) != vec2u(vec2f(params.x, 13.0) * scale)) {
        return vec4f(1.0, 0.0, 1.0, 1.0);
    }
    let p = vec2i(pixel);
    let first = p - vec2i(vec2f(8.0, 5.0) * scale);
    let q = select(p, first, all(first >= vec2i(0)));
    if any(q < vec2i(0)) || any(q >= vec2i(i32(3.0 * scale))) {
        return vec4f(0.0);
    }
    return textureLoad(bg, q + vec2i(vec2f(2.0, 4.0) * scale), 0);
}",
    );
    for (width, scale, crop_width) in [(160.0, 1_u32, 15.0), (88.0, 2, 11.0)] {
        let mut dl = picture([
            Item::PushClip { source: NodeId::default(), rect: Rect::new(75.0, 11.0, 18.0, 20.0), radius: [0.0; 4] },
            Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
            Item::Quad(solid(Rect::new(74.0, 9.0, 21.0, 24.0), rgb(0x00ff00))),
            Item::PushClip { source: NodeId::default(), rect: Rect::new(77.0, 10.0, 15.0, 14.0), radius: [4.0; 4] },
            Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
            Item::Quad(solid(Rect::new(79.0, 15.0, 4.0, 4.0), rgb(0xff0000))),
            Item::Custom(program_box(Rect::new(71.25, 7.25, 21.0, 19.0), transfer.clone(), [crop_width, scale as f32, 0.0, 0.0])),
            Item::Quad(solid(Rect::new(79.0, 15.0, 4.0, 4.0), rgb(0x0000ff))),
            Item::PopLayer,
            Item::PopClip,
            Item::PopLayer,
            Item::PopClip,
        ]);
        dl.size = (width, 64.0).into();
        dl.background = Color::WHITE;
        let frame = gpu.render(&dl, scale as f32);
        let pixel = |x, y| frame.pixel(x * scale, y * scale).unwrap();
        close(pixel(74, 15), [255; 4]);
        close(pixel(76, 11), [188, 255, 188, 255]);
        close(pixel(80, 16), [188, 225, 225, 255]);
        close(pixel(86, 17), [225, 225, 188, 255]);
    }
}

#[test]
fn backdrop_exit_replays_only_the_accepted_image_of_its_mount() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let transfer = shader_backdrop(COPY_BACKDROP);
    let broken = shader_backdrop("invalid WGSL");
    let mount = PaintMount::default();
    let replacement = PaintMount::default();
    let effect = |mount: PaintMount, x, exiting, params: [f32; 4]| {
        let program = if params[0] < 0.0 { &broken } else { &transfer };
        Item::Custom(CustomPaint { mount, exiting, ..program_box(Rect::new(x, 2.0, 8.0, 8.0), program.clone(), params) })
    };
    let live = |background, params| {
        let mut dl = picture([effect(mount.clone(), 2.0, false, params)]);
        dl.background = rgb(background);
        dl
    };
    let device = gpu.device().clone();
    let target = device_target(&device, wgpu::TextureUsages::COPY_SRC);
    let encoder = || device.create_command_encoder(&Default::default());
    fn sampled(list: &FrameScene, revision: u64) -> FrameInput<'_> {
        FrameInput { list, scale: 1.0, sample: Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) }) }
    }
    for (background, revision) in [(0xffff00, 10), (0xff0000, 20)] {
        let (frame, _) = gpu
            .record(encoder(), linear_target(&target), sampled(&live(background, [0.0; 4]), revision), FrameProfileRequest::Off)
            .unwrap();
        assert_eq!(frame.paint_receipts()[0].outcome, PaintOutcome::Rendered);
        let (_, pending) = frame.submit_for_presentation();
        gpu.accept_presentation(pending);
    }
    // The deferred frame can use the previous allocation. Subsequent frames must leave
    // those pixels available until the host accepts it.
    let (frame, _) =
        gpu.record(encoder(), linear_target(&target), sampled(&live(0x00ff00, [0.0; 4]), 30), FrameProfileRequest::Off).unwrap();
    assert_eq!(frame.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    let (_, pending) = frame.submit_for_presentation();
    let (frame, _) =
        gpu.record(encoder(), linear_target(&target), sampled(&live(0x0000ff, [0.0; 4]), 31), FrameProfileRequest::Off).unwrap();
    assert_eq!(frame.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    frame.submit();
    drop(gpu.record(encoder(), linear_target(&target), sampled(&live(0xffff00, [0.0; 4]), 32), FrameProfileRequest::Off).unwrap());
    let capture = gpu.render(&live(0x0000ff, [0.0; 4]), 1.0);
    close(capture.pixel(5, 5).unwrap(), [0, 0, 255, 255]);
    let render_only = device_target(&device, wgpu::TextureUsages::empty());
    let (frame, _) =
        gpu.record(encoder(), linear_target(&render_only), sampled(&live(0x000000, [0.0; 4]), 40), FrameProfileRequest::Off).unwrap();
    assert_eq!(frame.paint_receipts()[0].outcome, PaintOutcome::Rendered);
    // An intermediate attachment still needs host acceptance to publish an output.
    frame.submit();
    let failing = FrameScene {
        background: rgb(0x00ff00),
        ..picture([effect(mount.clone(), 2.0, false, [-1.0; 4]), Item::Quad(solid(Rect::new(8.0, 3.0, 1.0, 2.0), rgb(0x0000ff)))])
    };
    let failure = gpu.render(&failing, 1.0);
    close(failure.pixel(5, 5).unwrap(), [255, 0, 255, 255]);
    close(failure.pixel(8, 3).unwrap(), [0, 0, 255, 255]);
    let (frame, _) = gpu.record(encoder(), linear_target(&target), sampled(&failing, 50), FrameProfileRequest::Off).unwrap();
    assert_eq!(frame.paint_receipts()[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::PreparationFailed });
    let (_, failed) = frame.submit_for_presentation();
    gpu.accept_presentation(failed);
    let offscreen = gpu.render(&picture([effect(mount.clone(), 34.0, false, [0.0; 4])]), 1.0);
    close(offscreen.pixel(31, 5).unwrap(), [0; 4]);

    let exiting = picture([
        Item::PushLayer { source: NodeId::default(), opacity: 0.5 },
        effect(mount.clone(), 2.0, true, [0.0; 4]),
        effect(replacement, 13.0, true, [0.0; 4]),
        Item::PopLayer,
    ]);
    let exit = gpu.paint_with_receipts(&exiting, 1.0, Some(PaintSample { revision: 60, sampled_at: Duration::from_millis(60) })).unwrap();
    close(exit.picture.pixel(5, 5).unwrap(), [255, 0, 0, 128]);
    close(exit.picture.pixel(16, 5).unwrap(), [255, 0, 255, 128]);
    assert_eq!(exit.effects[0].outcome, PaintOutcome::Retained { revision: Some(20) });
    assert_eq!(exit.effects[1].outcome, PaintOutcome::Fallback { reason: PaintFallback::HistoryUnavailable });
    gpu.accept_presentation(pending);
    let exit = gpu.paint_with_receipts(&exiting, 1.0, None).unwrap();
    close(exit.picture.pixel(5, 5).unwrap(), [0, 255, 0, 128]);
    assert_eq!(exit.effects[0].outcome, PaintOutcome::Retained { revision: Some(30) });
    drop(exiting);
    drop(failing);
    drop(mount);
    gpu.render(&picture([]), 1.0);
    assert!(gpu.presentation_history.is_empty());
}
