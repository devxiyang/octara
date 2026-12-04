//! Host-independent window chrome, materials, and geometry.

use crate::model::geometry::{Point, Rect, Size};
use crate::model::theme::{ColorScheme, Theme};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Appearance and accessibility preferences supplied by the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemPreferences {
    pub color_scheme: ColorScheme,
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    /// Host baseline for glass opacity, from clear to opaque. Themes may override it.
    #[serde(skip_serializing_if = "is_clear_glass")]
    pub glass_opacity: f32,
    /// Preferred language as a BCP 47 tag.
    pub locale: Arc<str>,
    /// Preferred text size relative to the platform's default.
    pub text_scale: f32,
    pub high_contrast: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold_text: bool,
    /// Normalized contrast strength for glyph coverage.
    #[serde(skip_serializing_if = "is_default_font_contrast")]
    pub font_contrast: f32,
    #[serde(skip_serializing_if = "TextHintingPreference::is_auto")]
    pub font_hinting: TextHintingPreference,
}

impl Default for SystemPreferences {
    fn default() -> Self {
        Self {
            color_scheme: ColorScheme::default(),
            reduced_motion: false,
            reduced_transparency: false,
            glass_opacity: 0.0,
            locale: Arc::from("en-US"),
            text_scale: 1.0,
            high_contrast: false,
            bold_text: false,
            font_contrast: 1.0,
            font_hinting: TextHintingPreference::Auto,
        }
    }
}

fn is_default_font_contrast(value: &f32) -> bool {
    *value == 1.0
}

fn is_clear_glass(value: &f32) -> bool {
    *value == 0.0
}

/// Host preference for grayscale font grid fitting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextHintingPreference {
    #[default]
    Auto,
    None,
    Slight,
    Full,
}

impl TextHintingPreference {
    fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitlebarStyle {
    #[default]
    System,
    /// Content extends under the titlebar. The optional offset positions the
    /// leading window button from the top-left of the content area.
    HiddenInset { traffic_light_offset: Option<Point> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VibrancyMaterial {
    #[default]
    Sidebar,
    UnderWindowBackground,
    Titlebar,
    Popover,
    Hud,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMaterial {
    #[default]
    Opaque,
    Vibrancy(VibrancyMaterial),
}

/// Color space of the window's presentation surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowColorSpace {
    #[default]
    Srgb,
    /// Wide-gamut output with extended headroom when the surface supports it.
    DisplayP3Extended,
}

/// Appearance of the iOS status bar's foreground content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusBarStyle {
    /// Choose a contrasting foreground from the window theme's color scheme.
    #[default]
    Auto,
    Light,
    Dark,
    Hidden,
}

/// The desktop stacking priority of a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowLevel {
    #[default]
    Normal,
    Floating,
    AlwaysOnTop,
}

/// The presentation shared by the retained tree, renderer and host window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowPresentation {
    pub title: Arc<str>,
    pub theme: Theme,
    pub material: WindowMaterial,
    pub status_bar: StatusBarStyle,
    pub level: WindowLevel,
}

impl Default for WindowPresentation {
    fn default() -> Self {
        Self {
            title: "Octara".into(),
            theme: Theme::default(),
            material: WindowMaterial::default(),
            status_bar: StatusBarStyle::default(),
            level: WindowLevel::default(),
        }
    }
}

/// Urgency of a request to draw attention to the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAttention {
    Informational,
    Critical,
}

/// Chrome occupied within the content area, measured in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowChrome {
    pub titlebar_height: f32,
    pub traffic_light_rect: Option<Rect>,
    pub leading_inset: f32,
    pub trailing_inset: f32,
}

/// Live window bounds and presentation state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    /// Top-left of the outer window in screen coordinates, when available.
    pub position: Option<Point>,
    /// Content size in logical pixels.
    pub size: Size,
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Maximum available luminance relative to SDR white on the current display.
    #[serde(default = "sdr_headroom", skip_serializing_if = "has_sdr_headroom")]
    pub edr_headroom: f32,
    pub maximized: bool,
    pub fullscreen: bool,
}

fn sdr_headroom() -> f32 {
    1.0
}

fn has_sdr_headroom(value: &f32) -> bool {
    *value == sdr_headroom()
}

impl Default for WindowGeometry {
    fn default() -> Self {
        Self { position: None, size: Size::default(), scale: 0.0, edr_headroom: sdr_headroom(), maximized: false, fullscreen: false }
    }
}

/// Updates only the supplied window properties. Hosts report the accepted
/// values through `WindowGeometry`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometryRequest {
    pub position: Option<Point>,
    pub size: Option<Size>,
    pub maximized: Option<bool>,
    pub fullscreen: Option<bool>,
}
