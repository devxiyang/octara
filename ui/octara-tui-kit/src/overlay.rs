//! Modal surfaces, command dispatch, and status feedback.

use crate::{BorderStyle, DialogState, ToastQueue, TuiIcon, TuiTheme, button, panel, text_input};
use octara::prelude::*;
use octara::tui::{CellEffectHint, ColorTier, TuiCapabilitiesKey, TuiConsoleLogKey};
use std::{sync::Arc, time::Duration};

pub fn dialog<C>(
    state: DialogState,
    owner: El<C>,
    title: impl Into<Arc<str>>,
    mut content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
) -> El<C> {
    let title = title.into();
    state.root(owner, move |build| {
        let body = state.panel(
            panel(BorderStyle::Rounded, None)
                .width(54)
                .max_width(fraction(0.95))
                .max_height(fraction(0.90))
                .overflow_y(Overflow::Scroll)
                .cell_shadow()
                .cell_effect(CellEffectHint::FadeOverlay)
                .child(state.title(text(title.clone()).selectable(false).font_weight(Weight::Semibold)))
                .child(content(build)),
        );
        vstack()
            .fill()
            .align(Align::Center)
            .distribute(Distribute::Center)
            .child(
                state.backdrop(
                    vstack()
                        .absolute()
                        .inset(0)
                        .style_in_env(|read, env, patch| patch.background(TuiTheme::read(read, env).scrim))
                        .cell_effect(CellEffectHint::FadeOverlay)
                        .selectable(false),
                ),
            )
            .child(body)
    })
}

