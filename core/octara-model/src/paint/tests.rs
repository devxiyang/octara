use super::{FontData, FontFace, FontId, FrameScene, Glyph, GlyphRun, Item, Part, Picture, Quad};
use crate::geometry::{Point, Rect, Size, Vec2};
use crate::identity::NodeId;
use crate::style::Transform3D;
use crate::theme::Color;
use std::borrow::Cow;
use std::sync::Arc;

#[test]
fn transform_layers_keep_source_geometry_that_can_project_into_the_viewport() {
    let source = NodeId::default();
    let rect = Rect::new(30.0, 0.0, 10.0, 10.0);
    let quad = Quad {
        source,
        rect,
        radius: [0.0; 4],
        fill: Some(Color::BLACK),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    };
    let offscreen = Part::CulledGroup { bounds: rect, parts: Arc::from([Part::item(Item::Quad(quad))]) };
    let transform = Transform3D::default().translate(-30.0, 0.0, 0.0);
    let list = FrameScene::new(
        Size::new(20.0, 20.0),
        Color::WHITE,
        vec![
            Part::item(Item::PushTransform { source, rect, transform }),
            Part::item(Item::PushLayer { source, opacity: 0.5 }),
            Part::item(Item::PopLayer),
            offscreen.clone(),
            Part::item(Item::PopLayer),
            offscreen,
        ],
    );
    assert!(matches!(
        list.items().as_slice(),
        [Item::PushTransform { .. }, Item::PushLayer { .. }, Item::PopLayer, Item::Quad(_), Item::PopLayer]
    ));
}

#[test]
fn placed_items_borrow_payloads_and_preserve_nested_painter_order() {
    let shared: Arc<[Item]> =
        Arc::from([Item::PushClip { source: NodeId::default(), rect: Rect::new(1.0, 2.0, 8.0, 9.0), radius: [2.0; 4] }]);
    let layer: Arc<[Item]> = Arc::from([Item::PushLayer { source: NodeId::default(), opacity: 0.8 }, Item::PopLayer]);
    let offset = Vec2::new(4.0, 5.0);
    let parts = vec![
        Part::Group(Arc::from([
            Part::drawing(shared.clone(), offset, 1.0),
            Part::Group(Arc::from([Part::drawing(layer.clone(), Vec2::default(), 0.5)])),
        ])),
        Part::item(Item::PopClip),
    ];
    let list = FrameScene::new(Size::new(20.0, 20.0), Color::WHITE, parts);
    let mut items = list.placed_items();
    let clip = items.next().unwrap();
    assert_eq!(clip.item, &shared[0]);
    assert_eq!(clip.offset, offset);
    assert!(matches!(clip.resolve().as_ref(), Item::PushClip { rect, .. } if *rect == Rect::new(5.0, 7.0, 8.0, 9.0)));
    let faded = items.next().unwrap();
    assert_eq!(faded.item, &layer[0]);
    assert!(matches!(faded.resolve().as_ref(), Item::PushLayer { opacity, .. } if *opacity == 0.4));
    assert!(matches!(items.next().unwrap().item, Item::PopLayer));
    assert!(matches!(items.next().unwrap().resolve(), Cow::Borrowed(Item::PopClip)));
    assert!(items.next().is_none());
}

#[test]
fn placed_glyphs_use_the_borrowed_run_and_preserve_color_overrides() {
    let glyph = Glyph { id: 1, x: 3.0, y: 4.0, source_end: 1 };
    let run = GlyphRun {
        source: NodeId::default(),
        font: FontFace { id: FontId(1), data: FontData::from(&[][..]), index: 0 },
        size: 12.0,
        coords: vec![42],
        embolden: false,
        skew: 0.0,
        color: Color::WHITE,
        colors: Some(Arc::from([Color::BLACK])),
        origin: Point::new(5.0, 6.0),
        glyphs: Arc::from([glyph, Glyph { x: 7.0, source_end: 2, ..glyph }]),
    };
    let expected = [
        (Glyph { x: 10.0, y: 6.0, ..glyph }, Color::BLACK),
        (Glyph { x: 14.0, y: 6.0, source_end: 2, ..glyph }, Color::WHITE.multiply_alpha(0.5)),
    ];
    assert!(run.placed_colored_at(Vec2::new(2.0, -4.0), 0.5).eq(expected));
}

#[test]
fn picture_wire_values_validate_rgba_dimensions() {
    let picture = Picture::new(2, 1, vec![0, 1, 2, 3, 4, 5, 6, 7]).unwrap();
    assert_eq!(picture.pixel(1, 0), Some([4, 5, 6, 7]));
    assert_eq!(picture.pixel(2, 0), None);
    assert_eq!(serde_json::from_value::<Picture>(serde_json::to_value(&picture).unwrap()).unwrap(), picture);
    assert!(serde_json::from_str::<Picture>(r#"{"width":2,"height":1,"rgba":[0,1,2,3]}"#).is_err());
}
