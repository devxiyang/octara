use super::*;
use octara_model::geometry::Size;
use octara_model::identity::{NativeId, NodeId};
use octara_model::image::{ExternalTextureHandle, ExternalTextureKind};
use octara_model::paint::{CustomPaint, ExternalTexturePaint, FontFace, PaintInput, PaintMount, PaintProgram, Part, ScrollPlacement};
use octara_model::style::Transform3D;
use octara_model::theme::Color;

const EXTENT: [u32; 2] = [100, 100];

fn quad(rect: Rect, fill: Color) -> Quad {
    Quad {
        source: NodeId::default(),
        rect,
        radius: [0.0; 4],
        fill: Some(fill),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    }
}

fn list(parts: Vec<Part>) -> FrameScene {
    FrameScene::new(Size::new(100.0, 100.0), Color::BLACK, parts)
}

fn snapshot(parts: Vec<Part>) -> SceneSnapshot {
    SceneSnapshot::new(&list(parts), 1.0, EXTENT, &mut GlyphCache::default(), false, false, None)
}

fn damage(before: &SceneSnapshot, after: &SceneSnapshot) -> Raster {
    Raster::for_damage(after.damage_since(before), EXTENT)
}

fn draw(rect: Rect, fill: Color) -> Part {
    Part::item(Item::Quad(quad(rect, fill)))
}

fn custom(rect: Rect, program: PaintProgram) -> CustomPaint {
    CustomPaint {
        fallback: quad(rect, Color::WHITE),
        program,
        mount: PaintMount::default(),
        exiting: false,
        input: PaintInput::from([0.0; 4]),
        opacity: 1.0,
    }
}

fn bounded(raster: Raster) -> DamageRect {
    let Raster::Damage(bounds) = raster else { panic!("expected a bounded raster, got {raster:?}") };
    bounds.bounds()
}

#[test]
fn matching_weak_manifest_and_scroll_snapshot_reuse_scene_metadata() {
    let source = NativeId(1).node();
    let chunk = ChunkRef::new(Arc::from([draw(Rect::new(15.0, 12.0, 8.0, 6.0), Color::WHITE)])).attached(16, source);
    let mut display = list(vec![Part::Chunk(chunk)]);
    let placement = |y| ScrollPlacement { offset: Vec2::new(0.0, y), scrollbars: [None, None] };
    display.scrolls.set(source, Some(placement(0.0)));
    let mut glyphs = GlyphCache::default();
    let before = SceneSnapshot::new(&display, 1.0, EXTENT, &mut glyphs, false, false, None);
    let same = SceneSnapshot::new(&display, 1.0, EXTENT, &mut glyphs, false, false, Some(&before));
    assert!(Arc::ptr_eq(before.scene.as_ref().unwrap(), same.scene.as_ref().unwrap()));
    assert_eq!(damage(&before, &same), Raster::Reuse);

    display.scrolls.set(source, Some(placement(4.0)));
    let scrolled = SceneSnapshot::new(&display, 1.0, EXTENT, &mut glyphs, false, false, Some(&same));
    assert!(!Arc::ptr_eq(before.scene.as_ref().unwrap(), scrolled.scene.as_ref().unwrap()));
    assert_eq!(bounded(damage(&same, &scrolled)).pixels_rect(), [14, 11, 10, 12]);
}

#[test]
fn cached_run_ink_can_follow_a_whole_pixel_scroll_without_rasterizing() {
    let run = GlyphRun {
        source: NodeId::default(),
        font: FontFace { id: FontId(41), data: (&[] as &[u8]).into(), index: 0 },
        size: 12.0,
        coords: vec![],
        embolden: false,
        skew: 0.0,
        color: Color::WHITE,
        colors: None,
        origin: Point::new(4.0, 8.0),
        glyphs: Arc::from([Glyph { id: 31, x: 0.0, y: 0.0, source_end: 1 }]),
    };
    let source = NativeId(1).node();
    let chunk = ChunkRef::new(Arc::from([Part::item(Item::Glyphs(run.clone()))])).attached(16, source);
    let mut list = list(vec![Part::Chunk(chunk)]);
    let scroll = |y| ScrollPlacement { offset: Vec2::new(0.0, y), scrollbars: [None, None] };
    list.scrolls.set(source, Some(scroll(0.0)));
    let mut glyphs = GlyphCache::default();
    let mut before = SceneSnapshot::new(&list, 1.0, EXTENT, &mut glyphs, false, false, None);
    // The empty fixture font has no raster. Supply previously recorded ink so we can
    // distinguish the per-run cache hit from another lookup in the glyph raster cache.
    let expected = Rect::new(4.0, 4.0, 6.0, 4.0);
    Arc::get_mut(before.scene.as_mut().unwrap()).unwrap().glyph_ink.insert(GlyphInkKey::new(&run, Vec2::default(), false), expected);

    list.scrolls.set(source, Some(scroll(6.0)));
    let after = SceneSnapshot::new(&list, 1.0, EXTENT, &mut glyphs, false, false, Some(&before));
    let scene = after.scene.as_ref().unwrap();
    let [Entry::Draw(draw)] = scene.entries.as_slice() else { panic!("expected cached glyph ink") };
    assert_eq!(draw.state.bounds, Rect::new(3.0, 9.0, 8.0, 6.0));
    assert_eq!(scene.glyph_ink[&GlyphInkKey::new(&run, Vec2::default(), false)], expected);
}

