//! Optional, declarative theme loading.

use crate::{ThemeSeed, ThemeSurfaceMode, TuiTheme};
use octara::{Color, ColorScheme};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt, fs::File, io::Read, path::Path};

const MAX_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum ThemeLoadError {
    Io(std::io::Error),
    Format,
    TooLarge,
    Json(serde_json::Error),
    Toml(Box<toml::de::Error>),
    Color { token: String },
    UnknownToken(String),
}

impl fmt::Display for ThemeLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Format => f.write_str("theme file must have a .json or .toml extension"),
            Self::TooLarge => f.write_str("theme file exceeds 64 KiB"),
            Self::Json(error) => error.fmt(f),
            Self::Toml(error) => error.fmt(f),
            Self::Color { token } => write!(f, "{token} must be a #RRGGBB or #RRGGBBAA color"),
            Self::UnknownToken(token) => write!(f, "unknown theme token {token}"),
        }
    }
}

impl std::error::Error for ThemeLoadError {}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Polarity {
    #[default]
    Dark,
    Light,
}

impl From<Polarity> for ColorScheme {
    fn from(value: Polarity) -> Self {
        match value {
            Polarity::Dark => Self::Dark,
            Polarity::Light => Self::Light,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SurfaceMode {
    #[default]
    Opaque,
    TerminalAdaptive,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seed {
    canvas: String,
    accent: String,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ThemeFile {
    polarity: Polarity,
    surface_mode: SurfaceMode,
    seed: Option<Seed>,
    tokens: BTreeMap<String, String>,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self { polarity: Polarity::default(), surface_mode: SurfaceMode::default(), seed: None, tokens: BTreeMap::new() }
    }
}

impl ThemeFile {
    fn resolve(self) -> Result<TuiTheme, ThemeLoadError> {
        let polarity = self.polarity.into();
        let mut theme = if let Some(seed) = &self.seed {
            TuiTheme::from_seed(ThemeSeed {
                polarity,
                canvas: color("seed.canvas", &seed.canvas)?,
                accent: color("seed.accent", &seed.accent)?,
            })
        } else {
            TuiTheme::for_scheme(polarity)
        };
        for (token, value) in &self.tokens {
            *token_mut(&mut theme, token).ok_or_else(|| ThemeLoadError::UnknownToken(token.clone()))? = color(token, value)?;
        }
        if matches!(self.surface_mode, SurfaceMode::TerminalAdaptive) {
            let overrides = [self.tokens.contains_key("surface"), self.tokens.contains_key("elevated")];
            let (surface, elevated) = (theme.surface, theme.elevated);
            theme = theme.with_surface_mode(ThemeSurfaceMode::TerminalAdaptive);
            if overrides[0] {
                theme.surface = surface;
            }
            if overrides[1] {
                theme.elevated = elevated;
            }
            theme.adaptive_surfaces = overrides.map(|overridden| !overridden);
        }
        Ok(theme)
    }
}

impl TuiTheme {
    /// Loads a theme file by extension. Colors use CSS-style RGB or RGBA hex syntax.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ThemeLoadError> {
        let path = path.as_ref();
        let parse = match path.extension().and_then(|extension| extension.to_str()) {
            Some("json") => Self::from_json,
            Some("toml") => Self::from_toml,
            _ => return Err(ThemeLoadError::Format),
        };
        let mut bytes = Vec::new();
        File::open(path).map_err(ThemeLoadError::Io)?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(ThemeLoadError::Io)?;
        if bytes.len() > MAX_BYTES {
            return Err(ThemeLoadError::TooLarge);
        }
        let input =
            std::str::from_utf8(&bytes).map_err(|error| ThemeLoadError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error)))?;
        parse(input)
    }

    /// Accepts optional polarity, surface_mode, seed, and tokens.
    pub fn from_json(input: &str) -> Result<Self, ThemeLoadError> {
        if input.len() > MAX_BYTES {
            return Err(ThemeLoadError::TooLarge);
        }
        serde_json::from_str::<ThemeFile>(input).map_err(ThemeLoadError::Json)?.resolve()
    }

    /// Accepts optional polarity, surface_mode, a seed table, and a tokens table.
    pub fn from_toml(input: &str) -> Result<Self, ThemeLoadError> {
        if input.len() > MAX_BYTES {
            return Err(ThemeLoadError::TooLarge);
        }
        toml::from_str::<ThemeFile>(input).map_err(|error| ThemeLoadError::Toml(Box::new(error)))?.resolve()
    }
}

fn color(token: &str, source: &str) -> Result<Color, ThemeLoadError> {
    let parse = || {
        let hex = source.strip_prefix('#')?;
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut components = [1.0; 4];
        for (index, component) in components.iter_mut().take(hex.len() / 2).enumerate() {
            *component = f32::from(u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?) / 255.0;
        }
        Some(Color::new(components))
    };
    parse().ok_or_else(|| ThemeLoadError::Color { token: token.into() })
}

fn token_mut<'a>(theme: &'a mut TuiTheme, token: &str) -> Option<&'a mut Color> {
    macro_rules! fields {
        ($($name:ident),+ $(,)?) => {
            match token {
                $(stringify!($name) => &mut theme.$name,)+
                "syntax.keyword" => &mut theme.syntax.keyword,
                "syntax.string" => &mut theme.syntax.string,
                "syntax.type_name" => &mut theme.syntax.type_name,
                "syntax.function" => &mut theme.syntax.function,
                "syntax.comment" => &mut theme.syntax.comment,
                "syntax.number" => &mut theme.syntax.number,
                "syntax.operator" => &mut theme.syntax.operator,
                "syntax.punctuation" => &mut theme.syntax.punctuation,
                _ => return None,
            }
        };
    }
    Some(fields!(
        canvas,
        surface,
        elevated,
        primary,
        secondary,
        muted,
        subtle,
        separator,
        accent,
        success,
        warning,
        danger,
        info,
        selection,
        hover,
        active,
        focus_ring,
        scrim,
        accent_surface,
        accent_foreground,
        diff_added_bg,
        diff_added_word,
        diff_removed_bg,
        diff_removed_word,
        search_match,
        search_active,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_and_token_overrides_load_equivalently_in_json_and_toml() {
        let json = r##"{
            "polarity": "light",
            "surface_mode": "terminal_adaptive",
            "seed": {"canvas": "#eaeaf0", "accent": "#4057a0"},
            "tokens": {"surface": "#ffffffcc", "syntax.comment": "#666666"}
        }"##;
        let toml = r##"
            polarity = "light"
            surface_mode = "terminal_adaptive"
            [seed]
            canvas = "#eaeaf0"
            accent = "#4057a0"
            [tokens]
            surface = "#ffffffcc"
            "syntax.comment" = "#666666"
        "##;
        let parsed = TuiTheme::from_json(json).unwrap();
        assert_eq!(parsed, TuiTheme::from_toml(toml).unwrap());
        assert_eq!(parsed.canvas.components[3], 0.0);
        assert_eq!(parsed.surface.components[3], 0.8);
        assert_eq!(parsed.adaptive_surfaces, [false, true]);
        assert!(matches!(TuiTheme::from_toml("[tokens]\nmissing = '#000000'"), Err(ThemeLoadError::UnknownToken(_))));
        assert!(matches!(TuiTheme::from_toml("[tokens]\ncanvas = '#blue'"), Err(ThemeLoadError::Color { .. })));
    }
}
