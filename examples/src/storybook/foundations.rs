//! The tokens shared by every Kit story.

use super::{Controls, section};
use octara::prelude::*;
use octara_kit::{button, theme::parts::concentric};

pub(super) fn view(controls: Controls) -> El {
    vstack()
        .spacing(14.0)
        .child(surfaces(controls))
        .child(hstack().spacing(14.0).wrap(FlexWrap::Wrap).child(typography()).child(radii()).child(effects()))
}

const SWATCHES: [(&str, ColorToken); 9] = [
    ("Recessed", ColorToken::Recessed),
    ("Canvas", ColorToken::Canvas),
    ("Surface", ColorToken::Surface),
    ("Control", ColorToken::ControlSurface),
    ("Elevated", ColorToken::Elevated),
    ("Fill", ColorToken::Fill),
    ("Hover", ColorToken::FillHover),
    ("Selected", ColorToken::FillSelected),
    ("Accent", ColorToken::Accent),
];

fn surfaces(controls: Controls) -> El {
    section("Colors and surfaces").child(hstack().spacing(9.0).wrap(FlexWrap::Wrap).children(SWATCHES.map(|(name, token)| {
        vstack()
            .grow(1.0)
            .basis(87.0)
            .min_width(82.0)
            .spacing(6.0)
            .child(
                button("")
                    .ghost()
                    .label(name)
                    .test_id(format!("foundations-{name}").to_lowercase())
                    .on_tap(move |write| write.set(controls.swatch, token))
                    .build()
                    .height(50.0)
                    .fill_width()
                    .corner_radius(RadiusToken::Medium)
                    .border(hairline())
                    .border_color(ColorToken::Border)
                    .background(token),
            )
            .child(text(name).font(Font::Subheadline))
    })))
}

fn typography() -> El {
    section("Typography")
        .grow(1.0)
        .basis(294.0)
        .child(text("The quick brown fox").font(Font::Title1))
        .child(text("Body text stays legible on each surface.").font(Font::Body))
        .child(text("原生控件 · 日本語 · 한글 · 🌿").font(Font::Body))
        .child(text("0123 4567 8901").font(Font::Title3).monospaced_digits(true))
        .child(text("Secondary label").font(Font::Caption).foreground(ColorToken::LabelSecondary))
}

fn radii() -> El {
    section("Radii and concentric shapes")
        .grow(1.0)
        .basis(294.0)
        .child(hstack().spacing(10.0).wrap(FlexWrap::Wrap).children(
            [("S", RadiusToken::Small), ("M", RadiusToken::Medium), ("L", RadiusToken::Large), ("Panel", RadiusToken::Panel)].map(
                |(label, radius)| {
                    hstack()
                        .width(48.0)
                        .height(42.0)
                        .corner_radius(radius)
                        .background(ColorToken::Fill)
                        .align(Align::Center)
                        .distribute(Distribute::Center)
                        .child(text(label).font(Font::Caption))
                },
            ),
        ))
        .child(
            concentric(vstack(), RadiusToken::Panel, 2.0)
                .background(ColorToken::Surface)
                .border(hairline())
                .border_color(ColorToken::Border)
                .child(
                    concentric(vstack(), RadiusToken::ExtraLarge, 1.0)
                        .background(ColorToken::Fill)
                        .child(button("Nested control").secondary().test_id("foundations-nested")),
                ),
        )
}

fn effects() -> El {
    section("Elevation and glass")
        .grow(1.0)
        .basis(294.0)
        .child(hstack().spacing(12.0).wrap(FlexWrap::Wrap).children(
            [("Subtle", Elevation::Subtle), ("Floating", Elevation::Floating), ("Modal", Elevation::Modal)].map(|(label, elevation)| {
                hstack()
                    .grow(1.0)
                    .min_width(80.0)
                    .padding(10.0)
                    .corner_radius(RadiusToken::Medium)
                    .background(ColorToken::Elevated)
                    .border(hairline())
                    .border_color(ColorToken::Border)
                    .shadow(elevation)
                    .child(text(label).font(Font::Caption))
            }),
        ))
        .child(
            vstack()
                .spacing(8.0)
                .padding(10.0)
                .corner_radius(RadiusToken::Large)
                .background(ColorToken::Surface)
                .child(text("Glass over a surface").font(Font::Caption).foreground(ColorToken::LabelSecondary))
                .child(
                    hstack().padding(10.0).corner_radius(RadiusToken::Medium).material(Material::GlassRegular).child(text("Regular glass")),
                ),
        )
}

pub(super) fn inspect(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let theme = build.env().theme;
    vstack()
        .spacing(8.0)
        .child(
            text(move |read: &mut ReadCx<'_>| {
                let selected = read.get(controls.swatch);
                SWATCHES.iter().find(|(_, token)| *token == selected).map_or("Canvas", |(name, _)| *name)
            })
            .font(Font::Subheadline),
        )
        .child(hstack().height(42.0).corner_radius(RadiusToken::Medium).border(hairline()).border_color(ColorToken::Border).background(
            move |read: &mut ReadCx<'_>| {
                let token = read.get(controls.swatch);
                read.with(theme, |theme| theme.get(token))
            },
        ))
        .child(
            text(move |read: &mut ReadCx<'_>| {
                let token = read.get(controls.swatch);
                let alpha = read.with(theme, |theme| theme.get(token).components[3]);
                format!("Opacity {:.0}%", alpha * 100.0)
            })
            .font(Font::Caption),
        )
}
