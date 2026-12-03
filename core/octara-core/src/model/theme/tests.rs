use super::*;

#[test]
fn custom_tokens_scales_and_breakpoints() {
    const BRAND: ColorToken = ColorToken::custom("brand");
    let t = Theme::light().color(BRAND, rgb(0xff6600)).spacing(3.0).breakpoint(Breakpoint::Expanded, 900.0);
    assert_eq!(t.get(BRAND), rgb(0xff6600));
    assert_eq!(t.get(ColorToken::custom("nope")), MISSING);
    assert_eq!(t.spacing, 3.0);
    assert_eq!(t.breakpoint_of(899.0), Breakpoint::Medium);
    assert_eq!(t.breakpoint_of(900.0), Breakpoint::Expanded);
    assert_eq!(t.breakpoint_of(10.0), Breakpoint::Compact);
    assert_eq!(t.text_scale_of(FontSizeToken::Sm), TextScale::new(14.0, 20.0));
    assert_eq!(t.radius_of(RadiusToken::Sm), 4.0);
}

#[test]
fn semantic_defaults_meet_text_and_control_contrast() {
    use ColorToken::*;
    let surfaces = [Background, Surface, SurfaceElevated, SurfaceHover, SurfacePressed, SurfaceSelected];
    for theme in [Theme::light(), Theme::dark(), Theme::high_contrast()] {
        let check = |foreground, background, required| {
            let ratio = contrast(theme.get(foreground), theme.get(background));
            assert!(ratio >= required, "{} {foreground:?} on {background:?}: {ratio:.2} < {required:.1}", theme.name);
        };
        for surface in surfaces {
            for foreground in [Text, TextMuted, TextSubtle, Info, Success, Warning, Danger] {
                check(foreground, surface, 4.5);
            }
            for foreground in [Border, BorderStrong, Focus] {
                check(foreground, surface, 3.0);
            }
        }
        for accent in [Accent, AccentHover, AccentPressed] {
            check(AccentText, accent, 4.5);
        }
        check(Text, Selection, 4.5);
    }
}

#[test]
fn tailwind_typography_and_shape_scales() {
    use FontSizeToken::*;
    let theme = Theme::default();
    let sizes = [Xs, Sm, Base, Lg, Xl, Xl2, Xl3, Xl4, Xl5, Xl6, Xl7, Xl8, Xl9];
    assert_eq!(
        sizes.map(|size| theme.text_scale_of(size)).map(|s| (s.size, s.line_height)),
        [
            (12.0, 16.0),
            (14.0, 20.0),
            (16.0, 24.0),
            (18.0, 28.0),
            (20.0, 28.0),
            (24.0, 32.0),
            (30.0, 36.0),
            (36.0, 40.0),
            (48.0, 48.0),
            (60.0, 60.0),
            (72.0, 72.0),
            (96.0, 96.0),
            (128.0, 128.0),
        ]
    );
    use FontWeightToken::*;
    let weights = [Thin, ExtraLight, Light, Normal, Medium, Semibold, Bold, ExtraBold, Black];
    assert_eq!(weights.map(FontWeightToken::value), [100, 200, 300, 400, 500, 600, 700, 800, 900]);
    let leading =
        [LeadingToken::None, LeadingToken::Tight, LeadingToken::Snug, LeadingToken::Normal, LeadingToken::Relaxed, LeadingToken::Loose];
    assert_eq!(leading.map(LeadingToken::ratio), [1.0, 1.25, 1.375, 1.5, 1.625, 2.0]);
    let radii = [
        RadiusToken::None,
        RadiusToken::Xs,
        RadiusToken::Sm,
        RadiusToken::Md,
        RadiusToken::Lg,
        RadiusToken::Xl,
        RadiusToken::Xl2,
        RadiusToken::Xl3,
        RadiusToken::Xl4,
    ];
    assert_eq!(radii.map(|r| theme.radius_of(r)), [0.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0]);
    let shadows = [
        ShadowToken::None,
        ShadowToken::Xs2,
        ShadowToken::Xs,
        ShadowToken::Sm,
        ShadowToken::Md,
        ShadowToken::Lg,
        ShadowToken::Xl,
        ShadowToken::Xl2,
    ];
    assert_eq!(shadows.map(|s| theme.shadow_of(s).len()), [0, 1, 1, 2, 2, 2, 2, 1]);
    use ContainerWidthToken as C;
    let containers = [C::Xs3, C::Xs2, C::Xs, C::Sm, C::Md, C::Lg, C::Xl, C::Xl2, C::Xl3, C::Xl4, C::Xl5, C::Xl6, C::Xl7];
    assert_eq!(
        containers.map(|c| theme.container_of(c)),
        [256.0, 288.0, 320.0, 384.0, 448.0, 512.0, 576.0, 672.0, 768.0, 896.0, 1024.0, 1152.0, 1280.0]
    );
}

