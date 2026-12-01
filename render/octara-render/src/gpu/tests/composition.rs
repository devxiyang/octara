use super::*;

#[test]
fn nested_rounded_clips_keep_both_corners_in_layered_draws() {
    let source = NodeId::default();
    let rect = Rect::new(0.0, 0.0, 16.0, 16.0);
    let dl = |draw| {
        picture([
            Item::PushClip { source, rect, radius: [8.0; 4] },
            Item::PushLayer { source, opacity: 0.5 },
            Item::PushClip { source, rect: Rect::new(1.0, 1.0, 12.0, 12.0), radius: [1.0; 4] },
            draw,
            Item::PopClip,
            Item::PopLayer,
            Item::PopClip,
        ])
    };
    let assert_corners = |image: Picture| {
        // The outer circle removes this pixel even though the inner rounded rectangle covers it.
        assert_eq!(image.pixel(1, 1).unwrap(), [0; 4]);
        // The inner right edge removes this pixel even though the outer circle covers it.
        assert_eq!(image.pixel(13, 8).unwrap(), [0; 4]);
        // At (2.5, 2.5), the outer distance is sqrt(5.5² + 5.5²) − 8.
        close(image.pixel(2, 2).unwrap(), [255, 0, 0, 92]);
        close(image.pixel(8, 8).unwrap(), [255, 0, 0, 128]);
    };
    let red = Item::Quad(solid(rect, rgb(0xff0000)));
    assert_corners(crate::CpuRenderer::new().render(&dl(red.clone()), 1.0));
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped GPU corner check");
        return;
    };
    assert_corners(gpu.render(&dl(red), 1.0));
    let program = material(PARAM_MATERIAL);
    assert_corners(gpu.render(&dl(Item::Custom(program_box(rect, program, [1.0, 0.0, 0.0, 1.0]))), 1.0));
}

