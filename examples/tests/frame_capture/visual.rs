use octara_core::model::capture::Picture;
use octara_inspect::driver::PaintedCapture;
use octara_render::frame::{assets::FrameAssets, *};

const TRANSPARENT: [u8; 4] = [0; 4];
const RED: octara_render::frame::PackedColor = pack_half4([1.0, 0.0, 0.0, 1.0]);
const GREEN: octara_render::frame::PackedColor = pack_half4([0.0, 1.0, 0.0, 1.0]);
const BLUE: octara_render::frame::PackedColor = pack_half4([0.0, 0.0, 1.0, 1.0]);

pub(super) fn render(provider: &mut PaintedCapture, writer: RamFrameWriter, assets: &FrameAssets) -> Picture {
    let frame = writer.finish().unwrap();
    provider.render(frame.view(), assets).unwrap()
}

fn quad(writer: &mut RamFrameWriter, rect: [f32; 4], transform: u32, clip: u32, color: octara_render::frame::PackedColor) -> u32 {
    writer.push_draw(DrawItem::new(rect, clip, transform, color, DrawPayload::Quad(QuadDraw::default()))).unwrap()
}

fn span(writer: &mut RamFrameWriter, first: u32, end: u32) {
    writer.push_pass_op(PassOp::DrawSpan(first..end)).unwrap();
}

pub(super) fn check_pixel(image: &Picture, x: u32, y: u32, expected: [u8; 4], tolerance: u8) {
    let actual = image.pixel(x, y).expect("fixture pixel is inside the target");
    assert!(
        actual.into_iter().zip(expected).all(|(actual, expected)| actual.abs_diff(expected) <= tolerance),
        "pixel ({x},{y}) {actual:?} differs from {expected:?}"
    );
}

