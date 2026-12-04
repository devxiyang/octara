//! A canvas chart picked by dragging, and icons.

use super::section;
use octara::prelude::*;
use octara_kit::icons;

/// Monthly figures for the chart.
const SALES: [f32; 12] = [42.0, 51.0, 47.0, 63.0, 58.0, 72.0, 69.0, 81.0, 77.0, 88.0, 84.0, 96.0];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A bar chart drawn on a canvas: dragging across it picks a month.
#[ui]
fn chart(cx: &mut BuildCx<'_>, picked: Signal<usize>) -> El {
    let geometry = cx.signal(None::<LayoutBox>);
    canvas(move |r, c| {
        let Size { width: w, height: full } = c.size();
        let picked = r.get(picked);
        // Room for the month labels under the plot.
        let h = full - 18.0;
        // Headroom above the tallest bar for its value label.
        let max = 115.0;
        let slot = w / SALES.len() as f32;
        // The trend under the bars: an area fading down, and its line.
        let pts: Vec<_> = SALES.iter().enumerate().map(|(i, v)| point(slot * (i as f32 + 0.5), h - v / max * h)).collect();
        let line = Path::new().add_polygon(&pts, false);
        for (i, v) in SALES.iter().enumerate() {
            let bh = v / max * h;
            let bar = Path::rounded_rect(Rect::new(slot * i as f32 + slot * 0.2, h - bh, slot * 0.6, bh), 3.0);
            c.fill(&bar, if i == picked { ColorToken::Accent } else { ColorToken::Border });
        }
        c.stroke(&line, &Stroke::new(2.0).cap(LineCap::Round).join(LineJoin::Round), rgb(0x6366f1));
        for (i, m) in MONTHS.iter().enumerate() {
            let label = c.text(*m, (slot * (i as f32 + 0.5), full)).align(Align::Center).valign(Align::End).size(10.0);
            if i == picked {
                label.color(ColorToken::Label).weight(600);
            }
        }
        let p = picked;
        let top = h - SALES[p] / max * h;
        c.text(format!("{}", SALES[p]), (slot * (p as f32 + 0.5), (top - 4.0).max(12.0)))
            .align(Align::Center)
            .valign(Align::End)
            .size(12.0)
            .weight(600)
            .color(ColorToken::Accent);
    })
    .foreground(ColorToken::LabelSecondary)
    .test_id("chart")
    .observe_geometry(geometry)
    .label(move |r: &mut ReadCx<'_>| {
        let index = r.get(picked);
        format!("Monthly sales, {} selected: {}", MONTHS[index], SALES[index])
    })
    .width(320)
    .height(160)
    .on_drag(move |w, drag| {
        if let Some(LayoutBox { rect, .. }) = w.get(geometry)
            && rect.w > 0.0
        {
            let index = (((drag.pos.x - rect.x) / rect.w) * SALES.len() as f32).max(0.0) as usize;
            w.set(picked, index.min(SALES.len() - 1));
        }
    })
}

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let picked = cx.signal(11_usize);
    section("Canvas and icons")
        .child(chart(cx, picked))
        .child(
            text(move |r: &mut ReadCx<'_>| {
                let index = r.get(picked);
                format!("{}: {} — drag across the chart", MONTHS[index], SALES[index])
            })
            .font(Font::Caption)
            .foreground(ColorToken::LabelSecondary),
        )
        .child(
            hstack()
                .spacing(spacing_steps(3.0))
                .align(octara::Align::Center)
                .children(
                    [icons::HOUSE, icons::MAGNIFYING_GLASS, icons::BELL, icons::GEAR, icons::HEART, icons::STAR]
                        .map(|i| icon(i.into()).size(spacing_steps(5.0))),
                )
                .child(
                    hstack()
                        .spacing(spacing_steps(1.0))
                        .align(octara::Align::Center)
                        .foreground(ColorToken::Accent)
                        .child(icon(icons::SPARKLE.into()))
                        .child(text("Lucide, in the text color").font(Font::Subheadline)),
                ),
        )
}
