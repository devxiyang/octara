//! A compact set of Kit controls exercised across themes and densities.

mod collections;
mod inputs;
mod overlays;

use octara::prelude::*;
use octara_icons as icons;
use octara_kit::{
    Card, Tone, avatar, badge, breadcrumb, button, button_group, callout, card, chip, empty_state, headless::Choice, icon_button, kbd,
    pagination, progress, scroll_area, segmented, skeleton, spinner, stepper, tabs, toggle_button,
};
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
            Self::Light => Theme::light(),
            Self::Dark => Theme::dark(),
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

    let sidebar = row()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(segmented(theme.into(), themes).id("gallery-theme").label("Theme").sm().flex_1().min_w(sp(58.0)))
        .child(segmented(density.into(), densities).id("gallery-density").label("Density").sm().flex_1().min_w(sp(54.0)));

    col()
        .test_id("gallery")
        .size(rel(1.0))
        .theme_patch(bind(move |read| {
            let density = read.get(density).and_then(|key| DENSITIES.iter().find(|(candidate, _, _)| *candidate == key));
            let density = density.map_or(Density::Default, |(_, _, value)| *value);
            ThemePatch::scope(read.get(theme).unwrap_or(GalleryTheme::Light).theme().with_density(density))
        }))
        .bg_background()
        .text_color(ColorToken::Text)
        .child(
            col()
                .gap_3()
                .p_4()
                .border_b(1)
                .border_color(ColorToken::Border)
                .bg_surface()
                .child(text(TITLE).role(Role::Heading).level(1).text_size(FontSizeToken::Xl2).text_weight(700))
                .child(sidebar),
        )
        .child(scroll_area().flex_1().min_h(0).p_4().child(
            tabs(page.into(), pages).id("gallery-tabs").label("Component categories").sm().panel(move |build, section, _| match section {
                GalleryPage::Components => components(build),
                GalleryPage::Inputs => inputs::view(build),
                GalleryPage::Collections => collections::view(build),
                GalleryPage::Overlays => overlays::view(build, options.preview_glass && options.page == GalleryPage::Overlays),
            }),
        ))
}

fn section(title: &str) -> Card {
    card().inset(3.0).header(text(title).role(Role::Heading).level(2).text_base().text_weight(650)).style_body(|style| style.gap_3())
}

fn tiles() -> El {
    row().flex_wrap().align(AlignItems::Stretch).gap_3()
}

fn controls() -> El {
    row().flex_wrap().items_center().gap_2()
}

fn components(build: &mut BuildCx<'_>) -> El {
    let starred = build.signal(true);
    let attachment = build.signal(true);
    let loading = build.signal(true);
    let count = build.memo(move |read| Some(if read.get(loading) { 0.32 } else { 0.68 }));
    let page = build.signal(2_usize);
    let step = build.memo(move |read| read.get(page).saturating_sub(1));

    let actions = section("Buttons")
        .child(
            controls()
                .child(button("Publish").primary().leading(icon(icons::ARROW_UP.into())).on_press(move |write| write.set(page, 3)))
                .child(button("Save draft").on_press(move |write| write.set(page, 2)))
                .child(button("Cancel").ghost().on_press(move |write| write.set(page, 1)))
                .child(button("Remove").destructive().on_press(move |write| write.set(attachment, false)))
                .child(icon_button(icons::ARROW_CLOCKWISE).label("Restore attachment").on_press(move |write| write.set(attachment, true)))
                .child(toggle_button("Starred").pressed(starred.into()).leading(icon(icons::STAR.into()))),
        )
        .child(
            controls()
                .child(
                    button_group()
                        .label("Appearance sizes")
                        .child(button("Small").sm())
                        .child(button("Medium").md())
                        .child(button("Large").lg()),
                )
                .child(button("Syncing").loading(loading).primary())
                .child(button("Toggle loading").test_id("gallery-toggle-loading").ghost().on_press(move |write| {
                    write.update(loading, |loading| *loading = !*loading);
                })),
        );
    let feedback =
        tiles()
            .child(
                section("Loading").flex_1().basis(sp(54.0)).child(skeleton().h(sp(5.0))).child(
                    controls().child(spinner()).child(progress(count).test_id("gallery-sync-progress").label("Sync progress").flex_1()),
                ),
            )
            .child(
                section("Empty")
                    .flex_1()
                    .basis(sp(54.0))
                    .child(empty_state("No drafts").icon(icon(icons::TRAY.into())).description("New drafts appear here.")),
            )
            .child(
                section("Error").flex_1().basis(sp(54.0)).child(
                    callout("Could not publish").tone(Tone::Danger).detail("The review is still saved.").action(button("Retry").sm()),
                ),
            );
    let metadata = section("Identity and status")
        .child(
            controls()
                .child(avatar("Avery Chen"))
                .child(badge("Ready").tone(Tone::Success))
                .child(badge("Needs review").tone(Tone::Warning))
                .child(show(
                    move |read| read.get(attachment),
                    move |_| {
                        chip("Review notes.pdf")
                            .remove_item("Review notes.pdf")
                            .configure_remove(move |button| button.on_press(move |write| write.set(attachment, false)))
                    },
                ))
                .child(kbd("Shift+F10")),
        )
        .child(callout("Review captured").tone(Tone::Success));
    let navigation = section("Navigation")
        .child(breadcrumb([text("Releases"), text("Review")]))
        .child(stepper(step).label("Release steps").step("Draft").step("Review").step("Publish"))
        .child(pagination(page.into()).total_pages(3));

    col()
        .gap_3()
        .child(actions)
        .child(feedback)
        .child(tiles().child(metadata.flex_1().basis(sp(100.0))).child(navigation.flex_1().basis(sp(90.0))))
}
