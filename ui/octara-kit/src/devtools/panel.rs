use crate::button;
use crate::devtools::{Layers, State, Tab, geometry, repro};
use octara::{
    model::telemetry::{FrameSample, FrameStageTimings},
    prelude::*,
};
use octara_inspect::{
    AgentReceipt,
    protocol::devtools::{CausalCycle, ReactiveGraph, ReactiveNode},
};
use std::{sync::Arc, time::Duration};

type Action = Box<dyn Fn(&mut WriteCx<'_>)>;

pub(crate) struct Actions {
    switch_label: &'static str,
    switch: Action,
    close: Action,
}

impl Actions {
    pub(crate) fn new(
        switch_label: &'static str,
        switch: impl Fn(&mut WriteCx<'_>) + 'static,
        close: impl Fn(&mut WriteCx<'_>) + 'static,
    ) -> Self {
        Self { switch_label, switch: Box::new(switch), close: Box::new(close) }
    }
}

pub(crate) fn panel(state: State, repro: repro::Control, actions: Actions) -> El {
    let repro_status = repro.status;
    vstack()
        .background(ColorToken::Surface.alpha(0.92))
        .border(1)
        .border_color(ColorToken::Border)
        .corner_radius(RadiusToken::Large)
        .padding(12)
        .spacing(8)
        .child(
            hstack().align(octara::Align::Center).distribute(octara::Distribute::Between).spacing(4).child((
                text("Octara DevTools").font(Font::Body).font_weight(Weight::Semibold.value()).grow(1.0),
                button(actions.switch_label)
                    .ghost()
                    .control_size(crate::ControlSize::Small)
                    .test_id("octara-devtools-switch")
                    .on_tap(actions.switch),
                button("Close").ghost().control_size(crate::ControlSize::Small).test_id("octara-devtools-close").on_tap(actions.close),
            )),
        )
        .child(
            hstack().spacing(4).wrap(FlexWrap::Wrap).child((
                tab(state, Tab::Layout, "Layout"),
                tab(state, Tab::Frames, "Frames"),
                tab(state, Tab::Signals, "Signals"),
                button(move |read: &mut ReadCx<'_>| read.try_get(repro_status).unwrap_or_default().button_label())
                    .control_size(crate::ControlSize::Small)
                    .test_id("octara-devtools-capture-repro")
                    .disabled(move |read: &mut ReadCx<'_>| read.try_get(repro_status).is_none_or(|status| status.pending()))
                    .on_tap(move |write| repro.press(write)),
            )),
        )
        .child(vstack().min_height(0).spacing(8).scroll(octara::Axis::Vertical).child((
            show(
                move |read| status(state, read).is_some(),
                move |_| label(move |read: &mut ReadCx<'_>| status(state, read).unwrap_or_default()).foreground(ColorToken::Warning),
            ),
            show(
                move |read| read.try_get(repro_status).is_some_and(|status| status.message().is_some()),
                move |_| {
                    label(move |read: &mut ReadCx<'_>| read.try_get(repro_status).and_then(|status| status.message()).unwrap_or_default())
                        .test_id("octara-devtools-repro-status")
                },
            ),
            show(move |read| read.try_get(state.tab) == Some(Tab::Layout), move |_| layout(state)),
            show(move |read| read.try_get(state.tab) == Some(Tab::Frames), move |_| frames(state)),
            show(move |read| read.try_get(state.tab) == Some(Tab::Signals), move |_| signals(state)),
        )))
}

fn status(state: State, read: &mut ReadCx<'_>) -> Option<String> {
    match read.try_get(state.observation) {
        None => Some("Inspected window closed".into()),
        Some(None) => Some("Connecting to Inspector…".into()),
        Some(Some(Err(error))) => Some(error),
        Some(Some(Ok(receipt))) if !receipt.ok => Some(receipt.message.clone().unwrap_or_else(|| "Inspection refused".into())),
        Some(Some(Ok(receipt))) if receipt.devtools.is_none() => Some("Inspector did not return DevTools data".into()),
        Some(Some(Ok(_))) => None,
    }
}

fn tab(state: State, option: Tab, name: &'static str) -> impl IntoView {
    button(name)
        .control_size(crate::ControlSize::Small)
        .test_id(match option {
            Tab::Layout => "octara-devtools-layout",
            Tab::Frames => "octara-devtools-frames",
            Tab::Signals => "octara-devtools-signals",
        })
        .selected(move |read: &mut ReadCx<'_>| read.try_get(state.tab) == Some(option))
        .on_tap(move |write| {
            if write.try_get(state.tab).is_some() {
                write.set(state.tab, option);
            }
        })
        .build()
        .for_state(octara::prelude::State::SELECTED, |style| style.background(ColorToken::FillSelected))
}

fn label(value: impl IntoText) -> El {
    text(value).font(Font::Subheadline).foreground(ColorToken::LabelSecondary)
}

fn toggle(state: State, name: &'static str, layer: fn(&mut Layers) -> &mut bool) -> impl IntoView {
    button(move |read: &mut ReadCx<'_>| {
        let mut layers = read.try_get(state.layers).unwrap_or_default();
        format!("{name} {}", if *layer(&mut layers) { "on" } else { "off" })
    })
    .control_size(crate::ControlSize::Small)
    .on_tap(move |write| {
        if let Some(mut layers) = write.try_get(state.layers) {
            let value = layer(&mut layers);
            *value = !*value;
            write.set(state.layers, layers);
        }
    })
}

fn layout(state: State) -> El {
    vstack().spacing(6).child((
        toggle(state, "Paint coverage", |layers| &mut layers.paint_coverage),
        label("Green cached · Red rebuilt"),
        label(move |read: &mut ReadCx<'_>| {
            let Some(receipt) = state.receipt(read) else { return String::new() };
            let Some(node) = geometry::selected(&receipt, read.try_get(state.picked).flatten()) else {
                return "Move the pointer over a node in the inspected window.".into();
            };
            let snapshot = receipt.snapshot.as_ref().and_then(|tree| tree.nodes.iter().find(|item| item.target == node.target));
            let name = snapshot
                .and_then(|item| item.test_id.as_deref().or(item.label.as_deref()))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{:?}", node.target.target));
            format!("{name}   {:.0} × {:.0} px", node.border.w, node.border.h)
        })
        .foreground(ColorToken::Label),
        label(move |read: &mut ReadCx<'_>| {
            let Some(receipt) = state.receipt(read) else { return String::new() };
            let Some(node) = geometry::selected(&receipt, read.try_get(state.picked).flatten()) else { return String::new() };
            let containment = match (node.contain.contains(Contain::LAYOUT), node.contain.contains(Contain::PAINT)) {
                (true, true) => "Layout and paint",
                (true, false) => "Layout",
                (false, true) => "Paint",
                (false, false) => "None",
            };
            let safe = receipt.snapshot.as_ref().and_then(|tree| tree.viewport.safe_area);
            let safe = safe.map_or_else(|| "full viewport".into(), |rect| format!("{:.0} × {:.0} px", rect.w, rect.h));
            format!("Containment {containment} · {} tracks · Safe area {safe}", node.tracks.len())
        }),
        hstack().spacing(9).child((
            swatch("Margin", geometry::MARGIN),
            swatch("Border", geometry::BORDER),
            swatch("Padding", geometry::PADDING),
            swatch("Content", geometry::CONTENT),
        )),
    ))
}

fn swatch(name: &'static str, color: Color) -> El {
    hstack().spacing(4).align(octara::Align::Center).child((hstack().size(7).background(color), label(name)))
}

const FRAME_BUDGET: Duration = Duration::from_nanos(8_333_333);
const VISIBLE_FRAMES: usize = 64;
const STAGE_NAMES: [&str; 7] = ["Ingress", "React", "Commit", "Project", "Prepare", "GPU", "Present"];
const STAGE_COLORS: [Color; 7] = [rgb(0x56c3ef), rgb(0x7cdca3), rgb(0xc6d971), rgb(0xf9ba74), rgb(0xf4868c), rgb(0xb395f2), rgb(0x80a2f0)];

fn stages(frame: &FrameSample) -> [Option<Duration>; 7] {
    let FrameStageTimings { ingress, react, commit, project, gpu, present, .. } = frame.stages;
    [ingress, react, commit, project, frame.work.render.map(|work| work.prepare), gpu, present]
}

#[derive(Clone)]
pub(crate) struct PausedFrames {
    samples: Arc<[FrameSample]>,
    selected: usize,
}

fn frames(state: State) -> El {
    vstack().spacing(6).child((
        hstack()
            .spacing(4)
            .child((toggle(state, "Damage", |layers| &mut layers.damage), toggle(state, "Overdraw", |layers| &mut layers.overdraw))),
        show(
            move |read| read.try_get(state.layers).is_some_and(|layers| layers.damage),
            move |_| vstack().spacing(4).child((geometry::damage_map(state), label("Orange damage · Violet backdrop"))),
        ),
        show(move |read| read.try_get(state.layers).is_some_and(|layers| layers.overdraw), move |_| label("Red overdraw estimate")),
        label("120 Hz frame budget · 8.33 ms"),
        canvas(move |read, canvas| {
            if let Some(paused) = read.try_get(state.paused_frames).flatten() {
                waterfall(canvas, &paused.samples, Some(paused.selected));
            } else if let Some(receipt) = state.receipt(read)
                && let Some(history) = &receipt.telemetry
            {
                waterfall(canvas, &history.frames, None);
            }
        })
        .fill_width()
        .height(74)
        .background(ColorToken::Canvas)
        .corner_radius(RadiusToken::Small),
        hstack().spacing(4).child((
            button(move |read: &mut ReadCx<'_>| if read.try_get(state.paused_frames).flatten().is_some() { "Resume" } else { "Pause" })
                .control_size(crate::ControlSize::Small)
                .on_tap(move |write| toggle_pause(write, state)),
            frame_step(state, "Earlier", -1),
            frame_step(state, "Later", 1),
        )),
        label(move |read: &mut ReadCx<'_>| {
            let frame = match read.try_get(state.paused_frames).flatten() {
                Some(paused) => paused.samples.get(paused.selected).copied(),
                None => state.receipt(read).and_then(|receipt| receipt.telemetry.as_ref()?.frames.last().copied()),
            };
            let Some(frame) = frame else { return "Waiting for frame telemetry".into() };
            let measured = STAGE_NAMES
                .into_iter()
                .zip(stages(&frame))
                .map(|(name, time)| time.map_or_else(|| format!("{name} —"), |time| format!("{name} {time:?}")))
                .collect::<Vec<_>>()
                .join("  ·  ");
            let stamp = frame.stamp.map_or_else(|| format!("Projection {}", frame.revision), |stamp| format!("Frame {}", stamp.frame));
            format!("{stamp}\n{measured}")
        }),
    ))
}

fn toggle_pause(write: &mut WriteCx<'_>, state: State) {
    let Some(paused) = write.try_get(state.paused_frames) else { return };
    if paused.is_some() {
        write.set(state.paused_frames, None);
        return;
    }
    let paused = write.read(|read| {
        let receipt = state.receipt(read)?;
        let frames = &receipt.telemetry.as_ref()?.frames;
        let first = frames.len().saturating_sub(VISIBLE_FRAMES);
        let samples = &frames[first..];
        let selected = samples.len().checked_sub(1)?;
        Some(PausedFrames { samples: Arc::from(samples), selected })
    });
    if paused.is_some() {
        write.set(state.paused_frames, paused);
    }
}

fn frame_step(state: State, name: &'static str, step: isize) -> impl IntoView {
    button(name)
        .control_size(crate::ControlSize::Small)
        .disabled(move |read: &mut ReadCx<'_>| read.try_get(state.paused_frames).flatten().is_none())
        .on_tap(move |write| {
            if let Some(Some(mut paused)) = write.try_get(state.paused_frames) {
                paused.selected = paused.selected.saturating_add_signed(step).min(paused.samples.len() - 1);
                write.set(state.paused_frames, Some(paused));
            }
        })
}

fn waterfall(canvas: &mut Canvas, samples: &[FrameSample], selected: Option<usize>) {
    let width = canvas.width();
    let height = canvas.height();
    let stride = width / VISIBLE_FRAMES as f32;
    let full_height = FRAME_BUDGET.saturating_mul(2);
    let y = |elapsed: Duration| height * (1.0 - elapsed.as_secs_f32() / full_height.as_secs_f32()).max(0.0);
    for (i, (index, sample)) in samples.iter().enumerate().rev().take(VISIBLE_FRAMES).enumerate() {
        let x = width - (i + 1) as f32 * stride;
        let mut elapsed = Duration::ZERO;
        for (stage, color) in stages(sample).into_iter().zip(STAGE_COLORS) {
            let Some(stage) = stage else { continue };
            let bottom = y(elapsed);
            elapsed = elapsed.saturating_add(stage);
            let top = y(elapsed);
            canvas.rect(Rect::new(x, top, (stride - 1.0).max(1.0), bottom - top), color);
        }
        if elapsed > FRAME_BUDGET {
            canvas.rect(Rect::new(x, 0.0, (stride - 1.0).max(1.0), 2.0), rgb(0xf74d57));
        }
        if selected == Some(index) {
            canvas.rect(Rect::new(x, height - 2.0, (stride - 1.0).max(1.0), 2.0), ColorToken::Label);
        }
    }
    canvas.rect(Rect::new(0.0, y(FRAME_BUDGET), width, 1.0), ColorToken::Outline);
}

fn signals(state: State) -> El {
    vstack().spacing(6).child((
        hstack().spacing(4).align(octara::Align::Center).child((
            button("Previous").control_size(crate::ControlSize::Small).on_tap(move |write| navigate(write, state, -1)),
            button("Next").control_size(crate::ControlSize::Small).on_tap(move |write| navigate(write, state, 1)),
            label(move |read: &mut ReadCx<'_>| {
                let Some(receipt) = state.receipt(read) else { return String::new() };
                let Some(data) = &receipt.devtools else { return String::new() };
                let graph = &data.graph;
                if graph.nodes.is_empty() {
                    "No tracked dependencies".into()
                } else {
                    let index = cursor(graph, read.try_get(state.graph_cursor).flatten());
                    format!("{} of {} dependencies", index + 1, graph.nodes.len())
                }
            }),
        )),
        canvas(move |read, canvas| {
            if let Some(receipt) = state.receipt(read)
                && let Some(data) = &receipt.devtools
            {
                graph_diagram(canvas, &data.graph, read.try_get(state.graph_cursor).flatten());
            }
        })
        .fill_width()
        .height(80)
        .background(ColorToken::Canvas)
        .corner_radius(RadiusToken::Small),
        label(move |read: &mut ReadCx<'_>| {
            let Some(receipt) = state.receipt(read) else { return String::new() };
            let Some(data) = &receipt.devtools else { return String::new() };
            let graph = &data.graph;
            let Some(target) = graph.nodes.get(cursor(graph, read.try_get(state.graph_cursor).flatten())).and_then(|node| node.target)
            else {
                return String::new();
            };
            let node = receipt.snapshot.as_ref().and_then(|tree| tree.nodes.iter().find(|node| node.target == target));
            let name = node.and_then(|node| node.test_id.as_deref().or(node.label.as_deref()));
            name.map_or_else(|| format!("Bound to {:?}", target.target), |name| format!("Bound to {name}"))
        }),
        hstack().spacing(4).child((
            jump(state, "Last write", |cycle| &cycle.writes),
            jump(state, "Early cutoff", |cycle| &cycle.early_cutoffs),
            jump(state, "Updated binding", |cycle| &cycle.bindings),
        )),
        label(move |read: &mut ReadCx<'_>| {
            let Some(receipt) = state.receipt(read) else { return String::new() };
            let Some(data) = &receipt.devtools else { return String::new() };
            let Some(cycle) = &data.graph.cycle else { return "Waiting for a causal cycle".into() };
            let summary = if !cycle.delivered {
                "Refused"
            } else if cycle.handled {
                "Handled"
            } else {
                "Delivered"
            };
            format!(
                "{summary} · {} rounds\nWrites {} · Early cutoffs {} · Bindings {}",
                cycle.rounds,
                ids(&cycle.writes),
                ids(&cycle.early_cutoffs),
                ids(&cycle.bindings),
            )
        }),
    ))
}

fn ids(ids: &[u64]) -> String {
    if ids.is_empty() {
        return "—".into();
    }
    let mut summary = ids.iter().take(8).map(u64::to_string).collect::<Vec<_>>().join(", ");
    if ids.len() > 8 {
        summary.push_str(&format!(" +{}", ids.len() - 8));
    }
    summary
}

fn cursor(graph: &ReactiveGraph, selected: Option<u64>) -> usize {
    let default = || graph.cycle.as_ref().and_then(|cycle| cycle.writes.first().copied());
    selected.or_else(default).and_then(|id| graph.nodes.iter().position(|node| node.id == id)).unwrap_or(0)
}

fn navigate(write: &mut WriteCx<'_>, state: State, delta: isize) {
    let next = write.read(|read| {
        let receipt = state.receipt(read)?;
        let graph = &receipt.devtools.as_ref()?.graph;
        let current = cursor(graph, read.try_get(state.graph_cursor)?);
        let next = current.saturating_add_signed(delta).min(graph.nodes.len().saturating_sub(1));
        graph.nodes.get(next).map(|node| node.id)
    });
    if let Some(next) = next {
        write.set_if_changed(state.graph_cursor, Some(next));
    }
}

fn jump(state: State, label: &'static str, ids: fn(&CausalCycle) -> &[u64]) -> impl IntoView {
    button(label)
        .control_size(crate::ControlSize::Small)
        .disabled(move |read: &mut ReadCx<'_>| state.receipt(read).and_then(|receipt| cycle_node(&receipt, ids)).is_none())
        .on_tap(move |write| {
            let selected = write.read(|read| state.receipt(read).and_then(|receipt| cycle_node(&receipt, ids)));
            if let Some(selected) = selected {
                write.set_if_changed(state.graph_cursor, Some(selected));
            }
        })
}

fn cycle_node(receipt: &AgentReceipt, ids: fn(&CausalCycle) -> &[u64]) -> Option<u64> {
    let graph = &receipt.devtools.as_ref()?.graph;
    ids(graph.cycle.as_ref()?).iter().copied().find(|id| graph.nodes.iter().any(|node| node.id == *id))
}

fn graph_diagram(canvas: &mut Canvas, graph: &ReactiveGraph, selected: Option<u64>) {
    let Some(node) = graph.nodes.get(cursor(graph, selected)) else { return };
    let center = canvas.width() * 0.5;
    let baseline = canvas.height() * 0.5;
    let incoming: Vec<_> = graph.nodes.iter().filter(|source| node.sources.contains(&source.id)).take(3).collect();
    let outgoing: Vec<_> = graph.nodes.iter().filter(|sink| sink.sources.contains(&node.id)).take(3).collect();
    let core = Point::new(center, baseline);
    for (side, neighbors) in [(-1.0, incoming), (1.0, outgoing)] {
        for (index, neighbor) in neighbors.iter().enumerate() {
            let x = center + side * center * 0.63;
            let y = baseline + (index as f32 - 0.5 * (neighbors.len() - 1) as f32) * 23.0;
            let point = Point::new(x, y);
            let path = Path::new().move_to(core).line_to(point);
            canvas.stroke(&path, &Stroke::new(1.0), ColorToken::Outline);
            graph_node(canvas, neighbor, point, false);
        }
    }
    graph_node(canvas, node, core, true);
}

fn graph_node(canvas: &mut Canvas, node: &ReactiveNode, point: Point, active: bool) {
    let width = (canvas.width() * 0.27).min(112.0);
    let bounds = Rect::new(point.x - width * 0.5, point.y - 10.0, width, 20.0);
    canvas.rect(bounds, if active { ColorToken::FillSelected } else { ColorToken::Elevated });
    canvas.text(format!("{:?} {}", node.kind, node.id), point).align(Align::Center).valign(Align::Center).size(10.0);
}