pub fn confirm_dialog<C>(
    state: DialogState,
    owner: El<C>,
    title: impl Into<Arc<str>>,
    message: impl Into<Arc<str>>,
    confirm: impl Fn(&mut WriteCx<'_>) + Clone + 'static,
) -> El<C> {
    let message = message.into();
    dialog(state.alert(), owner, title, move |_| {
        let confirm = confirm.clone();
        vstack().child(state.description(text(message.clone()))).child(
            hstack().spacing(1).child(button("Cancel", move |write| state.set_open(write, false)).autofocus()).child(button(
                "Confirm",
                move |write| {
                    state.set_open(write, false);
                    confirm(write);
                },
            )),
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub title: Arc<str>,
    pub command: Arc<str>,
    pub group: Arc<str>,
    pub shortcut: Arc<str>,
}

impl Command {
    pub fn new(title: impl Into<Arc<str>>, command: impl Into<Arc<str>>) -> Self {
        Self { title: title.into(), command: command.into(), group: "".into(), shortcut: "".into() }
    }

    pub fn group(mut self, group: impl Into<Arc<str>>) -> Self {
        self.group = group.into();
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<Arc<str>>) -> Self {
        self.shortcut = shortcut.into();
        self
    }
}

fn fuzzy_score(query: &str, candidate: &str) -> Option<usize> {
    let mut input = query.chars().filter(|ch| !ch.is_whitespace());
    let Some(mut target) = input.next() else { return Some(0) };
    let mut score = 0;
    let mut gap = 0;
    let mut boundary = true;
    for ch in candidate.chars() {
        if ch == target {
            score += gap + usize::from(!boundary);
            gap = 0;
            let Some(next) = input.next() else { return Some(score) };
            target = next;
        } else {
            gap += 1;
        }
        boundary = !ch.is_alphanumeric();
    }
    None
}

/// Opens with Ctrl+P or the mounted `tui.commands` command.
pub fn command_palette<C>(build: &mut BuildCx<'_>, owner: El<C>, commands: impl Into<Arc<[Command]>>) -> El<C> {
    let state = DialogState::new(build, false);
    let query = build.signal(String::new());
    let open = move |write: &mut WriteCx<'_>| {
        write.set(query, String::new());
        state.set_open(write, true);
    };
    build.on_chord(Chord { key: Key::Char('p'), modifiers: Modifiers::CTRL, platform_mod: false }, open);
    let owner = owner.on_command("tui.commands", open);
    let commands = commands.into();
    dialog(state, owner, "Command palette", move |build| {
        let commands = commands.clone();
        let rows = build.derive_list(move |read| {
            let query = read.get(query).to_lowercase();
            let mut matched: Vec<_> = commands
                .iter()
                .enumerate()
                .filter_map(|(index, command)| {
                    let candidate = format!("{} {} {}", command.title, command.group, command.shortcut).to_lowercase();
                    fuzzy_score(&query, &candidate).map(|score| (score, index, command))
                })
                .collect();
            matched.sort_by(|a, b| a.2.group.cmp(&b.2.group).then_with(|| a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            let mut group = "";
            matched
                .into_iter()
                .take(50)
                .map(|(_, index, command)| {
                    let heading = command.group.as_ref() != group;
                    group = &command.group;
                    (index, (command.clone(), heading))
                })
                .collect::<Vec<_>>()
        });
        let active = build.signal(0_usize);
        let icon = TuiIcon::Search.view(build);
        let query_field = text_input(query).autofocus().placeholder("Search commands").on_key(move |write, event| {
            let Some(movement) = (event.modifiers.is_empty()).then_some(event.key) else { return false };
            match movement {
                Key::Down | Key::Up => {
                    let count = write.read(|read| read.len(rows));
                    if count != 0 {
                        let index = write.get(active).min(count - 1);
                        let next = if movement == Key::Down { (index + 1).min(count - 1) } else { index.saturating_sub(1) };
                        write.set(active, next);
                    }
                }
                Key::Enter => {
                    let command = write.read(|read| {
                        let index = read.get(active);
                        let key = read.row(rows, index)?;
                        read.with_row(rows, &key, |row| row.map(|(command, _)| command.command.clone()))
                    });
                    if let Some(command) = command {
                        state.set_open(write, false);
                        write.request_command_after_commit(&command);
                    }
                }
                _ => return false,
            }
            true
        });
        build.watch(
            move |read| read.get(query),
            move |write, _, _| {
                write.set_if_changed(active, 0);
            },
        );
        vstack()
            .semantic_role(SemanticRole::Menu)
            .semantic_label("Command palette")
            .semantic_data(move |read| crate::semantic::object([("query", read.get(query).into()), ("matches", read.len(rows).into())]))
            .semantic_action("filter", "filter(query)", move |write, args| {
                let Some(value) = args.and_then(SemanticValue::as_str) else { return false };
                write.set(query, value.to_owned());
                true
            })
            .child(hstack().height(1).spacing(1).child(icon).child(query_field.grow(1.0)))
            .child(vstack().max_height(15).min_height(1).overflow_y(Overflow::Scroll).child(each(rows, move |_, &key, row| {
                let title = move |read: &mut ReadCx<'_>| read.with(row, |(command, _)| command.title.clone());
                let shortcut = move |read: &mut ReadCx<'_>| read.with(row, |(command, _)| command.shortcut.clone());
                let selected = move |read: &mut ReadCx<'_>| read.rank(rows, &key) == Some(read.get(active));
                vstack()
                    .child(show(
                        move |read| read.with(row, |(_, heading)| *heading),
                        move |_| {
                            text(move |read: &mut ReadCx<'_>| read.with(row, |(command, _)| command.group.clone()))
                                .selectable(false)
                                .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted))
                        },
                    ))
                    .child(
                        hstack()
                            .height(1)
                            .spacing(1)
                            .fill_width()
                            .semantic_role(SemanticRole::Item)
                            .focusable()
                            .selectable(false)
                            .selected(selected)
                            .style_in_env(move |read, env, patch| {
                                if selected(read) { patch.background(TuiTheme::read(read, env).selection).underline(true) } else { patch }
                            })
                            .child(text(title).grow(1.0))
                            .child(text(shortcut))
                            .on_tap(move |write| {
                                let command = write.with(row, |(command, _)| command.command.clone());
                                state.set_open(write, false);
                                write.request_command_after_commit(&command);
                            }),
                    )
            })))
    })
}

/// Toggles with F12 or the mounted `tui.console` command.
pub fn console_overlay<C>(build: &mut BuildCx<'_>, owner: El<C>) -> El<C> {
    let state = DialogState::new(build, false);
    let console = build.env_key::<TuiConsoleLogKey>();
    let toggle = move |write: &mut WriteCx<'_>| {
        let open = write.read(|read| state.is_open(read));
        state.set_open(write, !open);
    };
    build.on_chord(Chord { key: Key::F(12), modifiers: Modifiers::empty(), platform_mod: false }, toggle);
    let owner = owner.on_command("tui.console", toggle);
    dialog(state, owner, "Terminal console", move |build| {
        let Some(console) = console.clone() else {
            return vstack().child(text("No terminal log provider"));
        };
        let epoch = build.signal(0_usize);
        let active = build.env().appears_active;
        tick_while(build, move |read| read.get(active), epoch);
        let mut previous = Vec::new();
        let contents = build.memo_with(String::new(), move |read, contents| {
            read.get(epoch);
            let entries = console.snapshot();
            if entries == previous {
                return false;
            }
            previous = entries;
            let mut output = previous.iter().map(AsRef::as_ref).collect::<Vec<_>>().join("\n");
            if let Some(duration) = console.last_frame_time() {
                output.push_str(&format!("\nLast frame paint and output {:.3} ms", duration.as_secs_f64() * 1000.0));
            }
            *contents = output;
            true
        });
        vstack()
            .height(10)
            .overflow_y(Overflow::Scroll)
            .follow_tail()
            .selectable(true)
            .child(text(contents))
            .child(button("Close", move |write| state.set_open(write, false)).autofocus())
    })
}

pub fn toast(queue: ToastQueue<String>) -> El {
    vstack().position(Position::Absolute).bottom(1).right(1).width(32).max_width(fraction(0.9)).z_index(1).child(each(
        queue.items(),
        move |_, &id, entry| {
            panel(BorderStyle::LeftBar, None).cell_effect(CellEffectHint::FadeOverlay).selectable(false).child(
                hstack()
                    .spacing(1)
                    .child(text(move |read: &mut ReadCx<'_>| read.with(entry, |entry| entry.value.clone())).grow(1.0))
                    .child(button("×", move |write| {
                        queue.dismiss(write, id);
                    })),
            )
        },
    ))
}

pub fn progress(amount: impl IntoProp<f32>, columns: usize) -> El {
    let amount = amount.into_prop();
    let columns = columns.max(1);
    let display = scoped(move |build| {
        let env = build.env();
        let mut amount = amount;
        text(move |read: &mut ReadCx<'_>| {
            let theme = TuiTheme::read(read, env);
            let fraction = match &mut amount {
                Prop::Static(amount) => *amount,
                Prop::Dyn(amount) => amount(read),
            }
            .clamp(0.0, 1.0);
            let filled = fraction * columns as f32;
            let complete = filled as usize;
            let head = usize::from(complete < columns && filled.fract() >= 0.25);
            let accent = Span { color: Some(theme.accent.into()), ..Span::default() };
            rich()
                .span("━".repeat(complete), accent)
                .span("╸".repeat(head), accent)
                .span("─".repeat(columns - complete - head), Span { color: Some(theme.separator.into()), ..Span::default() })
        })
    });
    hstack().width(columns as f32).height(1).shrink(0.0).semantic_role(SemanticRole::Progress).selectable(false).child(display)
}

pub fn spinner(build: &mut BuildCx<'_>) -> El {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let env = build.env();
    let caps = build.env_key::<TuiCapabilitiesKey>();
    let phase = build.signal(0_usize);
    let animated = move |read: &mut ReadCx<'_>| {
        read.get(env.appears_active) && !read.get(env.reduce_motion) && caps.is_none_or(|caps| read.get(caps).color != ColorTier::NoColor)
    };
    tick_while(build, animated, phase);
    text(move |read: &mut ReadCx<'_>| if animated(read) { FRAMES[read.get(phase) % FRAMES.len()] } else { "●" })
        .width(1)
        .height(1)
        .semantic_role(SemanticRole::Progress)
        .label("Working")
        .selectable(false)
}

fn tick_while(build: &mut BuildCx<'_>, enabled: impl Fn(&mut ReadCx<'_>) -> bool + 'static, phase: Signal<usize>) {
    let mut running = None;
    build.watch(enabled, move |write, &enabled, _| {
        if let Some(task) = running.take() {
            write.cancel_task(task);
        }
        if enabled {
            running = Some(write.spawn("terminal status", move |task| async move {
                let mut interval = task.interval(Duration::from_millis(100));
                let mut tick = 0_usize;
                loop {
                    interval.tick().await;
                    tick = tick.wrapping_add(1);
                    task.write(|write| write.set(phase, tick));
                }
            }));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn palette_matches_ordered_characters_and_ranks_contiguous_words() {
        assert!(fuzzy_score("ts", "theme switch") < fuzzy_score("ts", "terminate this session"));
        assert!(fuzzy_score("sz", "theme switch").is_none());
    }
}
