//! Neutral terminal surfaces and semantic glyphs.

use octara::prelude::*;
use octara::tui::{IconProfile, TuiCapabilitiesKey};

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
    pub syntax: SyntaxPalette,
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

    pub fn read(read: &mut ReadCx<'_>, env: Env) -> Self {
        Self::for_scheme(read.get(env.color_scheme))
    }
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
