use octara::prelude::*;
use octara_host_tui::{ScreenMode, TuiOptions, UnitScale};
use octara_kit::{
    Choice, DialogState, SplitPaneOptions, SplitPaneState, SplitPaneValue, button, dialog, list, list_item, split_pane, tabs,
};
use std::io;

fn main() -> io::Result<()> {
    octara_host_tui::run(
        TuiOptions { screen: ScreenMode::AlternateScreen, units: UnitScale::LogicalPx, ..TuiOptions::default() },
        dashboard,
    )
}

fn dashboard(build: &mut BuildCx<'_>) -> El {
    let selection = build.signal(1_u32);
    let modal = DialogState::new(build, false);
    let selected_tab = build.signal(Some("overview"));
    let tabs_list = build.derive_list(|_| vec![("overview", Choice::new("Overview")), ("progress", Choice::new("Progress"))]);
    let jobs_done = build.signal(Some(0.6_f64));
    let split = SplitPaneState::new(
        build,
        SplitPaneValue::new(224.0),
        SplitPaneOptions { min_primary: 96.0, min_secondary: 112.0, ..SplitPaneOptions::default() },
    );
    let jobs = build.derive_list(|_| (1..=120_u32).map(|id| (id, format!("Job {id:03}"))).collect::<Vec<_>>());
    let primary = list()
        .label("Jobs")
        .header(text("Jobs").font_weight(700))
        .child(virtual_each(jobs, VirtualOptions { estimated_row_height: 16.0, ..VirtualOptions::default() }, move |build, &id, label| {
            list_item(text(move |read: &mut ReadCx<'_>| read.with(label, Clone::clone)))
                .selected(bind(move |read| read.get(selection) == id))
                .on_tap(move |write| write.set(selection, id))
                .build(build)
        }))
        .fill();
    let secondary = vstack()
        .fill()
        .padding(Edges::xy(16, 8))
        .spacing(8)
        .child(text(move |read: &mut ReadCx<'_>| format!("Job {:03}", read.get(selection))).font_weight(700))
        .child(tabs(selected_tab.into(), tabs_list).panel(move |_, &tab, _| {
            if tab == "progress" {
                vstack().child(octara_kit::progress(jobs_done))
            } else {
                vstack().child(text("Ready").foreground(ColorToken::Success))
            }
        }))
        .child(button("Details").on_tap(move |write| modal.set_open(write, true)).build().autofocus())
        .child(text("Select a job or drag the divider. Ctrl+C exits.").foreground(ColorToken::LabelSecondary))
        .child(
            dialog(modal)
                .title("Job details")
                .description("This job is ready to run.")
                .content(move |_| button("Close").on_tap(move |write| modal.set_open(write, false))),
        );
    split_pane(split)
        .primary(primary)
        .secondary(secondary)
        .fill()
        .style_divider(|style| style.width(8.0).background(ColorToken::Outline))
        .build(build)
}
