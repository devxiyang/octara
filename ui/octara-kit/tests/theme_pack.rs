use octara::prelude::*;
use octara_inspect::HeadlessDriver;

struct ExternalPack;

static OVERLAY: ThemeTokenOverlay = ThemeTokenOverlay::new()
    .with_material(
        MaterialToken::Surface,
        MaterialStyle { fallback: Color::new([0.2, 0.4, 0.6, 1.0]), backdrop: None, terminal_border: None },
    )
    .with_motion(MotionToken::Snappy, Motion::NONE);

impl ThemePack for ExternalPack {
    fn theme(&self, scheme: ColorScheme) -> Theme {
        let base = if scheme == ColorScheme::Dark { Theme::dark() } else { Theme::light() };
        base.oklch_color(ColorToken::Accent, oklch(0.55, 0.1, 220.0)).with_density(Density::Compact).with_token_overlay(&OVERLAY)
    }
}

#[test]
fn pack_resolves_authored_tokens_in_the_kit_subtree() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |_| {
            octara_kit::theme::theme_pack(
                col().child(el().size(30).material(MaterialToken::Surface).motion(MotionToken::Snappy).test_id("surface")),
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
    assert_eq!(tree.visual(surface).motion, Motion::NONE);
}