#[test]
fn scoped_colors_resolve_alpha_mixes_and_missing_tokens() {
    use ColorToken::*;
    let base = Theme::light().color(Accent, palette::BLACK).color(Surface, palette::WHITE);
    let custom = ColorToken::custom("chart");
    let omitted = ColorToken::custom("unknown");
    let mix = Accent.mix(Surface, 0.25);
    assert_eq!(mix.resolve(&base), (Color::new([0.25, 0.25, 0.25, 1.0]), None));
    assert_eq!(mix.with_alpha(0.4).resolve(&base), (Color::new([0.25, 0.25, 0.25, 0.4]), None));
    assert_eq!(omitted.alpha(0.1).resolve(&base), (MISSING, Some("unknown")));
    assert_eq!(Surface.mix(omitted, 0.5).resolve(&base), (MISSING, Some("unknown")));

    let (scoped, missing) = ThemePatch::default().scheme(ColorScheme::Dark).color(custom, mix).color(Accent, omitted).resolve(&base);
    assert_eq!(scoped.scheme, ColorScheme::Dark);
    assert_eq!(scoped.get(Surface), palette::WHITE);
    assert_eq!(custom.alpha(0.2).resolve(&scoped), (Color::new([0.25, 0.25, 0.25, 0.2]), None));
    assert_eq!(scoped.get(Accent), MISSING);
    assert_eq!(missing.as_slice(), &["unknown"]);
}

#[test]
fn theme_values_fit_inline_and_resolve_in_order() {
    const { assert!(!std::mem::needs_drop::<Theme>()) };
    let upper = BoxShadow::new(0.0, 1.0, palette::BLACK).blur_radius(2.0);
    let lower = BoxShadow::new(0.0, 2.0, palette::BLACK).blur_radius(4.0);
    let theme = Theme::dark()
        .color(ColorToken::custom(""), palette::BLACK)
        .color(ColorToken::custom(""), palette::WHITE)
        .shadow(ShadowToken::Md, [upper, lower]);
    assert_eq!(theme.custom_color_names().collect::<Vec<_>>(), [""]);
    assert_eq!(theme.get(ColorToken::custom("")), palette::WHITE);
    assert_eq!(theme.shadow_of(ShadowToken::Md), [upper, lower]);
    for (index, token) in ColorToken::BUILTIN.into_iter().enumerate() {
        assert_eq!(token.builtin_index(), Some(index as u8));
    }
}

