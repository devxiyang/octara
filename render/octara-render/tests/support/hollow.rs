//! Shared scenes for the native mesh and instanced readback comparison.

use octara_model::{
    geometry::{Rect, Size},
    identity::NodeId,
    paint::{ChunkRef, FrameScene, Image, ImagePaint, Item, NineSlice, Part, Quad, ScrollPlacements, Shadow},
    theme::{Color, rgb},
};
use std::{env, fs, process::Command, sync::Arc};

pub fn scenes() -> [FrameScene; 4] {
    let source = NodeId::default();
    let rect = Rect::new(13.25, 12.5, 123.0, 101.0);
    let quad = Quad {
        source,
        rect,
        radius: [14.0, 9.5, 12.5, 21.0],
        fill: None,
        gradient: None,
        border: [4.0, 3.5, 5.75, 2.0],
        border_color: Color::from_rgba8(210, 80, 42, 174),
    };
    let image = Image::rgba(7, 7, (0..49).flat_map(|p| [(p * 37) as u8, (p * 98) as u8, (p * 14) as u8, 220]).collect::<Vec<_>>());
    let frame = Item::Image(ImagePaint {
        source,
        image: image.sample().with_nine_slice_frame(NineSlice { source: [2, 2, 2, 2], target: [6.0, 7.5, 8.0, 5.5] }).unwrap(),
        rect,
        bounds: rect,
        radius: [0.0; 4],
        opacity: 0.7,
    });
    let shadow = Item::Shadow(Shadow { source, rect, radius: quad.radius, color: Color::from_rgba8(33, 54, 78, 185), blur: 7.0 });
    let face = Item::Quad(Quad { fill: Some(rgb(0xddeded)), border: [0.0; 4], ..quad });
    let size = Size::new(150.0, 128.0);
    let background = rgb(0x193659);
    let scene = |items: Vec<Item>| FrameScene::new(size, background, items.into_iter().map(Part::item).collect());
    let chunks = [shadow.clone(), face.clone()].map(|item| ChunkRef::new(Arc::from([Part::item(item)])));
    [
        scene(vec![Item::Quad(quad)]),
        scene(vec![frame]),
        scene(vec![shadow, face]),
        FrameScene::from_chunks(size, background, Arc::from(chunks), ScrollPlacements::default()),
    ]
}

pub fn compare_to_instancing(rendered: &[u8]) {
    const REFERENCE: &str = "OCTARA_HOLLOW_REFERENCE";
    if let Some(path) = env::var_os(REFERENCE) {
        fs::write(path, rendered).unwrap();
        return;
    }
    let path = env::temp_dir().join(format!("octara-hollow-reference-{}", std::process::id()));
    let reference = Command::new(env::current_exe().unwrap())
        .args(["--exact", "hollow_mesh_matches_instancing", "--nocapture"])
        .env("OCTARA_DISABLE_MESH", "1")
        .env(REFERENCE, &path)
        .output()
        .unwrap();
    assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
    let expected = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(rendered.len(), expected.len());
    assert_eq!(rendered.iter().zip(expected).filter(|&(actual, wanted)| *actual != wanted).count(), 0);
}
