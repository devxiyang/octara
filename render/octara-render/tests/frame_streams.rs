use octara_render::frame::*;

const VIEWPORT: [f32; 2] = [1600.0, 900.0];

fn emit_fixture(writer: &mut dyn FrameWriter) {
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let shape = writer.push_clip_shape(ClipShape { rect: [1.0, 2.0, 30.0, 40.0], radii: [4.0; 4] }).unwrap();
    let clip = writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id: shape, transform_id: transform, flags: 0 }).unwrap();
    let stop = writer
        .push_param(ParamRecord::GradientStop(GradientStop { color: pack_half4([1.0, 0.0, 0.0, 1.0]), ..Default::default() }))
        .unwrap();
    writer
        .push_param(ParamRecord::GradientStop(GradientStop {
            position: 1.0,
            color: pack_half4([0.0, 0.0, 1.0, 1.0]),
            ..Default::default()
        }))
        .unwrap();
    let param = writer
        .push_param(ParamRecord::Gradient(GradientParam {
            geometry: [1.0, 2.0, 30.0, 40.0],
            kind: GRADIENT_LINEAR,
            first_stop: stop,
            stop_count: 2,
            interpolation: GRADIENT_SPACE_LINEAR,
        }))
        .unwrap();
    let draw = writer
        .push_draw(DrawItem::new(
            [1.0, 2.0, 30.0, 40.0],
            clip,
            transform,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Quad(QuadDraw { flags: QUAD_GRADIENT, param_offset: param, ..Default::default() }),
        ))
        .unwrap();
    writer.push_pass_op(begin_group(clip)).unwrap();
    writer.push_pass_op(PassOp::DrawSpan(draw..draw + 1)).unwrap();
    writer.push_pass_op(PassOp::EndGroup).unwrap();
}

fn begin_group(clip_chain_id: u32) -> PassOp {
    PassOp::BeginGroup { rect: [1.0, 2.0, 30.0, 40.0], opacity: 0.5, clip_chain_id, target_format: 0, flags: 0 }
}

#[test]
fn ram_and_null_writers_agree_on_indices_and_canonical_upload_layout() {
    let mut ram = RamFrameWriter::new(VIEWPORT, 2.0);
    let mut null = NullFrameWriter::new(VIEWPORT, 2.0);
    emit_fixture(&mut ram);
    emit_fixture(&mut null);
    assert_eq!(ram.seal().unwrap(), null.seal().unwrap());
    assert_eq!(ram.push_transform(Transform2D::IDENTITY), Err(FrameError::Sealed));
    assert_eq!(null.push_transform(Transform2D::IDENTITY), Err(FrameError::Sealed));

    let frame = ram.finish().unwrap();
    let view = frame.view();
    view.validate().unwrap();
    assert_eq!(view.streams.draws.len(), 1);
    assert_eq!(view.streams.draws[0].clip_chain_id, 0);
    assert_eq!(view.streams.pass_ops, [begin_group(0), PassOp::DrawSpan(0..1), PassOp::EndGroup]);
    for stream in FrameStream::ALL {
        let count = view.header.counts[stream as usize];
        let offset = view.header.offsets[stream as usize];
        let bytes = view.stream_bytes(stream);
        assert_eq!(bytes.len(), (count * stream.stride()) as usize);
        assert_eq!(offset % 16, 0);
        if !bytes.is_empty() {
            assert_eq!(bytes.as_ptr().addr() % 16, 0);
        }
    }
}

#[test]
fn draw_and_clip_indices_can_exceed_sixteen_bits() {
    let mut writer = RamFrameWriter::new(VIEWPORT, 1.0);
    let shape = writer.push_clip_shape(ClipShape::default()).unwrap();
    for index in 0_u32..=65_536 {
        assert_eq!(writer.push_transform(Transform2D::IDENTITY).unwrap(), index);
        let parent_id = index.checked_sub(1).unwrap_or(CLIP_ROOT);
        let node = ClipNode { parent_id, shape_id: shape, transform_id: index, flags: 0 };
        assert_eq!(writer.push_clip_node(node).unwrap(), index);
    }
    let draw =
        DrawItem::new([0.0, 0.0, 4.0, 4.0], 65_536, 65_536, pack_half4([1.0, 1.0, 1.0, 1.0]), DrawPayload::Quad(QuadDraw::default()));
    assert_eq!(writer.push_draw(draw).unwrap(), 0);
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let frame = writer.finish().unwrap();
    let view = frame.view();
    view.validate().unwrap();
    assert_eq!(view.streams.draws[0].clip_chain_id, 65_536);
    assert_eq!(view.streams.draws[0].transform_id, 65_536);
    assert_eq!(view.streams.clip_nodes[65_536].parent_id, 65_535);
}

