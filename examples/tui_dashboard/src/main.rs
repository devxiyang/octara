use octara::prelude::*;
use octara::tui::{ProgramStatus, TuiProgramStatusKey, TuiWindowKey};
use octara_host_tui::TuiOptions;
use octara_tui_kit::{
    BorderStyle, ColumnSize, DataColumn, KeyValue, KeybindAction, LogDetails, LogEntry, LogLevel, SparklineOptions, ThemeSurfaceMode,
    TuiTheme, TuiThemeKey, data_table, key_value_view, keybind_bar_actions, log_viewer, metric_tile, panel, split_pane, status_bar,
};
use std::{io, time::Duration};

fn main() -> io::Result<()> {
    let animate = !std::env::args_os().any(|arg| arg == "--review");
    octara_host_tui::run(TuiOptions { target_fps: 120, ..Default::default() }, move |build| dashboard(build, animate))
}

fn dashboard(build: &mut BuildCx<'_>, animate: bool) -> El {
    let env = build.env();
    let theme =
        build.memo(move |read| TuiTheme::for_scheme(read.get(env.color_scheme)).with_surface_mode(ThemeSurfaceMode::TerminalAdaptive));
    build.provide_env::<TuiThemeKey>(theme);
    if let Some(window) = build.env_key::<TuiWindowKey>() {
        window.set_title("Octara Operations");
    }
    if let Some(status) = build.env_key::<TuiProgramStatusKey>() {
        status.set_status(ProgramStatus::Working, Some("Monitoring local workers"));
    }

    let selected = build.signal(Some(1_u32));
    let jobs = build.derive_list(|_| {
        (1..=10_000_u32)
            .map(|id| (id, vec![format!("Job {id:05}"), job_state(id).into(), format!("worker-{:02}", worker(id)), (id % 100).to_string()]))
            .collect()
    });
    let job_list = data_table(
        build,
        "jobs",
        jobs,
        vec![
            DataColumn::new("Job", ColumnSize::Fill),
            DataColumn::new("State", ColumnSize::Fixed(12)),
            DataColumn::new("Worker", ColumnSize::Fixed(14)),
            DataColumn::new("Done %", ColumnSize::Fixed(9)).align(TextAlign::Right),
        ],
        selected,
    );
    let primary = panel(BorderStyle::None, None)
        .fill_height()
        .min_height(0)
        .child(text("Jobs").height(1).font_weight(Weight::Semibold))
        .child(job_list.grow(1.0).min_height(0));

    let metadata = build.derive_list(move |read| {
        let id = read.get(selected).unwrap_or(1);
        vec![
            (0, KeyValue::new("Job", format!("{id:05}"))),
            (1, KeyValue::new("Worker", format!("worker-{:02}", worker(id)))),
            (2, KeyValue::new("State", job_state(id))),
            (3, KeyValue::new("Queue", "build / default")),
        ]
    });
    let metadata = key_value_view(build, metadata);
    let latency = build.signal(vec![32.0, 39.0, 42.0, 35.0, 46.0, 47.0, 56.0, 54.0, 78.0, 63.0, 56.0, 67.0, 51.0, 48.0]);
    let throughput = build.signal(vec![821.0, 828.0, 837.0, 834.0, 865.0, 904.0, 889.0, 906.0, 911.0, 952.0, 939.0, 938.0, 957.0]);
    let metrics = hstack()
        .spacing(3)
        .child(metric_tile(
            build,
            "P95 latency",
            text_sample(latency, " ms"),
            latency.read_only(),
            SparklineOptions { columns: 22, rows: 2, warning_at_or_above: Some(65.0), danger_at_or_above: Some(75.0) },
        ))
        .child(metric_tile(
            build,
            "Throughput",
            text_sample(throughput, "/min"),
            throughput.read_only(),
            SparklineOptions { columns: 22, rows: 2, ..Default::default() },
        ));
    let logs = build.list_from((1..=48).map(|sequence| (sequence, event(sequence))));
    if animate {
        build.spawn("demo worker events", move |task| async move {
            let mut sequence = 49;
            loop {
                task.sleep(Duration::from_millis(850)).await;
                if task
                    .write(|write| {
                        write.push_row(logs, sequence, event(sequence));
                        roll_sample(write, latency, f64::from(34 + sequence.wrapping_mul(17) % 47));
                        roll_sample(write, throughput, f64::from(825 + sequence.wrapping_mul(29) % 210));
                    })
                    .is_none()
                {
                    break;
                }
                sequence += 1;
            }
        });
    }
    let logs = log_viewer(build, "worker-events", logs);
    let secondary = panel(BorderStyle::None, None)
        .fill_height()
        .min_height(0)
        .padding_start(1)
        .child(text("Selected job").height(1).font_weight(Weight::Semibold))
        .child(metadata)
        .child(metrics.padding(Edges::vertical(Length::Px(1.0))))
        .child(text("Worker events").height(1).font_weight(Weight::Semibold))
        .child(logs.grow(1.0).min_height(0));
    let caps = build.env_key::<octara::tui::TuiCapabilitiesKey>();
    vstack()
        .fill()
        .min_height(0)
        .semantic_role(SemanticRole::Region)
        .semantic_label("Operations dashboard")
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.canvas).foreground(theme.primary)
        })
        .child(status_bar((text("Operations").font_weight(Weight::Semibold), text("10,000 jobs").grow(1.0))))
        .child(
            split_pane(primary, secondary, move |read: &mut ReadCx<'_>| {
                caps.map_or(42.0, |caps| (f32::from(read.get(caps).columns) * 0.52).floor().max(1.0))
            })
            .grow(1.0),
        )
        .child(keybind_bar_actions(&[
            KeybindAction::new("/", "Filter logs", "ops.filter"),
            KeybindAction::new("Space", "Follow logs", "worker-events.toggle-follow"),
            KeybindAction::new("Ctrl+C", "Exit", "ops.exit"),
        ]))
        .on_command("ops.filter", |write| write.focus("worker-events-filter"))
        .on_command("ops.exit", |write| {
            if let Some(window) = write.window_id() {
                write.close_window(window);
            }
        })
}

