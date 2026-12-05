//! A retained album list and a photo detail that retires when Back completes.

use octara::prelude::*;
use octara_kit::button;

pub const LIST: &str = "album-list";
pub const DETAIL: &str = "album-detail";
pub const DETAIL_SCROLL: &str = "album-detail-scroll";
pub const BACK: &str = "album-back";
pub const COUNTERS: &str = "album-counters";
pub const DETAIL_COUNTERS: &str = "album-detail-counters";

const BACK_COMMAND: &str = "navigation.back";
const PHOTOS: [(&str, u32); 12] = [
    ("Salt Marsh", 0x426f64),
    ("High Tide", 0x49858a),
    ("Daybreak", 0xbb7650),
    ("Tide Pools", 0x6d8e84),
    ("Grey Dunes", 0xb58d69),
    ("Breakwater", 0x466579),
    ("Sea Glass", 0x567d68),
    ("Driftwood", 0x987954),
    ("Gull Island", 0x557a85),
    ("Headland", 0x6b7d6f),
    ("Low Fog", 0x7f8f8e),
    ("Last Light", 0xad692e),
];

const NOTES: [(&str, &str); 6] = [
    ("Location", "The shoreline trail follows the dunes to the water."),
    ("Weather", "Low clouds softened the horizon and muted the afternoon light."),
    ("Framing", "Leave enough space above the horizon for the clouds to read."),
    ("Exposure", "Keep detail in the brightest patches of water and sky."),
    ("Color", "Keep the cool colors in the surf and the warmer tones on the shore."),
    ("Print", "Use a matte finish to keep the detail in the shadows visible."),
];

#[derive(Default)]
struct Counts {
    back: u32,
    released: u32,
}

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let selected = cx.signal(None::<usize>);
    let counts = cx.signal(Counts::default());
    let close = move |w: &mut WriteCx<'_>| {
        w.update(counts, |counts| {
            counts.back += 1;
            counts.released += 1;
        });
        w.set(selected, None);
    };

    vstack()
        .size(fraction(1.0))
        .background(ColorToken::Canvas)
        .foreground(ColorToken::Label)
        .child(
            text("Coastal Album")
                .semantic_role(SemanticRole::Heading)
                .level(1)
                .font(Font::Title2)
                .font_weight(600)
                .shrink(0.0)
                .padding(spacing_steps(4.0))
                .for_input_mode(InputMode::Touch, |p| p.padding(octara::Edges::top(60.0))),
        )
        .child(
            vstack()
                .test_id(LIST)
                .label("Album photos")
                .grow(1.0)
                .min_height(0.0)
                .overflow_y(Overflow::Scroll)
                .spacing(spacing_steps(2.0))
                .padding(octara::Edges::horizontal(spacing_steps(4.0)))
                .children(PHOTOS.iter().copied().enumerate().map(move |(index, (title, color))| {
                    hstack()
                        .test_id(format!("album-photo-{}", index + 1))
                        .semantic_role(SemanticRole::Button)
                        .label(title)
                        .focusable()
                        .height(80.0)
                        .shrink(0.0)
                        .align(octara::Align::Center)
                        .spacing(spacing_steps(4.0))
                        .padding(spacing_steps(3.0))
                        .corner_radius(RadiusToken::Large)
                        .background(ColorToken::Surface)
                        .for_state(State::PRESSED, |p| p.background(ColorToken::FillPressed))
                        .child(hstack().size(52.0).shrink(0.0).corner_radius(RadiusToken::Medium).background(rgb(color)))
                        .child(text(title).font_weight(500))
                        .on_tap(move |w| w.set(selected, Some(index)))
                })),
        )
        .child(counters(COUNTERS, counts))
        .portal(
            move |r| r.get(selected).is_some(),
            move |b| {
                let index = b.sample(selected).expect("an open detail has a selected photo");
                detail(PHOTOS[index], counts, close)
            },
        )
}

#[ui]
fn detail((title, color): (&str, u32), counts: Signal<Counts>, close: impl Fn(&mut WriteCx<'_>) + Copy + 'static) -> El {
    vstack()
        .test_id(DETAIL)
        .semantic_role(SemanticRole::Dialog)
        .label(title)
        .size(fraction(1.0))
        .background(ColorToken::Surface)
        .foreground(ColorToken::Label)
        .layer(LayerPolicy { dismiss_on_outside_press: false, ..LayerPolicy::modal() }, close)
        .on_command(BACK_COMMAND, close)
        .preserve_focus_on_press()
        .child(
            hstack()
                .shrink(0.0)
                .align(octara::Align::Center)
                .spacing(spacing_steps(3.0))
                .padding(spacing_steps(4.0))
                .for_input_mode(InputMode::Touch, |p| p.padding(octara::Edges::top(60.0)))
                .child(button("Back").test_id(BACK).on_tap(close))
                .child(text(title).semantic_role(SemanticRole::Heading).level(1).font(Font::Title2).font_weight(600)),
        )
        .child(
            vstack()
                .test_id(DETAIL_SCROLL)
                .label("Photo notes")
                .focusable()
                .autofocus()
                .grow(1.0)
                .min_height(0.0)
                .overflow_y(Overflow::Scroll)
                .spacing(spacing_steps(3.0))
                .padding(octara::Edges::horizontal(spacing_steps(4.0)))
                .child(hstack().height(320.0).shrink(0.0).corner_radius(RadiusToken::Large).background(rgb(color)))
                .children(NOTES.map(|(title, note)| {
                    vstack()
                        .shrink(0.0)
                        .spacing(spacing_steps(1.0))
                        .corner_radius(RadiusToken::Medium)
                        .background(ColorToken::Canvas)
                        .padding(spacing_steps(4.0))
                        .child(text(title).font_weight(600))
                        .child(text(note).font(Font::Subheadline))
                })),
        )
        .child(counters(DETAIL_COUNTERS, counts))
}

fn counters(id: &str, counts: Signal<Counts>) -> El {
    text(move |r: &mut ReadCx<'_>| r.with(counts, |counts| format!("Back {} · Released {}", counts.back, counts.released)))
        .test_id(id)
        .shrink(0.0)
        .padding(octara::Edges::horizontal(spacing_steps(4.0)))
        .padding(octara::Edges::vertical(spacing_steps(3.0)))
        .for_input_mode(InputMode::Touch, |p| p.padding(octara::Edges::bottom(34.0)))
        .font(Font::Subheadline)
        .foreground(ColorToken::LabelSecondary)
}
