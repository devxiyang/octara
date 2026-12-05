use super::*;

#[test]
fn custom_tokens_scales_and_breakpoints() {
    const BRAND: ColorToken = ColorToken::custom("brand");
    let t = Theme::system(crate::model::theme::ColorScheme::Light)
        .color(BRAND, rgb(0xff6600))
        .spacing(3.0)
        .breakpoint(Breakpoint::Expanded, 900.0);
    assert_eq!(t.get(BRAND), rgb(0xff6600));
    assert_eq!(t.get(ColorToken::custom("nope")), MISSING);
    assert_eq!(t.metrics.spacing, 3.0);
    assert_eq!(t.breakpoint_of(899.0), Breakpoint::Medium);
    assert_eq!(t.breakpoint_of(900.0), Breakpoint::Expanded);
    assert_eq!(t.breakpoint_of(10.0), Breakpoint::Compact);
    assert_eq!(t.text_scale_of(Font::Subheadline), Typography::default().subheadline);
    assert_eq!(t.radius_of(RadiusToken::Small), 6.0);
}

fn lightness(color: Color) -> f32 {
    color.discard_alpha().convert::<color::Oklch>().components[0]
}

#[test]
fn system_palette_has_opaque_surfaces_and_ordered_labels() {
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        let p = Theme::system(scheme).palette;
        assert!([p.canvas, p.surface, p.elevated, p.fill, p.fill_hover, p.fill_selected].iter().all(|c| c.components[3] == 1.0));
        assert!(contrast(p.label, p.canvas) >= 4.5);
        assert!(contrast(p.label_secondary, p.surface) >= 4.5);
        let hierarchy = [p.label, p.label_secondary, p.label_tertiary, p.label_quaternary].map(lightness);
        assert!(hierarchy.windows(2).all(|pair| { if scheme == ColorScheme::Dark { pair[0] > pair[1] } else { pair[0] < pair[1] } }));
    }
}

#[test]
fn typography_roles_pair_size_height_weight_and_tracking() {
    let theme = Theme::default();
    use Font::*;
    let sizes = [Caption, Subheadline, Body, Headline, Title3, Title2, Title1, LargeTitle];
    let expected = if cfg!(target_os = "ios") {
        [(12., 16.), (15., 20.), (17., 22.), (17., 22.), (20., 25.), (22., 28.), (28., 34.), (34., 41.)]
    } else {
        [(11., 14.), (12., 16.), (13., 18.), (13., 18.), (15., 20.), (17., 22.), (22., 28.), (26., 32.)]
    };
    assert_eq!(sizes.map(|role| theme.text_scale_of(role)).map(|metric| (metric.size, metric.line_height)), expected);
    assert_eq!(Headline.default_weight(), Weight::Semibold);
    assert_eq!(theme.text_scale_of(Title1).tracking, -0.015);
    assert_eq!(theme.text_scale_of(LargeTitle).tracking, -0.02);
}

#[test]
fn scoped_colors_resolve_alpha_mixes_and_missing_tokens() {
    use ColorToken::*;
    let base = Theme::system(crate::model::theme::ColorScheme::Light).color(Accent, Color::BLACK).color(Surface, Color::WHITE);
    let custom = ColorToken::custom("chart");
    let omitted = ColorToken::custom("unknown");
    let mix = Accent.mix(Surface, 0.25);
    assert_eq!(mix.resolve(&base), (Color::new([0.25, 0.25, 0.25, 1.0]), None));
    assert_eq!(mix.with_alpha(0.4).resolve(&base), (Color::new([0.25, 0.25, 0.25, 0.4]), None));
    assert_eq!(omitted.alpha(0.1).resolve(&base), (MISSING, Some("unknown")));
    assert_eq!(Surface.mix(omitted, 0.5).resolve(&base), (MISSING, Some("unknown")));

    let scoped = base.clone().override_with(|theme| {
        theme.scheme = ColorScheme::Dark;
        theme.set_color(custom, mix.resolve(&base).0);
        theme.set_color(Accent, ColorValue::from(omitted).resolve(&base).0);
    });
    assert_eq!(scoped.scheme, ColorScheme::Dark);
    assert_eq!(scoped.get(Surface), Color::WHITE);
    assert_eq!(custom.alpha(0.2).resolve(&scoped), (Color::new([0.25, 0.25, 0.25, 0.2]), None));
    assert_eq!(scoped.get(Accent), MISSING);
}

