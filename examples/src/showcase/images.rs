//! Images: natural size, cover in a circle, contain.

use super::section;
use octara::prelude::*;

/// A generated landscape (no image files needed).
fn landscape() -> Image {
    let (w, h) = (240u32, 150u32);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 - 170.0, y as f32 - 50.0);
            let sun = (dx * dx + dy * dy).sqrt() < 24.0;
            let hill = (y as f32) > 105.0 + 14.0 * ((x as f32) / 38.0).sin();
            let c = if sun {
                [255, 204, 77]
            } else if hill {
                [52, 132 - (y.saturating_sub(100).min(60) as u8), 82]
            } else {
                [64 + (y / 2) as u8, 120 + (y / 3) as u8, 235]
            };
            px.extend([c[0], c[1], c[2], 255]);
        }
    }
    Image::rgba(w, h, px)
}

#[ui]
pub fn view(_: &mut BuildCx<'_>) -> El {
    let picture = landscape();
    section("Images and fit")
        .child(
            hstack()
                .spacing(spacing_steps(4.0))
                .wrap(FlexWrap::Wrap)
                .align(octara::Align::End)
                .child(
                    image(&picture)
                        .label("Landscape at its natural aspect ratio")
                        .width(200)
                        .corner_radius(RadiusToken::Large)
                        .shadow(Elevation::Floating),
                )
                .child(
                    image(&picture)
                        .label("Landscape cropped to a circle")
                        .size(spacing_steps(24.0))
                        .object_fit(ObjectFit::Cover)
                        .corner_radius(Radius::Full)
                        .shadow(Elevation::Floating),
                )
                .child(
                    image(&picture)
                        .label("Landscape fitted inside a frame")
                        .width(120)
                        .height(96)
                        .background(ColorToken::Surface)
                        .corner_radius(RadiusToken::Medium)
                        .object_fit(ObjectFit::Contain),
                ),
        )
        .child(
            text("200 wide (height from the image) · cover in a circle · contain")
                .font(Font::Caption)
                .foreground(ColorToken::LabelSecondary),
        )
}