#[test]
fn scopes_inherit_density_motion_scale_and_inner_radii() {
    let base = Theme::default().spacing(5.0);
    let (outer, _) = ThemePatch::default().density(Density::Compact).concentric_radius(16.0, 6.0).motion_scale(0.5).resolve(&base);
    let (inner, _) = ThemePatch::default().concentric_radius(outer.concentric_radius(), 9.0).resolve(&outer);
    let (sibling, _) = ThemePatch::default().density(Density::Comfortable).resolve(&base);
    assert_eq!(outer.concentric_radius(), 10.0);
    assert_eq!(inner.concentric_radius(), 2.0);
    assert_eq!(inner.density(), Density::Compact);
    assert_eq!(inner.spacing, 5.0);
    assert_eq!(inner.spacing_step(), 4.0);
    assert_eq!(inner.motion_scale(), 0.5);
    assert_eq!(sibling.spacing_step(), 6.25);
    assert_eq!(sibling.concentric_radius(), base.radius_of(RadiusToken::Md));
    assert_eq!(sibling.motion_scale(), 1.0);
}

#[test]
fn text_scale_resolves_tracking_in_em() {
    let theme = Theme::default();
    assert_eq!(theme.text_scale_of(FontSizeToken::Xs).tracking, 0.04);
    assert_eq!(theme.text_scale_of(FontSizeToken::Base).tracking, 0.0);
    assert_eq!(theme.text_scale_of(FontSizeToken::Xl3).tracking, -0.02);
    assert_eq!(theme.text_scale_of(FontSizeToken::Xl8).tracking, -0.03);
    let custom = TextScale::new(16.0, 24.0).with_tracking(0.125);
    assert_eq!(theme.text_scale(FontSizeToken::Base, custom).text_scale_of(FontSizeToken::Base).tracking_pixels(), 2.0);
}

#[test]
fn materials_resolve_glass_and_accessible_fallbacks() {
    let theme = Theme::dark().color(ColorToken::SurfaceElevated, rgb(0x102030).with_alpha(0.5));
    let tokens = [MaterialToken::GlassThin, MaterialToken::GlassRegular, MaterialToken::GlassThick, MaterialToken::GlassChrome];
    let styles = tokens.map(|token| token.resolve(&theme, false, false));
    let filters = styles.map(|style| style.backdrop.unwrap());
    assert!(filters[0].radius < filters[1].radius && filters[1].radius < filters[2].radius);
    assert_eq!(styles[1].fallback, rgb(0x102030));
    for (token, style) in tokens.into_iter().zip(styles) {
        let reduced = token.resolve(&theme, true, false);
        assert_eq!(reduced.fallback, style.fallback);
        assert_eq!(reduced.backdrop, None);
        let terminal = token.resolve(&theme, false, true);
        assert_eq!(terminal.backdrop, None);
        assert_eq!(terminal.terminal_border, Some(TerminalBorder::Rounded));
    }
    assert_eq!(MaterialToken::Surface.resolve(&theme, false, true).terminal_border, Some(TerminalBorder::Single));
}

#[test]
fn motion_tokens_use_springs_and_degrade_with_preferences() {
    use crate::model::motion::{Curve, Motion};

    let tokens = [MotionToken::Tactile, MotionToken::Snappy, MotionToken::Smooth];
    for (token, stiffness, bounce) in [(tokens[0], 650.0, 0.0), (tokens[1], 420.0, 0.04), (tokens[2], 260.0, 0.0)] {
        let Curve::Spring(spring) = token.resolve(1.0, false, false).layout else { panic!("expected spring") };
        assert!(((std::f32::consts::TAU / spring.duration).powi(2) - stiffness).abs() < 0.001);
        assert_eq!(spring.bounce, bounce);
        let Curve::Spring(scaled) = token.resolve(0.5, false, false).layout else { panic!("expected scaled spring") };
        assert_eq!(scaled.duration, spring.duration * 0.5);
        assert_eq!(token.resolve(1.0, true, false), Motion::NONE);
        assert_eq!(token.resolve(1.0, false, true), Motion::NONE);
        assert_eq!(token.resolve(0.0, false, false), Motion::NONE);
    }
    let color = MotionToken::Color.resolve(1.0, true, false);
    assert_eq!(color.layout, Curve::Instant);
    assert_eq!(color.color, Curve::EaseOut(0.12));
    assert_eq!(MotionToken::Color.resolve(1.0, false, true), Motion::NONE);
}