pub(super) fn isolated_group(provider: &mut PaintedCapture) {
    let mut writer = RamFrameWriter::new([60.0, 44.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(&mut writer, [2.0, 2.0, 8.0, 8.0], transform, CLIP_ROOT, GREEN);
    span(&mut writer, 0, 1);
    writer
        .push_pass_op(PassOp::BeginGroup {
            rect: [10.0, 10.0, 44.0, 34.0],
            opacity: 0.5,
            clip_chain_id: CLIP_ROOT,
            target_format: 0,
            flags: 0,
        })
        .unwrap();
    quad(&mut writer, [10.0, 10.0, 34.0, 28.0], transform, CLIP_ROOT, pack_half4([0.5, 0.0, 0.0, 0.5]));
    quad(&mut writer, [20.0, 16.0, 44.0, 34.0], transform, CLIP_ROOT, pack_half4([0.0, 0.0, 0.5, 0.5]));
    span(&mut writer, 1, 3);
    writer.push_pass_op(PassOp::EndGroup).unwrap();

    let image = render(provider, writer, &FrameAssets::default());
    check_pixel(&image, 4, 4, [0, 255, 0, 255], 0);
    check_pixel(&image, 14, 14, [255, 0, 0, 64], 3);
    check_pixel(&image, 25, 20, [156, 0, 213, 96], 3);
    check_pixel(&image, 40, 30, [0, 0, 255, 64], 3);
    check_pixel(&image, 50, 20, TRANSPARENT, 0);
}

#[derive(Clone, Copy)]
struct RoundedClip {
    center: [f64; 2],
    angle: f64,
    half_extent: f64,
    radius: f64,
}

impl RoundedClip {
    fn append(self, writer: &mut RamFrameWriter, parent_id: u32) -> u32 {
        let [x, y] = self.center.map(|value| value as f32);
        let half = self.half_extent as f32;
        let (sin, cos) = (self.angle as f32).to_radians().sin_cos();
        let transform_id = writer.push_transform(Transform2D { m: [cos, sin, -sin, cos, x, y], ..Transform2D::IDENTITY }).unwrap();
        let shape_id = writer.push_clip_shape(ClipShape { rect: [-half, -half, half, half], radii: [self.radius as f32; 4] }).unwrap();
        writer.push_clip_node(ClipNode { parent_id, shape_id, transform_id, flags: 0 }).unwrap()
    }

    fn distances(self, x: u32, y: u32) -> (f64, bool) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let [cx, cy] = self.center;
        let dx = f64::from(x) + 0.5 - cx;
        let dy = f64::from(y) + 0.5 - cy;
        let local_x = dx * cos + dy * sin;
        let local_y = dy * cos - dx * sin;
        let inset = self.half_extent - self.radius;
        let (dx, dy) = (local_x.abs() - inset, local_y.abs() - inset);
        let distance = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - self.radius;
        let aabb_extent = self.half_extent * (cos.abs() + sin.abs());
        (distance, (f64::from(x) + 0.5 - cx).abs() < aabb_extent && (f64::from(y) + 0.5 - cy).abs() < aabb_extent)
    }
}

pub(super) fn nested_rotated_clips(provider: &mut PaintedCapture, intervening_clips: usize) {
    let clips = [
        RoundedClip { center: [32.5, 31.25], angle: 32.0, half_extent: 18.0, radius: 8.0 },
        RoundedClip { center: [39.0, 31.75], angle: -23.0, half_extent: 16.0, radius: 6.0 },
    ];
    let mut writer = RamFrameWriter::new([72.0, 62.0], 1.0);
    let mut parent = clips[0].append(&mut writer, CLIP_ROOT);
    let whole_target = RoundedClip { center: [36.0, 31.0], angle: 0.0, half_extent: 50.0, radius: 0.0 };
    for _ in 0..intervening_clips {
        parent = whole_target.append(&mut writer, parent);
    }
    let inner = clips[1].append(&mut writer, parent);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(&mut writer, [0.0, 0.0, 72.0, 62.0], transform, inner, GREEN);
    span(&mut writer, 0, 1);

    let image = render(provider, writer, &FrameAssets::default());
    let mut rejected_inside_aabb = 0;
    let mut outer_only = 0;
    let mut inner_only = 0;
    for y in 0..image.height() {
        for x in 0..image.width() {
            let [(outer, inside_outer_aabb), (inner, inside_inner_aabb)] = clips.map(|clip| clip.distances(x, y));
            if outer > 1.75 || inner > 1.75 {
                check_pixel(&image, x, y, TRANSPARENT, 0);
                rejected_inside_aabb += u32::from(inside_outer_aabb && inside_inner_aabb);
                outer_only += u32::from(outer > 1.75 && inner < -1.75);
                inner_only += u32::from(inner > 1.75 && outer < -1.75);
            } else if outer < -1.75 && inner < -1.75 {
                check_pixel(&image, x, y, [0, 255, 0, 255], 0);
            }
        }
    }
    assert!(rejected_inside_aabb > 100);
    assert!(outer_only > 0 && inner_only > 0, "both rounded clips must reject some pixels the other clip permits");
}

pub(super) fn interleaved_backdrop_blurs(provider: &mut PaintedCapture) {
    let mut writer = RamFrameWriter::new([64.0, 48.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let blur = |rect, sigma_px, tint| PassOp::BackdropBlur {
        rect,
        sigma_px,
        clip_chain_id: CLIP_ROOT,
        tint,
        style: BackdropStyle::default(),
        flags: 0,
    };

    quad(&mut writer, [0.0, 0.0, 64.0, 48.0], transform, CLIP_ROOT, RED);
    span(&mut writer, 0, 1);
    writer.push_pass_op(blur([8.0, 8.0, 56.0, 40.0], 2.0, BLUE)).unwrap();
    quad(&mut writer, [30.0, 10.0, 34.0, 38.0], transform, CLIP_ROOT, GREEN);
    span(&mut writer, 1, 2);
    writer.push_pass_op(blur([12.0, 12.0, 52.0, 36.0], 3.0, [0; 2])).unwrap();

    let image = render(provider, writer, &FrameAssets::default());
    check_pixel(&image, 4, 24, [255, 0, 0, 255], 0);
    check_pixel(&image, 10, 24, [0, 0, 255, 255], 2);
    check_pixel(&image, 31, 10, [0, 255, 0, 255], 0);
    let [red, green, blue, alpha] = image.pixel(29, 24).unwrap();
    assert!(
        red <= 3 && green > 20 && blue > 120 && alpha == 255,
        "the second blur must sample both the first blur's blue tint and the intervening green draw: {:?}",
        [red, green, blue, alpha]
    );
}

pub(super) fn clip_replacement(provider: &mut PaintedCapture) {
    for (clip_rect, expected) in [
        (Some([60.0, 60.0, 70.0, 70.0]), [TRANSPARENT; 2]),
        (None, [[255, 0, 0, 255]; 2]),
        (Some([14.0, 10.0, 24.0, 24.0]), [TRANSPARENT, [255, 0, 0, 255]]),
        (Some([60.0, 60.0, 70.0, 70.0]), [TRANSPARENT; 2]),
    ] {
        let mut writer = RamFrameWriter::new([36.0, 32.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        let clip = if let Some(rect) = clip_rect {
            let shape_id = writer.push_clip_shape(ClipShape { rect, radii: [0.0; 4] }).unwrap();
            writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id, transform_id: transform, flags: 0 }).unwrap()
        } else {
            CLIP_ROOT
        };
        quad(&mut writer, [4.0, 4.0, 26.0, 26.0], transform, clip, RED);
        span(&mut writer, 0, 1);
        let image = render(provider, writer, &FrameAssets::default());
        check_pixel(&image, 8, 14, expected[0], 0);
        check_pixel(&image, 18, 14, expected[1], 0);
    }
}

pub(super) fn backdrop_uses_current_group_unless_parent_is_requested(provider: &mut PaintedCapture) {
    for (flags, center) in [(0, [0, 0, 255, 255]), (BACKDROP_READ_PARENT, [255, 0, 0, 255])] {
        let mut writer = RamFrameWriter::new([56.0, 40.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        quad(&mut writer, [0.0, 0.0, 56.0, 40.0], transform, CLIP_ROOT, RED);
        span(&mut writer, 0, 1);
        writer
            .push_pass_op(PassOp::BeginGroup {
                rect: [8.0, 8.0, 48.0, 32.0],
                opacity: 1.0,
                clip_chain_id: CLIP_ROOT,
                target_format: 0,
                flags: 0,
            })
            .unwrap();
        quad(&mut writer, [8.0, 8.0, 48.0, 32.0], transform, CLIP_ROOT, BLUE);
        span(&mut writer, 1, 2);
        writer
            .push_pass_op(PassOp::BackdropBlur {
                rect: [19.0, 13.0, 37.0, 27.0],
                sigma_px: 1.0,
                clip_chain_id: CLIP_ROOT,
                tint: [0; 2],
                style: BackdropStyle::default(),
                flags,
            })
            .unwrap();
        writer.push_pass_op(PassOp::EndGroup).unwrap();
        let image = render(provider, writer, &FrameAssets::default());
        check_pixel(&image, 4, 20, [255, 0, 0, 255], 0);
        check_pixel(&image, 14, 20, [0, 0, 255, 255], 0);
        check_pixel(&image, 28, 20, center, 1);
    }
}

pub(super) fn large_clip_and_transform_indices(provider: &mut PaintedCapture) {
    let mut writer = RamFrameWriter::new([28.0; 2], 1.0);
    let offscreen = Transform2D { m: [1.0, 0.0, 0.0, 1.0, 1000.0, 0.0], ..Transform2D::IDENTITY };
    let shape_id = writer.push_clip_shape(ClipShape { rect: [4.0, 4.0, 20.0, 20.0], radii: [0.0; 4] }).unwrap();
    for _ in 0..65_536 {
        let transform_id = writer.push_transform(offscreen).unwrap();
        writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id, transform_id, flags: 0 }).unwrap();
    }
    let transform_id = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let clip = writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id, transform_id, flags: 0 }).unwrap();
    assert_eq!((transform_id, clip), (65_536, 65_536));
    quad(&mut writer, [0.0, 0.0, 28.0, 28.0], transform_id, clip, GREEN);
    span(&mut writer, 0, 1);
    let image = render(provider, writer, &FrameAssets::default());
    check_pixel(&image, 10, 10, [0, 255, 0, 255], 0);
    check_pixel(&image, 2, 10, [0; 4], 0);
    check_pixel(&image, 22, 10, [0; 4], 0);
}

pub(super) fn tinted_backdrop_without_filter(provider: &mut PaintedCapture) {
    let mut writer = RamFrameWriter::new([28.0; 2], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(&mut writer, [0.0, 0.0, 28.0, 28.0], transform, CLIP_ROOT, RED);
    span(&mut writer, 0, 1);
    writer
        .push_pass_op(PassOp::BackdropBlur {
            rect: [5.0, 5.0, 23.0, 23.0],
            sigma_px: 0.0,
            clip_chain_id: CLIP_ROOT,
            tint: BLUE,
            style: BackdropStyle::default(),
            flags: 0,
        })
        .unwrap();
    let image = render(provider, writer, &FrameAssets::default());
    check_pixel(&image, 3, 14, [255, 0, 0, 255], 0);
    check_pixel(&image, 13, 14, [0, 0, 255, 255], 1);
}
