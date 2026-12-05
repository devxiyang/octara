//! Neutral terminal surfaces and semantic glyphs.

use octara::prelude::*;
use octara::tui::{IconProfile, TuiCapabilitiesKey, TuiPaletteKey, mix_oklab};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntaxPalette {
    pub keyword: Color,
    pub string: Color,
    pub type_name: Color,
    pub function: Color,
    pub comment: Color,
    pub number: Color,
    pub operator: Color,
    pub punctuation: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TuiTheme {
    pub canvas: Color,
    pub surface: Color,
    pub elevated: Color,
    pub primary: Color,
    pub secondary: Color,
    pub muted: Color,
    pub subtle: Color,
    pub separator: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub info: Color,
    pub selection: Color,
    pub hover: Color,
    pub active: Color,
    pub focus_ring: Color,
    pub scrim: Color,
    pub accent_surface: Color,
    pub accent_foreground: Color,
    pub diff_added_bg: Color,
    pub diff_added_word: Color,
    pub diff_removed_bg: Color,
    pub diff_removed_word: Color,
    pub search_match: Color,
    pub search_active: Color,
    pub syntax: SyntaxPalette,
    pub(crate) adaptive_surfaces: [bool; 2],
}

impl TuiTheme {
    pub fn for_scheme(scheme: ColorScheme) -> Self {
        if scheme == ColorScheme::Light {
            Self {
                canvas: rgb(0xf3f3f4),
                surface: rgb(0xfafafa),
                elevated: rgb(0xffffff),
                primary: rgb(0x232428),
                secondary: rgb(0x4e5056),
                muted: rgb(0x646870),
                subtle: rgb(0x747983),
                separator: rgb(0xc4c7cd),
                accent: rgb(0x315d97),
                success: rgb(0x35664f),
                warning: rgb(0x815b24),
                danger: rgb(0xa53d48),
                info: rgb(0x355f86),
                selection: rgb(0xd8e4f2),
                hover: rgb(0xe9e9eb),
                active: rgb(0xdde2eb),
                focus_ring: rgb(0x365f97),
                scrim: rgb(0x000000).with_alpha(0.55),
                accent_surface: rgb(0xe1eaf6),
                accent_foreground: rgb(0x244873),
                diff_added_bg: rgb(0xe3efe7),
                diff_added_word: rgb(0x246047),
                diff_removed_bg: rgb(0xf6e4e6),
                diff_removed_word: rgb(0x952e40),
                search_match: rgb(0xe6e2c5),
                search_active: rgb(0xcfb94c),
                adaptive_surfaces: [false; 2],
                syntax: SyntaxPalette {
                    keyword: rgb(0x6f458f),
                    string: rgb(0x3e6a43),
                    type_name: rgb(0x335e7e),
                    function: rgb(0x385c91),
                    comment: rgb(0x737782),
                    number: rgb(0x8a5031),
                    operator: rgb(0x474950),
                    punctuation: rgb(0x62656e),
                },
            }
        } else {
            Self {
                canvas: rgb(0x151619),
                surface: rgb(0x1d1e22),
                elevated: rgb(0x27292e),
                primary: rgb(0xe7e8ea),
                secondary: rgb(0xb5b9bf),
                muted: rgb(0x9298a2),
                subtle: rgb(0x777e88),
                separator: rgb(0x41454c),
                accent: rgb(0x91b5ee),
                success: rgb(0x91c7a9),
                warning: rgb(0xd7b47a),
                danger: rgb(0xe2a1a7),
                info: rgb(0x9eb9d5),
                selection: rgb(0x354461),
                hover: rgb(0x2c2e34),
                active: rgb(0x353c48),
                focus_ring: rgb(0xa2beeb),
                scrim: rgb(0x000000).with_alpha(0.55),
                accent_surface: rgb(0x283955),
                accent_foreground: rgb(0xc4d8fa),
                diff_added_bg: rgb(0x263a32),
                diff_added_word: rgb(0xa8d4ba),
                diff_removed_bg: rgb(0x402e36),
                diff_removed_word: rgb(0xedb4bc),
                search_match: rgb(0x48432c),
                search_active: rgb(0xa89652),
                adaptive_surfaces: [false; 2],
                syntax: SyntaxPalette {
                    keyword: rgb(0xc3a0de),
                    string: rgb(0xa8c894),
                    type_name: rgb(0xa1c5d8),
                    function: rgb(0x9bb8e9),
                    comment: rgb(0x9097a1),
                    number: rgb(0xd9ab8e),
                    operator: rgb(0xc4c8ce),
                    punctuation: rgb(0xa8adb6),
                },
            }
        }
    }

    pub fn from_seed(seed: ThemeSeed) -> Self {
        let mut theme = Self::for_scheme(seed.polarity);
        let canvas = seed.canvas.with_alpha(1.0);
        let neutral = if seed.polarity == ColorScheme::Dark { Color::WHITE } else { Color::BLACK };
        let toward_text = |amount| mix_oklab(canvas, neutral, amount);
        let accent = |amount| mix_oklab(canvas, seed.accent, amount);
        theme.canvas = canvas;
        theme.surface = toward_text(0.046);
        theme.elevated = toward_text(0.083);
        theme.primary = toward_text(0.90);
        theme.secondary = toward_text(0.72);
        theme.muted = toward_text(0.56);
        theme.subtle = toward_text(0.44);
        theme.separator = toward_text(0.27);
        theme.hover = toward_text(0.10);
        theme.active = accent(0.32);
        theme.accent = seed.accent;
        theme.focus_ring = mix_oklab(seed.accent, neutral, 0.18);
        theme.selection = accent(0.34);
        theme.accent_surface = accent(0.22);
        theme.accent_foreground = mix_oklab(seed.accent, neutral, 0.50);
        theme.success = mix_oklab(theme.success, seed.accent, 0.10);
        theme.warning = mix_oklab(theme.warning, seed.accent, 0.09);
        theme.danger = mix_oklab(theme.danger, seed.accent, 0.06);
        theme.info = mix_oklab(theme.info, seed.accent, 0.26);
        theme.diff_added_bg = mix_oklab(canvas, theme.success, 0.16);
        theme.diff_removed_bg = mix_oklab(canvas, theme.danger, 0.16);
        theme.diff_added_word = mix_oklab(theme.success, neutral, 0.22);
        theme.diff_removed_word = mix_oklab(theme.danger, neutral, 0.22);
        theme.search_match = mix_oklab(canvas, theme.warning, 0.29);
        theme.search_active = mix_oklab(canvas, theme.warning, 0.65);
        theme.syntax.keyword = mix_oklab(theme.syntax.keyword, seed.accent, 0.18);
        theme.syntax.string = mix_oklab(theme.syntax.string, seed.accent, 0.12);
        theme.syntax.type_name = mix_oklab(theme.syntax.type_name, seed.accent, 0.22);
        theme.syntax.function = theme.accent_foreground;
        theme.syntax.comment = theme.muted;
        theme.syntax.number = mix_oklab(theme.syntax.number, seed.accent, 0.12);
        theme.syntax.operator = theme.secondary;
        theme.syntax.punctuation = theme.subtle;
        theme
    }

    pub fn with_surface_mode(mut self, mode: ThemeSurfaceMode) -> Self {
        if mode == ThemeSurfaceMode::TerminalAdaptive {
            let polarity = if self.canvas.components[0] < self.primary.components[0] { ColorScheme::Dark } else { ColorScheme::Light };
            self.adaptive_surfaces = [true; 2];
            self.anchor_surfaces(self.canvas, polarity);
            self.canvas = self.canvas.with_alpha(0.0);
        } else {
            self.adaptive_surfaces = [false; 2];
            self.canvas = self.canvas.with_alpha(1.0);
        }
        self
    }

    fn anchor_surfaces(&mut self, background: Color, polarity: ColorScheme) {
        let bias = if polarity == ColorScheme::Dark { Color::WHITE } else { Color::BLACK };
        if self.adaptive_surfaces[0] {
            self.surface = mix_oklab(background, bias, 0.045).with_alpha(0.74);
        }
        if self.adaptive_surfaces[1] {
            self.elevated = mix_oklab(background, bias, 0.088).with_alpha(0.84);
        }
    }

    pub fn read(read: &mut ReadCx<'_>, env: Env) -> Self {
        let mut theme = match read.env_key::<TuiThemeKey>() {
            Some(theme) => read.get(theme),
            None => Self::for_scheme(read.get(env.color_scheme)),
        };
        if theme.adaptive_surfaces != [false; 2]
            && let Some(palette) = read.env_key::<TuiPaletteKey>()
        {
            let palette = read.get(palette);
            if let Some(background) = palette.background {
                let polarity = palette.scheme.unwrap_or_else(|| read.get(env.color_scheme));
                theme.anchor_surfaces(background, polarity);
            }
        }
        if !read.get(env.appears_active) {
            let neutral = mix_oklab(theme.surface, theme.primary, 0.31);
            theme.accent = mix_oklab(theme.accent, neutral, 0.62);
            theme.focus_ring = mix_oklab(theme.focus_ring, neutral, 0.66);
            theme.selection = mix_oklab(theme.selection, neutral, 0.50);
        }
        if read.get(env.contrast) == Contrast::Increased {
            theme.separator = mix_oklab(theme.separator, theme.primary, 0.50);
            theme.muted = mix_oklab(theme.muted, theme.primary, 0.40);
            theme.subtle = mix_oklab(theme.subtle, theme.primary, 0.52);
        }
        theme
    }
}

pub struct TuiThemeKey;

impl EnvKey for TuiThemeKey {
    type Value = ReadSignal<TuiTheme>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeSeed {
    pub polarity: ColorScheme,
    pub canvas: Color,
    pub accent: Color,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeSurfaceMode {
    #[default]
    Opaque,
    TerminalAdaptive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuiIcon {
    Check,
    Close,
    Expand,
    Collapse,
    Search,
    Active,
    Inactive,
    LeftBar,
    Track,
    Thumb,
    Rule,
    External,
    Warning,
    Info,
    Modifier,
    Spark,
}

impl TuiIcon {
    pub fn glyph(self, profile: IconProfile) -> &'static str {
        if profile == IconProfile::NerdFont {
            match self {
                Self::Search => return "\u{f002}",
                Self::External => return "\u{f08e}",
                Self::Warning => return "\u{f071}",
                Self::Info => return "\u{f05a}",
                _ => {}
            }
        }
        match self {
            Self::Check => "✓",
            Self::Close => "×",
            Self::Expand => "▸",
            Self::Collapse => "▾",
            Self::Search => "⌕",
            Self::Active => "●",
            Self::Inactive => "○",
            Self::LeftBar => "▎",
            Self::Track => "│",
            Self::Thumb => "┃",
            Self::Rule => "─",
            Self::External => "↗",
            Self::Warning => "⚠",
            Self::Info => "ℹ",
            Self::Modifier => "⎇",
            Self::Spark => "✦",
        }
    }

    pub fn view(self, build: &mut BuildCx<'_>) -> El {
        let caps = build.env_key::<TuiCapabilitiesKey>();
        text(move |read: &mut ReadCx<'_>| self.glyph(caps.map_or(IconProfile::Unicode, |caps| read.get(caps).icons)))
            .width(1)
            .shrink(0.0)
            .selectable(false)
            .a11y_hidden()
    }
}
