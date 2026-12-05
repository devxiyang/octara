use color::{DisplayP3, LinearSrgb, Oklch};

use crate::model::geometry::Size;
use crate::model::window::WindowColorSpace;

use super::perceptual::{P3_LUMA, SRGB_LUMA, contrast_lc, display_luminance};
use super::*;

fn lightness(color: Color) -> f32 {
    color.convert::<Oklch>().components[0]
}

fn assert_palette_contracts(name: &str, theme: &Theme, gamut: WindowColorSpace) {
    use ColorToken::*;

    let p = theme.palette;
    let [recessed, canvas, surface, control_surface, elevated] =
        [p.recessed, p.canvas, p.surface, p.control_surface, p.elevated].map(lightness);
    assert!([p.recessed, p.canvas, p.surface, p.control_surface, p.elevated].iter().all(|color| color.components[3] == 1.0));
    match theme.scheme {
        ColorScheme::Light => {
            assert!(recessed < surface && surface < canvas, "{name}: light surface ramp");
            assert_eq!(p.canvas, p.control_surface, "{name}: light control face");
        }
        ColorScheme::Dark => {
            assert!(
                recessed < canvas && canvas < surface && surface < control_surface && control_surface <= elevated,
                "{name}: dark surface ramp"
            );
            let [fill, hover, selected] = [p.fill, p.fill_hover, p.fill_selected].map(lightness);
            assert!(fill < hover && hover < selected, "{name}: dark fill ramp");
        }
    }

    let luminance = |color: Color| match gamut {
        WindowColorSpace::Srgb => display_luminance(color.discard_alpha(), SRGB_LUMA),
        WindowColorSpace::DisplayP3Extended => display_luminance(color.convert::<DisplayP3>().discard_alpha(), P3_LUMA),
    };
    let contrast = |visible, bg| contrast_lc(luminance(visible), luminance(bg)).abs();
    for (background_token, label_min, border_min) in [(Canvas, 75.0, 22.0), (Surface, 70.0, 20.0)] {
        let background = theme.get(background_token);
        let composite = |token| {
            let visible = over(theme.get(token), background);
            let [r, g, b, a] = visible.components;
            assert!(a == 1.0 && [r, g, b].into_iter().all(f32::is_finite), "{name}: {token:?} on {background_token:?}: {visible:?}");
            visible
        };
        for token in [Border, Separator, Selection] {
            let alpha = theme.get(token).components[3];
            assert!(alpha > 0.0 && alpha < 1.0);
            assert_ne!(composite(token), background, "{name}: {token:?} on {background_token:?}");
        }
        for (token, minimum) in [(Label, label_min), (LabelSecondary, 45.0), (ControlBorder, border_min)] {
            let lc = contrast(composite(token), background);
            assert!(lc >= minimum, "{name}: {token:?} on {background_token:?} |Lc| {lc:.2} < {minimum}");
        }
        assert!(
            contrast(composite(ControlBorder), background) > contrast(composite(Border), background),
            "{name}: control and decorative strokes must remain distinct on {background_token:?}"
        );
    }
    for token in [Accent, AccentHover, AccentPressed] {
        let background = theme.get(token);
        let lc = contrast(over(p.on_accent, background), background);
        assert!(lc >= 60.0, "{name}: OnAccent on {token:?} |Lc| {lc:.2}");
    }
    assert_ne!(p.accent, p.accent_hover, "{name}: accent hover");
    assert_ne!(p.accent_pressed, p.accent_hover, "{name}: accent press");
}

#[test]
fn system_terminal_and_custom_seeds_meet_visual_contracts() {
    let srgb = WindowColorSpace::Srgb;
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        for theme in [Theme::system(scheme), Theme::terminal(scheme), Theme::terminal_logical_pixels(scheme)] {
            assert_palette_contracts(theme.name, &theme, srgb);
        }
        for contrast in [Contrast::Standard, Contrast::Increased] {
            for gamut in [srgb, WindowColorSpace::DisplayP3Extended] {
                for (name, neutral_hue, neutral_chroma, accent) in [
                    ("warm paper", 85.0, 0.018, oklch(0.58, 0.20, 45.0)),
                    ("cool slate", 253.0, 0.025, oklch(0.72, 0.12, 238.0)),
                    ("high chroma", 30.0, 0.0, oklch(0.71, 0.42, 145.0)),
                    ("gamut limits", 310.0, 0.1, oklch(0.02, 0.50, 310.0)),
                    ("black accent", 0.0, 0.0, oklch(0.0, 0.0, 0.0)),
                    ("white accent", 0.0, 0.0, oklch(1.0, 0.0, 0.0)),
                    ("non-finite", f32::NAN, f32::INFINITY, oklch(f32::NAN, f32::INFINITY, f32::NEG_INFINITY)),
                ] {
                    let theme = Theme::from_seed_in(ThemeSeed { scheme, neutral_hue, neutral_chroma, accent, contrast }, gamut);
                    assert_palette_contracts(&format!("{name} {scheme:?} {contrast:?} {gamut:?}"), &theme, gamut);
                }
            }
        }
    }
    assert_palette_contracts("high contrast", &Theme::high_contrast(), srgb);
}