#[test]
fn local_transition_composites_accepted_history_and_current_pixels_in_place() {
    let Some(mut gpu) = WgpuRenderer::new() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let source = NodeId::default();
    let initial = TransitionPaint {
        source,
        mount: PaintMount::default(),
        run: PaintMount::default(),
        revision: 0,
        program: TransitionEffect::Crossfade.into(),
        progress: 1.0,
        opacity: 1.0,
    };
    let scene = |paint, rect, color| {
        let mut list = picture([
            Item::PushClip { source, rect: Rect::new(0.0, 0.0, 26.0, 20.0), radius: [8.0; 4] },
            Item::PushClip { source, rect: Rect::new(1.0, 1.0, 21.0, 16.0), radius: [0.0; 4] },
            Item::PushLayer { source, opacity: 0.5 },
            Item::PushTransition(paint),
            Item::Quad(solid(rect, color)),
            Item::PopLayer,
            Item::PopLayer,
            Item::PopClip,
            Item::PopClip,
            Item::Quad(solid(Rect::new(12.0, 10.0, 2.0, 2.0), Color::WHITE)),
        ]);
        list.background = rgb(0x00ff00);
        list
    };
    let target = device_target(gpu.device(), wgpu::TextureUsages::empty());
    let submit = |gpu: &mut WgpuRenderer, list: &FrameScene, revision| {
        let (recorded, profile) = profile_frame(gpu, &target, list, 1.0, revision);
        let effects = recorded.paint_receipts().to_vec();
        (recorded.submit_for_presentation().1, effects, profile)
    };
    let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) });
    let old_rect = Rect::new(2.0, 2.0, 13.0, 12.0);
    let new_rect = Rect::new(10.0, 2.0, 14.0, 12.0);
    let (pending, effects, _) = submit(&mut gpu, &scene(initial.clone(), old_rect, rgb(0xff0000)), 10);
    assert!(effects.is_empty());
    gpu.accept_presentation(pending);
    // Submitting another settled output is insufficient to publish its pixels.
    drop(submit(&mut gpu, &scene(initial.clone(), old_rect, rgb(0xff00ff)), 11).0);

    let active = TransitionPaint { run: PaintMount::default(), revision: 1, progress: 0.5, ..initial };
    let incoming = scene(active.clone(), new_rect, rgb(0x0000ff));
    let midpoint = PaintOutcome::Transition { old: sample(10).unwrap() };
    let before = gpu.paint_with_receipts(&incoming, 1.0, sample(20)).unwrap();
    assert_eq!(before.effects, [PaintReceipt { source, outcome: PaintOutcome::Fallback { reason: PaintFallback::HistoryUnavailable } }]);
    close(before.picture.pixel(6, 8).unwrap(), [0, 255, 0, 255]);
    let (pending, effects, timing) = submit(&mut gpu, &incoming, 20);
    assert_eq!(effects, [PaintReceipt { source, outcome: midpoint }]);
    assert_eq!(timing.render_passes, 4);
    assert_eq!(timing.backdrop_copy_pixels, 0);
    gpu.accept_presentation(pending);

    let accepted = gpu.paint_with_receipts(&incoming, 1.0, sample(20)).unwrap();
    assert_eq!(accepted.effects, [PaintReceipt { source, outcome: midpoint }]);
    close(accepted.picture.pixel(6, 8).unwrap(), [137, 225, 0, 255]); // Old-only extent.
    close(accepted.picture.pixel(12, 8).unwrap(), [137, 188, 137, 255]); // Both inputs.
    close(accepted.picture.pixel(18, 8).unwrap(), [0, 225, 137, 255]); // New-only extent.
    close(accepted.picture.pixel(2, 2).unwrap(), [118, 234, 0, 255]); // Rounded coverage applied once.
    close(accepted.picture.pixel(22, 8).unwrap(), [0, 255, 0, 255]); // Inner rectangular clip.
    close(accepted.picture.pixel(12, 10).unwrap(), [255; 4]); // Later foreground.

    let revised = scene(active.clone(), new_rect, rgb(0xffff00));
    let capture = gpu.paint_with_receipts(&revised, 2.0, sample(21)).unwrap();
    assert_eq!(capture.effects, accepted.effects);
    close(capture.picture.pixel(12, 16).unwrap(), [137, 225, 0, 255]);
    close(capture.picture.pixel(24, 16).unwrap(), [188, 225, 0, 255]);

    let interrupted = TransitionPaint { run: PaintMount::default(), revision: 2, progress: 0.0, ..active };
    let final_rect = Rect::new(6.0, 4.0, 10.0, 8.0);
    let final_scene = scene(interrupted.clone(), final_rect, rgb(0x0000ff));
    let (pending, effects, _) = submit(&mut gpu, &final_scene, 30);
    assert_eq!(effects, [PaintReceipt { source, outcome: PaintOutcome::Transition { old: sample(20).unwrap() } }]);
    gpu.accept_presentation(pending);
    let capture = gpu.paint_with_receipts(&final_scene, 1.0, sample(30)).unwrap();
    close(capture.picture.pixel(12, 8).unwrap(), accepted.picture.pixel(12, 8).unwrap());

    let broken = PaintProgram::new(());
    let broken_scene = scene(TransitionPaint { program: broken, ..interrupted }, final_rect, rgb(0x0000ff));
    let fallback = gpu.paint_with_receipts(&broken_scene, 1.0, sample(30)).unwrap();
    assert_eq!(fallback.effects, [PaintReceipt { source, outcome: PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram } }]);
    close(fallback.picture.pixel(3, 8).unwrap(), [0, 255, 0, 255]);
    close(fallback.picture.pixel(12, 8).unwrap(), [0, 188, 188, 255]);
}

#[test]
fn author_programs_and_profiles_preserve_renderer_send_and_sync() {
    fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<WgpuRenderer>();
    assert_send_and_sync::<RecordedFrame<'static>>();
    assert_send_and_sync::<PendingPresentation>();
}

#[test]
fn color_glyphs_keep_their_atlas_color_with_sampled_opacity() {
    use crate::glyphs::{GlyphImage, GlyphKey};
    use octara_model::geometry::point;
    use octara_model::paint::{FontFace, FontId, Glyph, GlyphRun};

    let Some(mut gpu) = WgpuRenderer::new() else {
        assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a GPU adapter is required");
        return;
    };
    let run = GlyphRun {
        source: NodeId::default(),
        font: FontFace { id: FontId(42), data: (&[] as &[u8]).into(), index: 0 },
        size: 16.0,
        coords: vec![],
        embolden: false,
        skew: 0.0,
        color: Color::WHITE,
        colors: Some([rgb(0xff0000).with_alpha(128.0 / 255.0)].into()),
        origin: point(4.0, 5.0),
        glyphs: [Glyph { id: 1, x: 0.0, y: 0.0, source_end: 0 }].into(),
    };
    let mut textures = SceneTextures::default();
    textures.glyphs.insert_test_glyph(
        GlyphKey::new(&run, 1, run.size, 0),
        GlyphImage { left: 0, top: 0, width: 1, height: 1, color: true, data: [13, 160, 227, 128].into() },
    );
    gpu.textures = Some(textures);
    let pixels = gpu.render(&picture([Item::Glyphs(run)]), 1.0);
    close(pixels.pixel(4, 5).unwrap(), [13, 160, 227, 64]);
    assert_eq!(pixels.pixel(5, 5), Some([0; 4]));
}
