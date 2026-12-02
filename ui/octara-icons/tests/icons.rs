//! Verifies the bundled Phosphor shapes and their native rendering.

use octara::prelude::*;
use octara_icons::{self as icons, IconWeight};
use octara_model::{
    paint::{FillRule, PathStyle},
    theme::rgb,
};
use octara_pipeline::{NativeEngine, NativeEngineConfig};

#[test]
fn the_set_is_found_by_name_and_tag() {
    assert!(icons::ALL.len() >= 1500);
    assert!(icons::ALL.windows(2).all(|w| w[0].name < w[1].name));
    assert_eq!(icons::by_name("magnifying-glass").unwrap().name(), "magnifying-glass");
    assert_eq!(icons::by_name_with_weight("magnifying-glass", IconWeight::Fill).unwrap().name(), "magnifying-glass-fill");
    assert!(icons::by_name("no-such-icon").is_none());
    assert!(icons::search("search").iter().any(|e| e.name == "magnifying-glass"));
    assert_eq!(icons::search("house")[0].name, "house");
    for e in icons::ALL {
        for weight in [IconWeight::Regular, IconWeight::Fill] {
            let icon = e.icon.weight(weight);
            if weight == IconWeight::Regular {
                assert_eq!(icon.name(), e.name);
            } else {
                assert_eq!(icon.name(), format!("{}-fill", e.name));
            }
            assert_eq!(icon.view_box(), Rect::new(0.0, 0.0, 256.0, 256.0));
            assert_eq!(icon.shapes().len(), 1, "{}", e.name);
            assert_eq!(icon.shapes()[0].style, PathStyle::Fill(FillRule::NonZero), "{}", e.name);
            assert!(icon.shapes()[0].path.bounds().is_some(), "{}", e.name);
        }
    }
}

#[test]
fn icons_draw_in_the_text_color() {
    let mut app = App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default())));
    let window = app
        .open_window(WindowOptions::default(), |_| {
            row()
                .p(sp(4.0))
                .gap(sp(4.0))
                .child(icon(icons::MAGNIFYING_GLASS.into()).test_id("glass"))
                .child(icon(icons::HOUSE.into()).test_id("home").label("Home"))
                .child(icon(icons::X.into()).test_id("x").size(sp(8.0)).text_color(rgb(0xff0000)))
                .child(row().text_color(rgb(0x0000ff)).child(icon(icons::HEART.filled()).test_id("heart").size(sp(6.0))))
        })
        .unwrap();
    let window = app.runtime().window(window).unwrap();
    let tree = window.tree();
    let x = tree.test_ids("x")[0];
    let heart = tree.test_ids("heart")[0];
    let home = tree.test_ids("home")[0];
    let glass = tree.test_ids("glass")[0];
    assert_eq!(window.geometry(glass).unwrap().rect.w, 16.0);
    assert_eq!(tree.semantics(home).unwrap().label.as_deref(), Some("Home"));
    let display = window.last_commit().unwrap().draw.as_deref().unwrap();
    let red: Vec<_> = display.paths().filter(|p| p.source == x).collect();
    assert_eq!(red.len(), 1);
    assert!(red.iter().all(|p| p.color == rgb(0xff0000) && (p.transform.xx - 32.0 / 256.0).abs() < 1e-6));
    let blue: Vec<_> = display.paths().filter(|p| p.source == heart).collect();
    assert_eq!(blue.len(), 1);
    assert!(blue.iter().all(|p| p.color == rgb(0x0000ff)));
    assert_eq!(blue[0].style, PathStyle::Fill(FillRule::NonZero));

    #[cfg(target_os = "macos")]
    {
        let projection = octara_pipeline::GpuProjection::from_draw(display).unwrap();
        let (width, height) = octara_render::pixels::dimensions((display.size.width, display.size.height), 2.0).unwrap();
        let shot = octara_gpu::capture(&projection.scene, width, height, 2.0).unwrap();
        let r = window.geometry(x).unwrap().rect;
        let c = shot.pixel(((r.x + r.w / 2.0) * 2.0) as u32, ((r.y + r.h / 2.0) * 2.0) as u32).unwrap();
        assert!(c[0] > 200 && c[1] < 60 && c[2] < 60, "{c:?}");
    }
}
