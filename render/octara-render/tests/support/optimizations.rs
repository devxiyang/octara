//! Scenes for comparing native optimization policies against the baseline.

use octara_model::{
    backdrop::BackdropFilter,
    geometry::{Rect, Size, point},
    identity::NodeId,
    image::Image,
    paint::{CustomPaint, FontFace, FontId, FrameScene, Glyph, GlyphRun, ImagePaint, Item, PaintMount, Part, Quad},
    theme::{Color, rgb},
};
use octara_render::{FrameProfile, RenderOptFlags};

pub struct Sequence {
    pub name: &'static str,
    pub frames: Vec<FrameScene>,
    pub scale: f32,
}

impl Sequence {
    pub fn check_profile(&self, revision: usize, flags: RenderOptFlags, profile: &FrameProfile) {
        if self.name == "retained edits" && revision == 1 {
            assert_eq!(
                profile.partial_raster,
                flags.contains(RenderOptFlags::PARTIAL_DAMAGE),
                "the local edit must exercise the selected damage path"
            );
        }
        if self.name == "filtered backdrop" {
            assert!(profile.backdrop_filter_passes > 0, "the glass fixture must execute the filter");
        }
    }
}

fn quad(rect: Rect, color: Color) -> Quad {
    Quad {
        source: NodeId::default(),
        rect,
        radius: [0.0; 4],
        fill: Some(color),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    }
}

fn list(items: impl IntoIterator<Item = Item>) -> FrameScene {
    FrameScene::new(Size::new(128.0, 96.0), rgb(0x252329), items.into_iter().map(Part::item).collect())
}

fn isolated() -> Vec<Item> {
    let mut items = Vec::new();
    for (x, color) in [(8.0, rgb(0x2f87ac)), (58.0, rgb(0xca7431))] {
        let border = Quad {
            radius: [8.0; 4],
            fill: None,
            border: [2.0; 4],
            border_color: color,
            ..quad(Rect::new(x + 1.0, 12.0, 24.0, 24.0), Color::TRANSPARENT)
        };
        items.extend([
            Item::PushLayer { source: NodeId::SYNTHETIC, opacity: 0.75 },
            Item::Quad(quad(Rect::new(x, 10.0, 30.0, 30.0), rgb(0x9c3e71))),
            Item::PushLayer { source: NodeId::SYNTHETIC, opacity: 0.5 },
            Item::Quad(border),
            Item::PopLayer,
            Item::PopLayer,
        ]);
    }
    items
}

fn edited_frame(x: f32) -> FrameScene {
    let image = Image::rgba(1, 1, [69, 168, 131, 255]);
    let rect = Rect::new(68.0, 56.0, 14.0, 12.0);
    let image =
        Item::Image(ImagePaint { source: NodeId::default(), rect, bounds: rect, image: image.sample(), radius: [0.0; 4], opacity: 1.0 });
    let mut items = isolated();
    items.extend([
        image,
        Item::Quad(quad(Rect::new(x, 66.0, 2.0, 13.0), rgb(0xe9e6bd))),
        Item::Quad(quad(Rect::new(67.0, 64.0, 8.0, 9.0), Color::new([0.4, 0.2, 0.7, 0.5]))),
    ]);
    list(items)
}

fn glass_frame() -> FrameScene {
    list([
        Item::Quad(quad(Rect::new(14.0, 8.0, 40.0, 72.0), rgb(0x1f685e))),
        Item::Quad(quad(Rect::new(54.0, 8.0, 40.0, 72.0), rgb(0xa95132))),
        Item::Custom(CustomPaint {
            fallback: quad(Rect::new(36.0, 20.0, 54.0, 48.0), rgb(0xe500e5)),
            program: BackdropFilter::new(12.0).into(),
            mount: PaintMount::default(),
            exiting: false,
            input: Default::default(),
            opacity: 1.0,
        }),
    ])
}

fn magnified_frame() -> FrameScene {
    let face = FontFace { id: FontId(1), data: octara_fonts::cjk::REGULAR.into(), index: 0 };
    let font = swash::FontRef::from_index(&face.data, 0).expect("fixture font");
    let character = '\u{FF2F}';
    let glyph = u32::from(font.charmap().map(character));
    assert_ne!(glyph, 0);
    FrameScene::new(
        Size::new(26.0, 24.0),
        Color::TRANSPARENT,
        vec![Part::item(Item::Glyphs(GlyphRun {
            source: NodeId::default(),
            font: face,
            size: 16.0,
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
            color: Color::WHITE,
            colors: None,
            origin: point(4.0, 18.0),
            glyphs: [Glyph { id: glyph, x: 0.0, y: 0.0, source_end: character.len_utf8() }].into(),
        }))],
    )
}

pub fn sequences() -> [Sequence; 3] {
    [
        Sequence { name: "retained edits", frames: [10.0, 11.0, 11.0].map(edited_frame).into(), scale: 1.0 },
        Sequence { name: "filtered backdrop", frames: vec![glass_frame()], scale: 1.0 },
        Sequence { name: "magnified text", frames: vec![magnified_frame()], scale: 5.0 },
    ]
}

pub fn compare(sequence: &Sequence, reference: &[Vec<u8>], optimized: &[Vec<u8>], flags: RenderOptFlags) {
    assert_eq!(reference.len(), optimized.len());
    for (index, (old, new)) in reference.iter().zip(optimized).enumerate() {
        assert_eq!(old.len(), new.len());
        if sequence.scale > 3.0 && flags.contains(RenderOptFlags::ANALYTIC_ZOOM_TEXT) {
            let coverage = old.iter().skip(3).step_by(4).map(|&alpha| u64::from(alpha)).sum::<u64>();
            let delta = old.iter().zip(new).skip(3).step_by(4).map(|(&a, &b)| u64::from(a.abs_diff(b))).sum::<u64>();
            assert!(coverage > 0 && delta * 50 <= coverage, "analytic text coverage differed by {delta}/{coverage}");
        } else {
            let different = old.as_chunks::<4>().0.iter().zip(new.as_chunks::<4>().0).filter(|(a, b)| a != b).count();
            assert_eq!(different, 0, "{} frame {index} differed with {flags:?}", sequence.name);
        }
    }
}
