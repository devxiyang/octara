//! Verifies the bundled Phosphor shapes and their native rendering.

use octara::prelude::*;
use octara_core::model::{
    paint::{FillRule, PathStyle, Transform},
    theme::rgb,
};
use octara_kit::icons::{self as icons, IconWeight};
use octara_pipeline::{DrawRole, NativeEngine, NativeEngineConfig};
use octara_render::{
    curves::{CURVE_FILL_EVEN_ODD, CurveBuf},
    frame::DrawPayload,
};

#[cfg(target_os = "macos")]
use octara_render_metal::{GpuContext, MetalFrameSession};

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
    let mut options = WindowOptions::default();
    options.viewport.scale = 2.0;
    let window = app
        .open_window(options, |_| {
            hstack()
                .padding(spacing_steps(4.0))
                .spacing(spacing_steps(4.0))
                .child(icon(icons::MAGNIFYING_GLASS.into()).test_id("glass"))
                .child(icon(icons::HOUSE.into()).test_id("home").label("Home"))
                .child(icon(icons::X.into()).test_id("x").size(spacing_steps(8.0)).foreground(rgb(0xff0000)))
                .child(hstack().foreground(rgb(0x0000ff)).child(icon(icons::HEART.filled()).test_id("heart").size(spacing_steps(6.0))))
        })
        .unwrap();
    let runtime = app.runtime().window(window).unwrap();
    let tree = runtime.tree();
    let x = tree.test_ids("x")[0];
    let heart = tree.test_ids("heart")[0];
    let home = tree.test_ids("home")[0];
    let glass = tree.test_ids("glass")[0];
    assert_eq!(runtime.geometry(glass).unwrap().rect.w, tree.theme().text_scale_of(Font::Body).size);
    assert_eq!(tree.semantics(home).unwrap().label.as_deref(), Some("Home"));
    let observed = app
        .runtime_mut()
        .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
            let viewport = engine.latest().unwrap().viewport.clone();
            engine.sample_capture(tree, viewport, std::time::Duration::ZERO).unwrap().observe().unwrap()
        })
        .unwrap();
    let curves = |node| observed.draws_for(node).filter(|draw| draw.role == DrawRole::Outline).collect::<Vec<_>>();
    let red = curves(x);
    let [red] = red.as_slice() else { panic!("one red curve primitive") };
    assert_eq!(red.item.color, octara_render::frame::pack_half4([1.0, 0.0, 0.0, 1.0]));
    let icon = icons::X.to_icon();
    let shape = &icon.shapes()[0];
    let scale = 32.0 / 256.0;
    let [scaled_x0, _, scaled_x1, _] =
        CurveBuf::default().add_path(&shape.path, &shape.style, Transform::scale(scale, scale)).unwrap().bounds;
    let width = red.local_bounds().w;
    assert!((width - (scaled_x1 - scaled_x0)).abs() < 0.01, "curve extent {width}, expected {}", scaled_x1 - scaled_x0);
    let blue = curves(heart);
    let [blue] = blue.as_slice() else { panic!("one blue curve primitive") };
    assert_eq!(blue.item.color, octara_render::frame::pack_half4([0.0, 0.0, 1.0, 1.0]));
    let Some(DrawPayload::Curve(curve)) = blue.item.decoded_payload() else { panic!("curve payload") };
    assert_eq!(curve.fill_flags & CURVE_FILL_EVEN_ODD, 0);

    #[cfg(target_os = "macos")]
    {
        let context = GpuContext::system_default_frame().unwrap();
        let mut session = MetalFrameSession::new(context).unwrap();
        let shot = session.capture(observed.view(), &observed.assets).unwrap();
        let r = red.bounds();
        let c = shot.pixel(((r.x + r.w / 2.0) * 2.0) as u32, ((r.y + r.h / 2.0) * 2.0) as u32).unwrap();
        assert!(c[0] > 200 && c[1] < 60 && c[2] < 60, "{c:?}");
    }
}
