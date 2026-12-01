//! The [Phosphor](https://phosphoricons.com) icon set for Octara: every icon as filled path
//! data on a 256-unit grid, tinted by the text color.
//!
//! ```
//! use octara::prelude::*;
//! use octara_icons as icons;
//!
//! let search = el().child(icon(icons::MAGNIFYING_GLASS.into())).label("Search").focusable();
//! # let _ = search;
//! ```
//!
//! Find an icon by name or by what it shows with [`by_name`], [`by_name_with_weight`], and
//! [`search`]; `icons::ALL` lists them all. Generated from `@phosphor-icons/core` [`VERSION`]
//! (see `examples/generate.rs`); the icons are MIT licensed (`LICENSE-PHOSPHOR`).

pub use octara_model::paint::Icon;
use std::hash::{Hash, Hasher};

use octara_model::{
    geometry::{Rect, point},
    paint::{FillRule, IconShape, Path, PathCmd, PathStyle},
};

/// Weight variants bundled for every Phosphor icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconWeight {
    /// Default outlined weight (`assets/regular/<name>.svg`).
    #[default]
    Regular,
    /// Solid filled weight (`assets/fill/<name>-fill.svg`).
    Fill,
}

/// A bundled Phosphor icon defined by static path commands and identified by its canonical name.
#[derive(Clone, Copy, Debug)]
pub struct PhosphorIcon {
    name: &'static str,
    fill_name: &'static str,
    regular: &'static [PathCmd],
    fill: &'static [PathCmd],
}

impl PhosphorIcon {
    const fn new(name: &'static str, fill_name: &'static str, regular: &'static [PathCmd], fill: &'static [PathCmd]) -> Self {
        Self { name, fill_name, regular, fill }
    }

    /// Returns the icon's canonical kebab-case name.
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Materializes the icon with the default [`IconWeight::Regular`] weight.
    pub fn to_icon(self) -> Icon {
        self.weight(IconWeight::Regular)
    }

    /// Materializes the icon with the [`IconWeight::Fill`] weight.
    pub fn filled(self) -> Icon {
        self.weight(IconWeight::Fill)
    }

    /// Materializes the icon with the requested weight on Phosphor's 256-unit grid.
    pub fn weight(self, weight: IconWeight) -> Icon {
        let (name, commands) = match weight {
            IconWeight::Regular => (self.name, self.regular),
            IconWeight::Fill => (self.fill_name, self.fill),
        };
        let shape = IconShape {
            path: Path::from_commands(commands.iter().copied()),
            style: PathStyle::Fill(FillRule::NonZero),
        };
        Icon::new(name, Rect::new(0.0, 0.0, 256.0, 256.0), vec![shape])
    }
}

impl From<PhosphorIcon> for Icon {
    fn from(icon: PhosphorIcon) -> Self {
        icon.to_icon()
    }
}

impl PartialEq for PhosphorIcon {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for PhosphorIcon {}

impl Hash for PhosphorIcon {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

// Compact names keep each generated glyph on a single line.
const fn m(x: f32, y: f32) -> PathCmd {
    PathCmd::MoveTo(point(x, y))
}

const fn l(x: f32, y: f32) -> PathCmd {
    PathCmd::LineTo(point(x, y))
}

const fn q(x1: f32, y1: f32, x: f32, y: f32) -> PathCmd {
    PathCmd::QuadTo(point(x1, y1), point(x, y))
}

const fn c(x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) -> PathCmd {
    PathCmd::CurveTo(point(x1, y1), point(x2, y2), point(x, y))
}

const Z: PathCmd = PathCmd::Close;

// Generated, one icon per line: rustfmt would spread it over ten times the lines.
#[rustfmt::skip]
#[allow(clippy::approx_constant)]
mod phosphor;
pub use phosphor::*;

/// An icon with its name and the words it is found by.
pub struct Entry {
    pub name: &'static str,
    pub tags: &'static [&'static str],
    pub icon: PhosphorIcon,
}

/// The icon named `name` (Phosphor's kebab-case name: `"arrow-left"`) in [`IconWeight::Regular`].
pub fn by_name(name: &str) -> Option<Icon> {
    by_name_with_weight(name, IconWeight::Regular)
}

/// The icon named `name` in the requested [`IconWeight`].
pub fn by_name_with_weight(name: &str, weight: IconWeight) -> Option<Icon> {
    if !symbol_filter::NAMES.may_contain(symbol_filter::name_key(name)) {
        return None;
    }
    ALL.binary_search_by(|e| e.name.cmp(name)).ok().map(|i| ALL[i].icon.weight(weight))
}

/// Icons whose name or tags contain every word of `query`, names matching first.
pub fn search(query: &str) -> Vec<&'static Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let hit = |s: &str, w: &str| s.contains(w);
    let mut found: Vec<(bool, &'static Entry)> = ALL
        .iter()
        .filter(|e| words.iter().all(|w| hit(e.name, w) || e.tags.iter().any(|t| hit(t, w))))
        .map(|e| (words.iter().all(|w| hit(e.name, w)), e))
        .collect();
    found.sort_by_key(|(by_name, e)| (!by_name, e.name.len(), e.name));
    found.into_iter().map(|(_, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn icon_identity_uses_the_canonical_name() {
        let same_name = PhosphorIcon::new(MAGNIFYING_GLASS.name(), "magnifying-glass-fill", &[], &[]);
        assert_eq!(MAGNIFYING_GLASS, same_name);
        assert_ne!(MAGNIFYING_GLASS, HOUSE);
        assert_eq!(HashSet::from([MAGNIFYING_GLASS, same_name, HOUSE]).len(), 2);
    }
}

mod symbol_filter;
