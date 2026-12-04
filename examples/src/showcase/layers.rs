//! Group opacity: overlapping children fade as one layer.

use super::section;
use octara::prelude::*;
use octara_kit::switch;

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let faded = cx.signal(true);
    section("Group opacity")
        .child(
            hstack().spacing(spacing_steps(6.0)).align(octara::Align::Center).child(
                hstack()
                    .width(150)
                    .height(90)
                    .opacity(move |r: &mut ReadCx<'_>| if r.get(faded) { 0.5_f32 } else { 1.0 })
                    .child(
                        hstack()
                            .position(Position::Absolute)
                            .top(spacing_steps(0.0))
                            .left(spacing_steps(0.0))
                            .size(spacing_steps(16.0))
                            .corner_radius(RadiusToken::Large)
                            .background(rgb(0xef4444)),
                    )
                    .child(
                        hstack()
                            .position(Position::Absolute)
                            .top(26.0)
                            .left(40.0)
                            .size(spacing_steps(16.0))
                            .corner_radius(Radius::Full)
                            .background(rgb(0x3b82f6)),
                    )
                    .child(
                        text("Layer").position(Position::Absolute).bottom(spacing_steps(0.0)).right(spacing_steps(0.0)).font_weight(600),
                    ),
            ),
        )
        .child(
            hstack()
                .spacing(spacing_steps(2.0))
                .align(octara::Align::Center)
                .child(switch(faded.into()).label("Half opacity"))
                .child(text("Half opacity").font(Font::Subheadline)),
        )
}
