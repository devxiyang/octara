use octara::prelude::*;
use octara_host_tui::TuiOptions;
use octara_tui_kit::{
    BorderStyle, ColumnSize, DataColumn, DialogState, FrameBuffer, FrameCell, ThemeSurfaceMode, TuiIcon, TuiTheme, TuiThemeKey, button,
    data_table, dialog, keybind_bar, panel, progress, scroll_box, split_pane, status_bar, tabs,
};
use std::io;

fn main() -> io::Result<()> {
    octara_host_tui::run(TuiOptions::default(), dashboard)
}

fn dashboard(build: &mut BuildCx<'_>) -> El {
    let env = build.env();
    let theme =
        build.memo(move |read| TuiTheme::for_scheme(read.get(env.color_scheme)).with_surface_mode(ThemeSurfaceMode::TerminalAdaptive));
    build.provide_env::<TuiThemeKey>(theme);
    let selected = build.signal(Some(1_u32));
    let tab = build.signal(0_usize);
    let modal = DialogState::new(build, false);
    let jobs = build.derive_list(|_| {
        (1..=10_000_u32)
            .map(|id| {
                let state = if id % 19 == 0 {
                    "Retry"
                } else if id % 11 == 0 {
                    "Running"
                } else {
                    "Ready"
                };
                (id, vec![format!("Job {id:05}"), state.to_owned(), (id % 100).to_string()])
            })
            .collect()
    });
    let job_list = data_table(
        build,
        "jobs",
        jobs,
        vec![
            DataColumn::new("Job", ColumnSize::Fill),
            DataColumn::new("State", ColumnSize::Auto),
            DataColumn::new("Done %", ColumnSize::Fixed(9)).align(TextAlign::Right),
        ],
        selected,
    );
    let primary = panel(BorderStyle::None, None)
        .fill_height()
        .min_height(0)
        .child(text("Jobs").height(1).padding_start(1).font_weight(Weight::Semibold))
        .child(job_list.grow(1.0).min_height(0));

    let port = scroll_box(build, "job-detail", false);
    let detail = vstack()
        .fill_width()
        .spacing(1)
        .child(text(move |read: &mut ReadCx<'_>| format!("Job {:03}", read.get(selected).unwrap_or(1))).font_weight(Weight::Semibold))
        .child(keyed(
            move |read| read.get(tab),
            move |build, &tab| match tab {
                1 => vstack()
                    .spacing(1)
                    .child(text("Pipeline completion"))
                    .child(progress(0.68, 14))
                    .child(text("History"))
                    .child(sparkline(build))
                    .child(text("Worker heat map"))
                    .child(heatmap()),
                _ => vstack()
                    .spacing(1)
                    .child(hstack().spacing(1).child(TuiIcon::Check.view(build)).child(text("Ready")))
                    .child(text("The worker accepted the job. No retry is scheduled."))
                    .child(button("Job details", move |write| modal.set_open(write, true)).autofocus()),
            },
        ));
    let secondary = panel(BorderStyle::LeftBar, None)
        .fill_height()
        .min_height(0)
        .padding_end(1)
        .child(tabs(tab, &["Overview", "Progress"]))
        .child(port.view(build, detail));
    let caps = build.env_key::<octara::tui::TuiCapabilitiesKey>();
    let root = vstack()
        .fill()
        .min_height(0)
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.canvas).foreground(theme.primary)
        })
        .child(status_bar(text("Operations")))
        .child(
            split_pane(primary, secondary, move |read: &mut ReadCx<'_>| {
                caps.map_or(30.0, |caps| (f32::from(read.get(caps).columns) * 0.48).floor().max(1.0))
            })
            .grow(1.0),
        )
        .child(keybind_bar(&[("Tab", "Navigate"), ("← →", "Tabs"), ("Ctrl+C", "Exit")]));
    dialog(modal, root, "Job details", move |_| {
        vstack().child(text("This job is ready to run.")).child(button("Close", move |write| modal.set_open(write, false)).autofocus())
    })
}

fn sparkline(build: &mut BuildCx<'_>) -> El {
    let env = build.env();
    let palette = build.read(|read| TuiTheme::read(read, env));
    let samples = [2, 4, 3, 6, 5, 9, 8, 9, 7, 8, 10, 7, 8, 9];
    let mut frame = FrameBuffer::new(samples.len() as u16, 5);
    for (column, sample) in samples.into_iter().enumerate() {
        for level in 0..5 {
            let lower = if sample > level * 2 { palette.accent } else { palette.surface };
            let upper = if sample > level * 2 + 1 { palette.accent } else { palette.surface };
            frame.set(column as u16, (4 - level) as u16, FrameCell::half_blocks(upper, lower));
        }
    }
    vstack().height(5).width(14).frame_buffer(frame).selectable(false).label("Last 14 job completion samples")
}

fn heatmap() -> El {
    let colors = [0x222c42, 0x2d4157, 0x385e68, 0x507b75, 0x92a977, 0xc6b96e];
    let mut pixels = Vec::new();
    for y in 0..10 {
        for x in 0..20 {
            let rgb = colors[(x / 4 + (y * 3 + x) % 5) % colors.len()];
            pixels.extend([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255]);
        }
    }
    image(&Image::rgba(20, 10, pixels)).width(20).height(5).selectable(false).label("Worker load heat map")
}
