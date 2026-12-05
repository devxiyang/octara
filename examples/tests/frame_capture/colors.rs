use super::{GpuContext, Session, capture};
use octara_core::model::theme::{p3, rgb};
use octara_render::{
    frame::{assets::FrameAssets, *},
    software::{CaptureOutcome, rasterize},
};
use std::sync::Arc;

pub(super) fn gradient_parity(context: Arc<GpuContext>) {
    const WIDTH: u32 = 192;
    let mut writer = RamFrameWriter::new([WIDTH as f32, 24.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let pairs = [(rgb(0x0055ff), rgb(0xffdd00)), (p3(1.0, 0.0, 0.0), p3(0.0, 1.0, 1.0))];
    for (pair_index, (a, b)) in pairs.into_iter().enumerate() {
        let first_stop =
            writer.push_param(ParamRecord::GradientStop(GradientStop { position: 0.0, color: pack_color(a), _pad: 0 })).unwrap();
        writer.push_param(ParamRecord::GradientStop(GradientStop { position: 1.0, color: pack_color(b), _pad: 0 })).unwrap();
        for interpolation in [GRADIENT_SPACE_LINEAR, GRADIENT_SPACE_OKLAB, GRADIENT_SPACE_OKLCH] {
            let param_offset = writer
                .push_param(ParamRecord::Gradient(GradientParam {
                    geometry: [0.0, 0.0, WIDTH as f32, 0.0],
                    kind: GRADIENT_LINEAR,
                    first_stop,
                    stop_count: 2,
                    interpolation,
                }))
                .unwrap();
            let y = (pair_index * 12 + interpolation as usize * 4) as f32;
            writer
                .push_draw(DrawItem::new(
                    [0.0, y, WIDTH as f32, y + 4.0],
                    CLIP_ROOT,
                    transform,
                    [0; 2],
                    DrawPayload::Quad(QuadDraw { flags: QUAD_GRADIENT, param_offset, ..QuadDraw::default() }),
                ))
                .unwrap();
        }
    }
    writer.push_pass_op(PassOp::DrawSpan(0..6)).unwrap();
    let frame = writer.finish().unwrap();
    let assets = FrameAssets::default();
    let gpu = capture(&mut Session::new(context).unwrap(), frame.view(), &assets).unwrap();
    let CaptureOutcome::Complete(software) = rasterize(frame.view(), &assets).unwrap() else { panic!("complete gradient rasterization") };
    for (index, (a, b)) in gpu.rgba().iter().zip(software.rgba()).enumerate() {
        assert!(a.abs_diff(*b) <= 1, "gradient sample {} channel {}: GPU {a}, software {b}", index / 4, index % 4);
    }
    for y in [1, 13] {
        assert_ne!(gpu.pixel(WIDTH / 2, y), gpu.pixel(WIDTH / 2, y + 4));
        assert_ne!(gpu.pixel(WIDTH / 2, y + 4), gpu.pixel(WIDTH / 2, y + 8));
    }
}

#[cfg(target_os = "macos")]
pub(super) fn linear_p3(context: Arc<GpuContext>) {
    use octara_core::model::{
        geometry::{Size, WindowViewport},
        identity::TreeId,
        style::StyleProp,
        theme::{ColorExt as _, ColorToken, Fill, Theme},
    };
    use octara_core::runtime::HostEngine as _;
    use octara_core::tree::{NodeChange, NodeContent, NodeSpec, Tree, tables::AuthoredStyle};
    use octara_pipeline::NativeEngine;
    use octara_render::frame::assets::CpuAssetResolver;
    use std::time::Duration;

    let theme = Theme::system(octara::ColorScheme::Light).color(ColorToken::Accent, p3(0.0, 1.0, 0.0).with_edr_gain(1.25));
    let mut tree = Tree::new(TreeId::new([42, 16], 1), theme);
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        child,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [
                StyleProp::Width(16.into()),
                StyleProp::Height(16.into()),
                StyleProp::background(Some(Fill::Solid(ColorToken::Accent.into()))),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let viewport = WindowViewport { size: Size::new(24.0, 24.0), ..Default::default() };
    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    engine.commit(&mut tree, viewport.clone(), Duration::ZERO);
    let sample = engine.sample_capture(&tree, viewport, Duration::ZERO).unwrap();
    let mut writer = RamFrameWriter::new([24.0; 2], 1.0);
    let mut resolver = CpuAssetResolver::default();
    sample.emit(&mut writer, &mut resolver).unwrap();
    let frame = writer.finish().unwrap();
    assert!(frame.view().streams.draws.iter().any(|draw| {
        let [r, g, b, a] = unpack_half4(draw.color);
        r < 0.0 && g > 1.0 && b < 0.0 && a == 1.0
    }));
    let picture = Session::new(context).unwrap().capture_linear_p3(frame.view(), &resolver.finish()).unwrap();
    let actual = picture.pixel(8, 8).unwrap();
    for (component, expected) in actual.into_iter().zip([0.0, 1.25, 0.0, 1.0]) {
        assert!((component - expected).abs() <= 0.002, "P3 readback {actual:?}");
    }
}
