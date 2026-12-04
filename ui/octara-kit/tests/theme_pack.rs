#![cfg(not(target_arch = "wasm32"))]

use octara::prelude::*;
use octara_inspect::HeadlessDriver;

struct ExternalPack;

impl ThemePack for ExternalPack {
    fn theme(&self, scheme: ColorScheme) -> Theme {
        let base =
            if scheme == ColorScheme::Dark { Theme::system(octara::ColorScheme::Dark) } else { Theme::system(octara::ColorScheme::Light) };
        base.oklch_color(ColorToken::Accent, oklch(0.55, 0.1, 220.0)).with_density(Density::Compact).override_with(|theme| {
            theme.materials.set(
                Material::Surface,
                MaterialStyle { fallback: Color::new([0.2, 0.4, 0.6, 1.0]), backdrop: None, terminal_border: None },
            );
            theme.motion.duration_scale = 0.0;
        })
    }
}

#[test]
fn pack_resolves_authored_tokens_in_the_kit_subtree() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |_| {
            octara_kit::theme::theme_pack(
                vstack().child(hstack().size(30).material(Material::Surface).animation(Animation::snappy()).test_id("surface")),
                &ExternalPack,
                ColorScheme::Dark,
            )
        })
        .unwrap();
    let tree = driver.app().runtime().window(window).unwrap().tree();
    let surface = tree.test_ids("surface")[0];
    let theme = tree.theme_at(surface);
    assert_eq!(theme.scheme, ColorScheme::Dark);
    assert_eq!(theme.density(), Density::Compact);
    assert_eq!(theme.get(ColorToken::Accent), ExternalPack.theme(ColorScheme::Dark).get(ColorToken::Accent));
    assert_eq!(tree.visual(surface).background, Some(Color::new([0.2, 0.4, 0.6, 1.0])));
    assert_eq!(tree.visual(surface).animation, Animation::none());
}