#[test]
fn shared_profile_uses_a_strict_sixty_percent_cutoff() {
    let damage = |width| DamageRegion::from_rects([Rect::new(0.0, 0.0, width, 100.0)], EXTENT);
    assert_eq!(Raster::for_damage(Some(damage(59.0)), EXTENT), Raster::Damage(damage(59.0)));
    let at = damage(60.0);
    assert_eq!(Raster::for_damage(Some(at), EXTENT), Raster::Full);
    let mut profile = FrameProfile::default();
    Raster::Damage(damage(59.0)).profile(&mut profile, EXTENT);
    assert!(profile.partial_raster);
    assert_eq!(profile.damage_area_ratio, 0.59);
    Raster::Full.profile(&mut profile, EXTENT);
    assert!(!profile.partial_raster);
    assert_eq!(profile.damage_area_ratio, 1.0);
}

#[test]
fn distant_edits_keep_the_space_between_them_clean() {
    let rects = [Rect::new(0.0, 0.0, 2.0, 2.0), Rect::new(98.0, 98.0, 2.0, 2.0)];
    let before = snapshot(rects.map(|rect| draw(rect, Color::BLACK)).into());
    let after = snapshot(rects.map(|rect| draw(rect, Color::WHITE)).into());
    let Raster::Damage(region) = damage(&before, &after) else { panic!("expected partial damage") };
    let pixels = region.rectangles().iter().map(|rect| rect.pixels_rect()).collect::<Vec<_>>();
    assert_eq!(pixels, [[0, 0, 3, 3], [97, 97, 3, 3]]);
}

#[test]
fn external_texture_revisions_and_material_params_damage_only_their_draws() {
    let area = Rect::new(70.0, 75.0, 10.0, 10.0);
    let external = |texture| {
        Part::item(Item::ExternalTexture(ExternalTexturePaint {
            source: NodeId::default(),
            texture,
            rect: area,
            bounds: area,
            radius: [0.0; 4],
            opacity: 1.0,
        }))
    };
    let make_handle = || {
        let handle = ExternalTextureHandle::new(ExternalTextureKind::Metal, (10, 10), ());
        handle.publish_frame(std::num::NonZeroU64::MIN);
        handle
    };
    let handle = make_handle();
    let texture = ChunkRef::new(Arc::from([external(handle.clone())])).bounded(area);
    let video = Part::Chunk(texture.clone());
    let material =
        custom(Rect::new(10.0, 10.0, 8.0, 6.0), ShaderMaterial::new(octara_model::custom::ShaderArtifact::Wgsl("test material")).into());
    let before = snapshot(vec![video.clone(), Part::item(Item::Custom(material.clone()))]);
    let same = before.clone();
    assert_eq!(damage(&before, &same), Raster::Reuse);

    let mut material = material;
    material.input.params[0] = 1.0;
    let after = snapshot(vec![video.clone(), Part::item(Item::Custom(material.clone()))]);
    assert_eq!(bounded(damage(&before, &after)).pixels_rect(), [8, 8, 12, 10]);

    for part in [external(make_handle()), Part::Chunk(ChunkRef::retained(texture.chunk.id, 1, texture.chunk.parts.clone()).bounded(area))] {
        let advanced = snapshot(vec![part, Part::item(Item::Custom(material.clone()))]);
        assert_eq!(bounded(damage(&after, &advanced)).pixels_rect(), [68, 73, 14, 14]);
    }
}

#[test]
fn external_content_can_advance_inside_the_same_manifest() {
    let area = Rect::new(15.0, 12.0, 8.0, 6.0);
    let texture = ExternalTextureHandle::new(ExternalTextureKind::Metal, (8, 6), ());
    let list = FrameScene::new(
        Size::new(100.0, 100.0),
        Color::BLACK,
        vec![Part::item(Item::ExternalTexture(ExternalTexturePaint {
            source: NodeId::default(),
            texture: texture.clone(),
            rect: area,
            bounds: area,
            radius: [0.0; 4],
            opacity: 1.0,
        }))],
    );
    let mut glyphs = GlyphCache::default();
    let mut read = |prior| SceneSnapshot::new(&list, 1.0, EXTENT, &mut glyphs, false, false, prior);
    let initial = read(None);
    assert!(matches!(damage(&initial, &read(Some(&initial))), Raster::Damage(_)));
    texture.publish_frame(std::num::NonZeroU64::MIN);
    let versioned = read(Some(&initial));
    assert_eq!(damage(&versioned, &read(Some(&versioned))), Raster::Reuse);
    texture.publish_frame(std::num::NonZeroU64::new(2).unwrap());
    assert!(matches!(damage(&versioned, &read(Some(&versioned))), Raster::Damage(_)));
}