#[test]
fn seed_tints_follow_their_neutral_and_accent_hues() {
    let seed =
        ThemeSeed { neutral_hue: 85.0, neutral_chroma: 0.02, accent: oklch(0.71, 0.42, 145.0), ..ThemeSeed::system(ColorScheme::Light) };
    let srgb = Theme::from_seed(seed);
    let p3 = Theme::from_seed_in(seed, WindowColorSpace::DisplayP3Extended);
    let gray = Theme::from_seed(ThemeSeed { neutral_chroma: 0.0, ..seed });
    let oklch = |color: Color| color.convert::<Oklch>().components;

    assert!((oklch(srgb.palette.surface)[2] - 85.0).abs() < 0.1);
    assert!(oklch(gray.palette.surface)[1] < 1e-5);
    assert!(oklch(p3.palette.accent)[1] > oklch(srgb.palette.accent)[1]);
    for token in [ColorToken::AccentBorder, ColorToken::AccentSubtle, ColorToken::Focus, ColorToken::Selection] {
        assert!((oklch(srgb.get(token))[2] - 145.0).abs() < 0.1, "{token:?}");
    }
}

#[test]
fn compiled_presets_and_terminal_modes_use_the_same_generator() {
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        let seed = ThemeSeed::system(scheme);
        let system = Theme::system(scheme);
        assert_eq!(system, Theme::from_seed(seed));
        assert_eq!(system.palette, seed.palette(false));
        let cells = Theme::terminal(scheme);
        let logical_pixels = Theme::terminal_logical_pixels(scheme);
        assert_eq!(cells.palette, system.palette);
        assert_eq!(logical_pixels.palette, system.palette);
        assert_eq!(cells.terminal_cell_size(), Some(Size::new(1.0, 1.0)));
        assert_eq!(logical_pixels.terminal_cell_size(), Some(Size::new(8.0, 16.0)));
        assert_eq!(cells.radius_of(RadiusToken::Medium), 1.0);
        assert_eq!(cells.text_scale_of(Font::Body), TextScale::new(1.0, 1.0));
        assert_eq!(logical_pixels.radius_of(RadiusToken::Medium), Metrics::default().radii[RadiusToken::Medium as usize]);
        assert_eq!(cells.motion_scale(), 0.0);
        assert_eq!(logical_pixels.motion_scale(), 0.0);
    }

    let seed = ThemeSeed { contrast: Contrast::Increased, ..ThemeSeed::system(ColorScheme::Dark) };
    let mut increased = Theme::high_contrast();
    assert_eq!(increased, Theme::from_seed(seed));
    assert_eq!(increased.palette, seed.palette(false));
    increased.set_color_scheme(ColorScheme::Light);
    assert_eq!(increased.palette, ThemeSeed { contrast: Contrast::Increased, ..ThemeSeed::system(ColorScheme::Light) }.palette(false));
}

#[test]
fn scheme_rebase_preserves_seed_and_semantic_token_overrides() {
    let seed = ThemeSeed { neutral_hue: 85.0, neutral_chroma: 0.02, ..ThemeSeed::system(ColorScheme::Light) };
    let mut custom = Theme::from_seed(seed);
    let custom_palette = custom.palette;
    custom.set_color_scheme(ColorScheme::Dark);
    assert_eq!(custom.palette, custom_palette);

    let mut system = Theme::terminal_logical_pixels(ColorScheme::Light).color(ColorToken::Recessed, rgb(0x111111));
    system.palette.control_surface = rgb(0xeeeeee);
    system.set_color_scheme(ColorScheme::Dark);
    assert_eq!(system.palette.recessed, rgb(0x111111));
    assert_eq!(system.palette.control_surface, rgb(0xeeeeee));
    assert_eq!(system.palette.control_border, Theme::system(ColorScheme::Dark).palette.control_border);
    assert_eq!(system.terminal_cell_size(), Some(Size::new(8.0, 16.0)));
}

#[test]
fn alpha_compositing_blends_in_linear_light() {
    let gray = over(Color::WHITE.with_alpha(0.5), Color::BLACK);
    assert_eq!(gray.to_rgba8(), rgb(0xbcbcbc).to_rgba8());
    for channel in &gray.convert::<LinearSrgb>().components[..3] {
        assert!((channel - 0.5).abs() < 1e-6);
    }
}