#[test]
fn theme_values_fit_inline_and_resolve_in_order() {
    const { assert!(!std::mem::needs_drop::<Theme>()) };
    let upper = BoxShadow::new(0.0, 1.0, Color::BLACK).blur_radius(2.0);
    let lower = BoxShadow::new(0.0, 2.0, Color::BLACK).blur_radius(4.0);
    let theme = Theme::system(crate::model::theme::ColorScheme::Dark)
        .color(ColorToken::custom(""), Color::BLACK)
        .color(ColorToken::custom(""), Color::WHITE)
        .shadow(Elevation::Floating, [upper, lower]);
    assert_eq!(theme.custom_color_names().collect::<Vec<_>>(), [""]);
    assert_eq!(theme.get(ColorToken::custom("")), Color::WHITE);
    assert_eq!(theme.shadow_of(Elevation::Floating), [upper, lower]);
    for (index, token) in ColorToken::BUILTIN.into_iter().enumerate() {
        assert_eq!(token.builtin_index(), Some(index as u8));
    }
}

#[test]
fn scopes_inherit_density_motion_scale_and_inner_radii() {
    let base = Theme::default().spacing(5.0);
    let outer = base.clone().with_density(Density::Compact).override_with(|theme| {
        theme.metrics.concentric_radius = Some(10.0);
        theme.motion.duration_scale = 0.5;
    });
    let inner = outer.clone().override_with(|theme| theme.metrics.concentric_radius = Some(2.0));
    let sibling = base.clone().with_density(Density::Comfortable);
    assert_eq!(outer.concentric_radius(), 10.0);
    assert_eq!(inner.concentric_radius(), 6.0);
    assert_eq!(inner.density(), Density::Compact);
    assert_eq!(inner.metrics.spacing, 5.0);
    assert_eq!(inner.spacing_step(), 4.0);
    assert_eq!(inner.motion_scale(), 0.5);
    assert_eq!(sibling.spacing_step(), 6.25);
    assert_eq!(sibling.concentric_radius(), base.radius_of(RadiusToken::Medium));
    assert_eq!(sibling.motion_scale(), 1.0);
}

#[test]
fn elevation_resolves_outer_shadows_and_inner_highlights_by_scheme_and_material() {
    use crate::model::style::Shadows;

    let elevation = Elevation::Floating;
    let shadow = Shadows::Token(elevation);
    let rim = ColorToken::custom("rim");
    let light = Theme::system(ColorScheme::Light).color(rim, Color::WHITE).with_rim_highlight(elevation, Some(rim.alpha(0.2)));
    let dark = light.clone().override_with(|theme| theme.set_color_scheme(ColorScheme::Dark));
    let highlight = Some(Color::WHITE.with_alpha(0.2));
    assert_eq!(shadow.resolve(&light), light.shadow_of(elevation));
    assert!(shadow.resolve(&dark).is_empty());
    assert_eq!(shadow.rim_highlight(&light, None), None);
    assert_eq!(shadow.rim_highlight(&light, Some(Material::GlassRegular)), highlight);
    assert_eq!(shadow.rim_highlight(&dark, None), highlight);
    assert_eq!(Shadows::Token(Elevation::Flat).rim_highlight(&dark, None), None);
    let without_rim = dark.clone().with_rim_highlight(elevation, None);
    assert_eq!(shadow.rim_highlight(&without_rim, None), None);

    let custom = Shadows::custom([BoxShadow::new(0.0, 1.0, Color::BLACK)]);
    assert_eq!(custom.resolve(&light), custom.resolve(&dark));
    assert_eq!(custom.rim_highlight(&dark, Some(Material::GlassRegular)), None);
}