#[test]
fn layer_placement_fade_changes_the_pixel_footprint() {
    let items: Arc<[Item]> = Arc::from([
        Item::PushLayer { source: NodeId::default(), opacity: 0.75 },
        Item::Quad(Quad {
            source: NodeId::default(),
            rect: Rect::new(15.0, 12.0, 8.0, 6.0),
            radius: [0.0; 4],
            fill: Some(Color::WHITE),
            gradient: None,
            border: [0.0; 4],
            border_color: Color::TRANSPARENT,
        }),
        Item::PopLayer,
    ]);
    let frame = |fade| snapshot(vec![Part::drawing(items.clone(), Vec2::default(), fade)]);
    assert!(matches!(damage(&frame(1.0), &frame(0.5)), Raster::Damage(_)));
}

#[test]
fn retained_geometry_does_not_keep_external_or_author_resources_alive() {
    let area = Rect::new(10.0, 10.0, 8.0, 6.0);
    let texture = ExternalTextureHandle::new(ExternalTextureKind::Metal, (8, 6), ());
    let external = texture.downgrade();
    let program = PaintProgram::from(CustomPass::new(CustomPassMode::Retained));
    let program_key = program.downgrade();
    let mut canvas = custom(area, program);
    canvas.input = PaintInput::with_data([0.0; 4], Arc::new(123));
    let data = canvas.input.downgrade_data().unwrap();
    let mount = canvas.mount.downgrade();
    let parts = vec![
        Part::item(Item::Custom(canvas)),
        Part::item(Item::ExternalTexture(ExternalTexturePaint {
            source: NodeId::default(),
            texture,
            rect: area,
            bounds: area,
            radius: [0.0; 4],
            opacity: 1.0,
        })),
    ];
    let previous = snapshot(parts);
    assert!(external.upgrade().is_none());
    assert!(program_key.upgrade().is_none());
    assert!(data.upgrade().is_none());
    assert!(mount.upgrade().is_none());
    assert_eq!(bounded(damage(&previous, &snapshot(vec![]))).pixels_rect(), [8, 8, 12, 10]);
}

#[test]
fn changed_clip_and_opacity_layer_damage_stays_with_the_visible_layer() {
    let layer = |opacity, radius| {
        vec![
            Part::item(Item::PushLayer { source: NodeId::default(), opacity }),
            Part::item(Item::PushClip { source: NodeId::default(), rect: Rect::new(7.0, 8.0, 9.0, 10.0), radius: [radius; 4] }),
            draw(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE),
            Part::item(Item::PopClip),
            Part::item(Item::PopLayer),
        ]
    };
    let before = snapshot(layer(0.5, 0.0));
    let after = snapshot(layer(0.8, 3.0));
    assert_eq!(bounded(damage(&before, &after)).pixels_rect(), [6, 7, 11, 12]);
}

#[test]
fn projection_damages_source_ink_beyond_the_window_in_its_destination() {
    let parts = |fill| {
        vec![
            Part::item(Item::PushTransform {
                source: NodeId::default(),
                rect: Rect::new(-100.0, 10.0, 20.0, 20.0),
                transform: Transform3D::default().translate(110.0, 0.0, 0.0),
            }),
            draw(Rect::new(-100.0, 10.0, 8.0, 8.0), fill),
            Part::item(Item::PopLayer),
        ]
    };
    let before = snapshot(parts(Color::WHITE));
    let after = snapshot(parts(Color::BLACK));
    let [x, y, w, h] = bounded(damage(&before, &after)).pixels_rect();
    assert!(x <= 10 && y <= 10 && x + w >= 18 && y + h >= 18);
}

#[test]
fn author_backdrop_repaints_its_prefix_crop() {
    let program = BackdropEffect::Shader(ShaderMaterial::new(octara_model::custom::ShaderArtifact::Wgsl(""))).into();
    let parts = vec![
        Part::item(Item::PushClip { source: NodeId::default(), rect: Rect::new(22.0, 30.0, 7.0, 10.0), radius: [2.0; 4] }),
        Part::item(Item::Custom(custom(Rect::new(20.3, 30.3, 20.7, 10.1), program))),
        Part::item(Item::PopClip),
    ];
    let display = list(parts);
    let mut glyphs = GlyphCache::default();
    let before = SceneSnapshot::new(&display, 1.0, EXTENT, &mut glyphs, false, false, None);
    let after = SceneSnapshot::new(&display, 1.0, EXTENT, &mut glyphs, false, false, Some(&before));
    assert!(Arc::ptr_eq(before.scene.as_ref().unwrap(), after.scene.as_ref().unwrap()));
    assert_eq!(bounded(damage(&before, &after)).pixels_rect(), [21, 29, 9, 12]);
}

#[test]
fn disjoint_offscreen_edits_do_not_fill_the_space_between_them() {
    let outside = |fill| vec![draw(Rect::new(-50.0, 20.0, 6.0, 8.0), fill), draw(Rect::new(144.0, 20.0, 6.0, 8.0), fill)];
    let before = snapshot(outside(Color::BLACK));
    let after = snapshot(outside(Color::WHITE));
    assert_eq!(damage(&before, &after), Raster::Reuse);
}