#[test]
fn invalid_clip_and_transform_inputs_leave_writer_indices_unchanged() {
    let mut writer = RamFrameWriter::new(VIEWPORT, 1.0);
    for m in [[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], [1.0e-7, 0.0, 0.0, 1.0e-7, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, f32::INFINITY, 0.0]] {
        assert!(writer.push_transform(Transform2D { m, ..Transform2D::IDENTITY }).is_err());
    }
    assert_eq!(writer.push_transform(Transform2D::IDENTITY).unwrap(), 0);
    assert_eq!(writer.push_clip_shape(ClipShape::default()).unwrap(), 0);
    let root = ClipNode { parent_id: CLIP_ROOT, shape_id: 0, transform_id: 0, flags: 0 };
    assert!(writer.push_clip_node(ClipNode { parent_id: 0, ..root }).is_err());
    assert!(writer.push_clip_node(ClipNode { parent_id: 1, ..root }).is_err());
    assert!(writer.push_clip_node(ClipNode { transform_id: 1, ..root }).is_err());
    assert_eq!(writer.push_clip_node(root).unwrap(), 0);
    let child = ClipNode { parent_id: 0, ..root };
    assert_eq!(writer.push_clip_node(child).unwrap(), 1);
    let frame = writer.finish().unwrap();
    let mut view = frame.view();
    let cyclic = [ClipNode { parent_id: 1, ..root }, child];
    view.streams.clip_nodes = &cyclic;
    assert!(view.validate().is_err());
}

#[test]
fn frame_view_checks_offset_arithmetic_counts_and_finite_viewport() {
    let mut writer = RamFrameWriter::new(VIEWPORT, 1.0);
    emit_fixture(&mut writer);
    let frame = writer.finish().unwrap();
    let original = frame.view();

    let mut header = *original.header;
    header.counts[FrameStream::Draw as usize] = u32::MAX;
    assert_eq!(FrameView { header: &header, ..original }.validate(), Err(FrameError::SizeOverflow));

    let mut header = *original.header;
    header.counts[FrameStream::Transform as usize] = (1_u32 << 31) / FrameStream::Transform.stride();
    header.counts[FrameStream::Draw as usize] = (1_u32 << 31) / FrameStream::Draw.stride();
    assert_eq!(FrameView { header: &header, ..original }.validate(), Err(FrameError::SizeOverflow));

    let mut header = *original.header;
    header.offsets[FrameStream::ClipNode as usize] = 0;
    assert!(FrameView { header: &header, ..original }.validate().is_err());

    let mut header = *original.header;
    header.viewport_px[0] = f32::NAN;
    assert!(FrameView { header: &header, ..original }.validate().is_err());

    let mut view = original;
    let extra_stops = [GradientStop::default(); 3];
    view.streams.gradient_stops = &extra_stops;
    assert!(view.validate().is_err());
}

#[test]
fn draw_span_and_group_errors_are_rejected_without_committing_partial_state() {
    let mut writer = RamFrameWriter::new(VIEWPORT, 1.0);
    assert!(writer.push_pass_op(PassOp::EndGroup).is_err());
    assert!(writer.push_pass_op(PassOp::DrawSpan(0..1)).is_err());
    assert_eq!(writer.push_pass_op(begin_group(CLIP_ROOT)).unwrap(), 0);
    assert!(writer.seal().is_err());
    for _ in 1..MAX_GROUP_DEPTH {
        writer.push_pass_op(begin_group(CLIP_ROOT)).unwrap();
    }
    assert!(writer.push_pass_op(begin_group(CLIP_ROOT)).is_err());
    for _ in 0..MAX_GROUP_DEPTH {
        writer.push_pass_op(PassOp::EndGroup).unwrap();
    }
    let frame = writer.finish().unwrap();
    let mut view = frame.view();
    view.validate().unwrap();
    view.streams.pass_ops = &[PassOp::EndGroup];
    assert!(view.validate().is_err());
    view.streams.pass_ops = &frame.view().streams.pass_ops[..1];
    assert!(view.validate().is_err());
    view.streams.pass_ops = &[PassOp::DrawSpan(0..1)];
    assert!(view.validate().is_err());
}

#[test]
fn transient_curves_rebase_band_and_curve_indices_after_a_failed_append() {
    let mut writer = RamFrameWriter::new(VIEWPORT, 1.0);
    let curve = QuadraticBezier { start: [0.0, 0.0], control: [1.0, 2.0], end: [2.0, 0.0], _pad: [0; 2] };
    let horizontal = CurveBand { interval: [0.0, 2.0], index_count: 1, ..Default::default() };
    let bands = [horizontal, CurveBand { axis: 1, ..horizontal }];
    assert_eq!(writer.push_transient_curves(&[curve], &bands, &[0]).unwrap(), 0..2);
    assert!(writer.push_transient_curves(&[curve], &bands, &[1]).is_err());
    assert_eq!(writer.push_transient_curves(&[curve], &bands, &[0]).unwrap(), 2..4);
    let outline = CurveDraw {
        curve_space_id: CurveSpaceId::TRANSIENT,
        first_band: 2,
        band_count: 1,
        fill_flags: 0,
        curve_bounds: [0.0, 0.0, 2.0, 2.0],
    };
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let make_draw = |outline| DrawItem::new([0.0, 0.0, 2.0, 2.0], CLIP_ROOT, transform, pack_half4([1.0; 4]), DrawPayload::Curve(outline));
    assert!(writer.push_draw(make_draw(CurveDraw { band_count: 2, ..outline })).is_err());
    assert_eq!(writer.push_draw(make_draw(outline)).unwrap(), 0);
    let frame = writer.finish().unwrap();
    let view = frame.view();
    view.validate().unwrap();
    assert_eq!(view.streams.curve_indices, [0, 1]);
    assert_eq!(view.streams.bands.iter().map(|band| band.first_index).collect::<Vec<_>>(), [0, 0, 1, 1]);
}