#[test]
fn text_scale_resolves_tracking_in_em() {
    let theme = Theme::default();
    assert_eq!(theme.text_scale_of(Font::Caption).tracking, 0.0);
    assert_eq!(theme.text_scale_of(Font::Body).tracking, 0.0);
    assert_eq!(theme.text_scale_of(Font::LargeTitle).tracking, -0.02);
    let custom = TextScale::new(16.0, 24.0).with_tracking(0.125);
    assert_eq!(theme.text_scale(Font::Body, custom).text_scale_of(Font::Body).tracking_pixels(), 2.0);
}

#[test]
fn materials_resolve_glass_and_accessible_fallbacks() {
    let theme = Theme::system(crate::model::theme::ColorScheme::Dark).color(ColorToken::Elevated, rgb(0x102030).with_alpha(0.5));
    let tokens = [Material::GlassThin, Material::GlassRegular, Material::GlassThick, Material::GlassChrome];
    let styles = tokens.map(|token| token.resolve(&theme, false, 0.0, false));
    let filters = styles.map(|style| style.backdrop.unwrap());
    assert!(filters[0].radius < filters[1].radius && filters[1].radius < filters[2].radius);
    assert_eq!(styles[1].fallback, rgb(0x102030));
    for (token, style) in tokens.into_iter().zip(styles) {
        let reduced = token.resolve(&theme, true, 0.0, false);
        assert_eq!(reduced.fallback, style.fallback);
        assert_eq!(reduced.backdrop, None);
        let terminal = token.resolve(&theme, false, 0.0, true);
        assert_eq!(terminal.backdrop, None);
        assert_eq!(terminal.terminal_border, Some(TerminalBorder::Rounded));
    }
    assert_eq!(Material::Surface.resolve(&theme, false, 0.0, true).terminal_border, Some(TerminalBorder::Single));
}

#[test]
fn theme_duration_scale_applies_to_springs_and_timed_curves() {
    use crate::model::motion::Animation;
    assert_eq!(Animation::snappy().scaled(0.5), Animation::spring(0.11, 0.0));
    assert_eq!(Animation::ease_out(0.12).scaled(2.0), Animation::ease_out(0.24));
    assert_eq!(Animation::snappy().scaled(0.0), Animation::none());
}

#[test]
fn glass_opacity_adjusts_builtin_and_custom_optics() {
    use crate::model::backdrop::BackdropFilter;

    let mut theme = Theme::system(ColorScheme::Dark);
    let custom =
        BackdropFilter { tint: rgb(0x224466).with_alpha(0.25), highlight: 0.4, chromatic: 0.6, ..BackdropFilter::liquid_glass(8.0) };
    let fallback = rgb(0x112233);
    theme.materials.set(
        Material::Surface,
        MaterialStyle { fallback: fallback.with_alpha(0.4), backdrop: Some(custom), terminal_border: Some(TerminalBorder::Single) },
    );

    for material in [Material::GlassRegular, Material::Surface] {
        let clear = material.resolve(&theme, false, 0.0, false);
        let baseline = clear.backdrop.unwrap();
        if material == Material::Surface {
            assert_eq!(clear.fallback, fallback);
            assert_eq!(baseline, custom);
        }
        assert_eq!(clear.terminal_border, None);
        assert!(material.resolve(&theme, false, 0.998, false).backdrop.is_some());
        assert_eq!(material.resolve(&theme, false, 0.999, false).backdrop, None);

        let half = material.resolve(&theme, false, 0.5, false).backdrop.unwrap();
        assert_eq!(half.tint, baseline.tint.with_alpha(f32::midpoint(baseline.tint.components[3], 1.0)));
        assert_eq!(half.highlight, baseline.highlight * 0.5);
        assert_eq!(half.chromatic, baseline.chromatic * 0.5);
        assert_eq!(half.radius, baseline.radius);

        let themed = theme.clone().override_with(|theme| theme.set_glass_opacity(0.5));
        assert_eq!(material.resolve(&themed, false, 1.0, false).backdrop, Some(half));
        assert_eq!(material.resolve(&themed, true, 0.0, false).backdrop, None);
        assert_eq!(material.resolve(&themed, false, 0.0, true).backdrop, None);
    }
}