fn roll_sample(write: &mut WriteCx<'_>, series: Signal<Vec<f64>>, value: f64) {
    write.update(series, |samples| {
        samples.remove(0);
        samples.push(value);
    });
}

fn text_sample(series: Signal<Vec<f64>>, units: &'static str) -> impl IntoText {
    move |read: &mut ReadCx<'_>| read.with(series, |samples| format!("{:.0}{units}", samples.last().copied().unwrap_or_default()))
}

fn worker(id: u32) -> u32 {
    1 + id % 24
}

fn job_state(id: u32) -> &'static str {
    if id.is_multiple_of(19) {
        "Retry"
    } else if id.is_multiple_of(11) {
        "Running"
    } else {
        "Ready"
    }
}

fn event(sequence: u32) -> LogEntry {
    let worker = worker(sequence);
    let (level, message) = match sequence % 13 {
        3 => (LogLevel::Warn, "Retrying after service timeout"),
        9 => (LogLevel::Error, "Worker heartbeat missed"),
        1 | 5 => (LogLevel::Debug, "Lease renewed"),
        0 | 4 | 8 => (LogLevel::Info, "Artifact verified"),
        _ => (LogLevel::Info, "Build stage completed"),
    };
    let entry = LogEntry::new(level, format!("worker-{worker:02} · {message}"));
    match level {
        LogLevel::Warn => {
            entry.with_details(LogDetails::Json(format!("{{\"worker\": {worker}, \"retry\": 1, \"timeout_ms\": 800}}").into()))
        }
        LogLevel::Error => entry.with_details(LogDetails::Fields(
            [KeyValue::new("Worker", format!("worker-{worker:02}")), KeyValue::new("Cause", "Heartbeat expired")].into(),
        )),
        _ => entry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_host_tui::{Capabilities, testing::TestHarness};

    #[test]
    fn review_shows_the_table_header_and_worker_metrics() {
        let harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (138, 40), |build| dashboard(build, false)).unwrap();
        let screen = harness.snapshot().unwrap().plain_text();
        for label in ["▔", "P95 latency", "Throughput", "Worker events", "Live"] {
            assert!(screen.contains(label), "missing {label}");
        }
    }
}
