//! A compact set of Kit controls exercised across themes and densities.

mod collections;
mod inputs;
mod overlays;

use octara::prelude::*;
use octara_kit::icons;
use octara_kit::{Choice, button, icon_button, progress, scroll_area, segmented, spinner, tabs, toggle_button};
use std::fmt;

pub const TITLE: &str = "Octara Design Gallery";
pub const SIZE: (f32, f32) = (960.0, 740.0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GalleryTheme {
    #[default]
    Light,
    Dark,
    HighContrast,
}

impl GalleryTheme {
    pub const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::HighContrast];

    pub fn theme(self) -> Theme {
        match self {
            Self::Light => Theme::system(octara::ColorScheme::Light),
            Self::Dark => Theme::system(octara::ColorScheme::Dark),
            Self::HighContrast => Theme::high_contrast(),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::HighContrast => "high-contrast",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::HighContrast => "High contrast",
        }
    }
}

impl fmt::Display for GalleryTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

const DENSITIES: [(&str, &str, Density); 3] = [
    ("compact", "Compact", Density::Compact),
    ("default", "Default", Density::Default),
    ("comfortable", "Comfortable", Density::Comfortable),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GalleryPage {
    #[default]
    Components,
    Inputs,
    Collections,
    Overlays,
}

impl GalleryPage {
    pub const ALL: [Self; 4] = [Self::Components, Self::Inputs, Self::Collections, Self::Overlays];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Components => "components",
            Self::Inputs => "inputs",
            Self::Collections => "collections",
            Self::Overlays => "overlays",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Components => "Buttons and feedback",
            Self::Inputs => "Inputs",
            Self::Collections => "Collections",
            Self::Overlays => "Overlays",
        }
    }
}

impl fmt::Display for GalleryPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GalleryOptions {
    pub theme: GalleryTheme,
    pub density: Density,
    pub page: GalleryPage,
    /// Starts with the glass popover open on the Overlays page.
    pub preview_glass: bool,
}

/// The screenshot matrix covers every density per theme, then captures the remaining pages.
pub fn capture_cases() -> impl Iterator<Item = (String, GalleryOptions)> {
    GalleryTheme::ALL.into_iter().flat_map(|theme| {
        let densities = DENSITIES.into_iter().map(move |(key, _, density)| {
            (format!("gallery-{theme}-{key}"), GalleryOptions { theme, density, ..GalleryOptions::default() })
        });
        let pages = GalleryPage::ALL.into_iter().skip(1).map(move |page| {
            let preview_glass = page == GalleryPage::Overlays;
            (format!("gallery-{theme}-{page}"), GalleryOptions { theme, page, preview_glass, ..GalleryOptions::default() })
        });
        densities.chain(pages)
    })
}

pub fn view(build: &mut BuildCx<'_>) -> El {
    view_with(build, GalleryOptions::default())
}

#[ui]
pub fn view_with(build: &mut BuildCx<'_>, options: GalleryOptions) -> El {
    let theme = build.signal(Some(options.theme));
    let density = build.signal(DENSITIES.iter().find(|(_, _, value)| *value == options.density).map(|(key, _, _)| *key));
    let page = build.signal(Some(options.page));
    let themes = build.list_from(GalleryTheme::ALL.map(|theme| (theme, Choice::new(theme.label()))));
    let densities = build.list_from(DENSITIES.map(|(key, label, _)| (key, Choice::new(label))));
    let pages = build.list_from(GalleryPage::ALL.map(|page| (page, Choice::new(page.label()))));

    let sidebar = hstack()
        .wrap(FlexWrap::Wrap)
        .align(octara::Align::Center)
        .spacing(spacing_steps(3.0))
        .child(
            segmented(theme.into(), themes)
                .id("gallery-theme")
                .label("Theme")
                .control_size(octara_kit::ControlSize::Small)
                .expand()
                .min_width(spacing_steps(58.0)),
        )
        .child(
            segmented(density.into(), densities)
                .id("gallery-density")
                .label("Density")
                .control_size(octara_kit::ControlSize::Small)
                .expand()
                .min_width(spacing_steps(54.0)),
        );

    vstack()
        .test_id("gallery")
        .size(fraction(1.0))
        .theme_with(move |read, inherited| {
            let density = read.get(density).and_then(|key| DENSITIES.iter().find(|(candidate, _, _)| *candidate == key));
            let density = density.map_or(Density::Default, |(_, _, value)| *value);
            *inherited = read.get(theme).unwrap_or(GalleryTheme::Light).theme().with_density(density);
        })
        .background(ColorToken::Canvas)
        .foreground(ColorToken::Label)
        .child(
            vstack()
                .spacing(spacing_steps(3.0))
                .padding(spacing_steps(4.0))
                .border_bottom(1)
                .border_color(ColorToken::Border)
                .background(ColorToken::Surface)
                .child(text(TITLE).semantic_role(SemanticRole::Heading).level(1).font(Font::Title1).font_weight(700))
                .child(sidebar),
        )
        .child(scroll_area().expand().min_height(0).padding(spacing_steps(4.0)).child(
            tabs(page.into(), pages).id("gallery-tabs").label("Component categories").control_size(octara_kit::ControlSize::Small).panel(
                move |build, section, _| match section {
                    GalleryPage::Components => components(build),
                    GalleryPage::Inputs => inputs::view(build),
                    GalleryPage::Collections => collections::view(build),
                    GalleryPage::Overlays => overlays::view(build, options.preview_glass && options.page == GalleryPage::Overlays),
                },
            ),
        ))
}

fn section(title: &str) -> El {
    vstack()
        .spacing(12)
        .padding(12)
        .shape(Shape::Rounded(22.into()))
        .background(ColorToken::Fill)
        .child(text(title).semantic_role(SemanticRole::Heading).level(2).font(Font::Headline))
}

fn tiles() -> El {
    hstack().wrap(FlexWrap::Wrap).align(octara::Align::Stretch).spacing(spacing_steps(3.0))
}

fn controls() -> El {
    hstack().wrap(FlexWrap::Wrap).align(octara::Align::Center).spacing(spacing_steps(2.0))
}

fn components(build: &mut BuildCx<'_>) -> El {
    let starred = build.signal(true);
    let loading = build.signal(true);
    let count = build.memo(move |read| Some(if read.get(loading) { 0.32 } else { 0.68 }));
    let actions = section("Buttons")
        .child(
            controls()
                .child(button("Publish").primary().leading(icon(icons::ARROW_UP.into())))
                .child(button("Save draft"))
                .child(button("Cancel").ghost())
                .child(button("Remove").destructive())
                .child(icon_button(icons::ARROW_CLOCKWISE).label("Refresh"))
                .child(toggle_button("Starred").pressed(starred.into()).leading(icon(icons::STAR.into()))),
        )
        .child(
            controls()
                .child(button("Small").control_size(octara_kit::ControlSize::Small))
                .child(button("Medium").control_size(octara_kit::ControlSize::Regular))
                .child(button("Large").control_size(octara_kit::ControlSize::Large))
                .child(button("Syncing").loading(loading).primary())
                .child(button("Toggle loading").test_id("gallery-toggle-loading").ghost().on_tap(move |write| {
                    write.update(loading, |loading| *loading = !*loading);
                })),
        );
    let feedback = section("Loading")
        .child(controls().child(spinner()).child(progress(count).test_id("gallery-sync-progress").label("Sync progress").expand()));
    vstack().spacing(12).child(actions).child(feedback)
}