#[test]
fn glass_opacity_normalizes_overrides_and_host_baselines() {
    let material = Material::GlassRegular;
    let default = Theme::default();
    assert_eq!(default.glass_opacity(), None);
    let clear = material.resolve(&default, false, 0.0, false);
    for (authored, normalized) in [(f32::NAN, 0.0), (f32::INFINITY, 0.0), (f32::NEG_INFINITY, 0.0), (-1.0, 0.0), (1.5, 1.0)] {
        let theme = default.clone().override_with(|theme| theme.set_glass_opacity(authored));
        assert_eq!(theme.glass_opacity(), Some(normalized));
        assert_eq!(material.resolve(&theme, false, 0.42, false), material.resolve(&default, false, normalized, false));
        if normalized == 0.0 {
            assert_eq!(material.resolve(&default, false, authored, false), clear);
        }
    }
}

#[test]
fn window_defaults_follow_the_host_and_keep_local_overrides() {
    let dark = Theme::system(ColorScheme::Dark);
    let light = Theme::system(ColorScheme::Light);
    let mut following = Theme::default().spacing(7.0).color(ColorToken::Accent, light.palette.accent);
    // A direct override can happen to equal the new system palette.
    following.palette.surface = dark.palette.surface;
    following.resolve_system_color_scheme(ColorScheme::Dark);
    assert_eq!(following.scheme, ColorScheme::Dark);
    assert_eq!(following.palette.canvas, dark.palette.canvas);
    assert_eq!(following.palette.accent, light.palette.accent);
    following.resolve_system_color_scheme(ColorScheme::Light);
    assert_eq!(following.palette.canvas, light.palette.canvas);
    assert_eq!(following.palette.surface, dark.palette.surface);
    assert_eq!(following.metrics.spacing, 7.0);

    for mut fixed in [light, dark, Theme::high_contrast(), Theme::terminal(ColorScheme::Light)] {
        let original = fixed.clone();
        fixed.resolve_system_color_scheme(ColorScheme::Dark);
        fixed.resolve_system_color_scheme(ColorScheme::Light);
        assert_eq!(fixed, original);
    }

    following.set_color_scheme(ColorScheme::Light);
    following.resolve_system_color_scheme(ColorScheme::Dark);
    assert_eq!(following.scheme, ColorScheme::Light);
}

#[test]
fn system_surfaces_keep_the_approved_neutral_ramp() {
    let light = Theme::system(ColorScheme::Light).palette;
    let dark = Theme::system(ColorScheme::Dark).palette;
    assert_eq!(light.accent.to_rgba8(), rgb(0x007aff).to_rgba8());
    assert_eq!(dark.accent.to_rgba8(), rgb(0x0a84ff).to_rgba8());
    let dark_ramp = [dark.canvas, dark.surface, dark.elevated, dark.fill, dark.fill_hover, dark.fill_selected];
    for (actual, target) in dark_ramp.map(lightness).into_iter().zip([0.22, 0.255, 0.295, 0.325, 0.355, 0.385]) {
        assert!((actual - target).abs() < 0.006, "{actual} vs {target}");
    }
    assert_eq!(dark.fill_pressed, dark.fill_selected);
    assert!(lightness(light.surface) > lightness(light.fill));
    assert!(lightness(light.fill) > lightness(light.fill_selected));

    // The renderer blends these strokes in linear light.
    for (palette, strongest_border) in [(light, 0.93), (dark, 0.40)] {
        let visible = |stroke| over(stroke, palette.elevated);
        let border = lightness(visible(palette.border));
        if palette.canvas == Color::WHITE {
            assert!(border > strongest_border);
        } else {
            assert!(border < strongest_border);
        }
        assert!(contrast(visible(palette.outline), palette.canvas) >= 3.0);
    }
}
