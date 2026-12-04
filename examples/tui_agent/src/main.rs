use octara::prelude::*;
use octara::tui::{CellEffectHint, ConsoleLogSink, TuiCapabilitiesKey, TuiConsoleLogKey};
use octara_host_tui::TuiOptions;
use octara_markdown::{Completion, MarkdownComposer, TriggerQuery};
use octara_tui_kit::{
    BorderStyle, Command, DiffLayout, DiffOptions, DiffSource, SelectionModel, ToolStatus, TreeItem, TreeViewState, TuiTheme,
    command_palette, console_overlay, diff_view, keybind_bar, markdown_view, panel, scroll_box, split_pane, status_bar, text_area,
    tool_card, tree_view,
};
use std::{io, time::Duration};

const RESPONSE: &[&str] = &[
    "### Workspace summary\n\n",
    "The demo loaded the retained layout and terminal host modules. ",
    "The composer uses the same editor session as Octara’s other hosts.\n\n",
    "~~~rust\nfn describe(width: u16) -> &'static str {\n",
    "    if width >= 100 { \"split\" } else { \"unified\" }\n}\n~~~\n\n",
    "The wide layout can display the changed files in a sidebar. ",
    "Visit [the Octara workspace](https://github.com/octoii-works/octara) for the project source.",
];

const PATCH: &str = "@@ -12,3 +12,3 @@\n fn layout(width: u16) {\n-    let mode = \"compact\";\n+    let mode = if width >= 100 { \"split\" } else { \"unified\" };\n }";

#[derive(Clone, PartialEq)]
enum Turn {
    User(String),
    Reply(String),
}

#[derive(Clone, Copy)]
struct Conversation {
    history: Signal<Vec<Turn>>,
    live: Signal<String>,
    streaming: Signal<bool>,
    generation: Signal<u64>,
}

impl Conversation {
    fn new(build: &mut BuildCx<'_>) -> Self {
        Self {
            history: build.signal(Vec::new()),
            live: build.signal(String::new()),
            streaming: build.signal(false),
            generation: build.signal(0),
        }
    }

    fn start(self, write: &mut WriteCx<'_>, prompt: String, log: ConsoleLogSink) {
        push_turn(write, self.history, Turn::User(prompt));
        let token = write.get(self.generation) + 1;
        write.set(self.generation, token);
        write.set(self.streaming, true);
        log.log("Started local response");
        write.spawn("scripted terminal response", move |task| async move {
            let mut response = String::new();
            for chunk in RESPONSE {
                task.sleep(Duration::from_millis(90)).await;
                response.push_str(chunk);
                if !task
                    .write(|write| {
                        if write.get(self.generation) != token {
                            return false;
                        }
                        write.set(self.live, response.clone());
                        true
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
            task.write(|write| {
                push_turn(write, self.history, Turn::Reply(response));
                write.set(self.live, String::new());
                write.set(self.streaming, false);
            });
            log.log("Completed local response");
        });
    }

    fn cancel(self, write: &mut WriteCx<'_>, log: &ConsoleLogSink) {
        let next = write.get(self.generation) + 1;
        write.set(self.generation, next);
        let partial = write.get(self.live);
        if !partial.is_empty() {
            push_turn(write, self.history, Turn::Reply(partial));
        }
        write.set(self.live, String::new());
        write.set(self.streaming, false);
        log.log("Response cancelled");
    }
}

fn push_turn(write: &mut WriteCx<'_>, history: Signal<Vec<Turn>>, turn: Turn) {
    write.mutate(history, |history| {
        history.push(turn);
        true
    });
}

fn main() -> io::Result<()> {
    octara_host_tui::run(TuiOptions { target_fps: 120, ..TuiOptions::default() }, agent)
}

fn agent(build: &mut BuildCx<'_>) -> El {
    let env = build.env();
    let initial_scheme = build.read(|read| read.get(env.color_scheme));
    let scheme = build.signal(initial_scheme);
    let sidebar = build.signal(true);
    let split_diff = build.signal(true);
    let caps = build.env_key::<TuiCapabilitiesKey>();
    let conversation = Conversation::new(build);
    let scroll = scroll_box(build, "transcript", true);
    let pinned = scroll.is_pinned_bottom();
    let jump = scroll.clone();
    let transcript = transcript(build, conversation, split_diff);
    let transcript = scroll.view(build, transcript);
    let files = changed_files(build);
    let workspace = split_pane(transcript, files, move |read: &mut ReadCx<'_>| {
        if read.get(sidebar) && caps.is_some_and(|caps| read.get(caps).columns >= 100) { 29.0_f32 } else { 0.0 }
    });
    let editor = composer(build, conversation);
    let header = status_bar((
        text("Octara").font_weight(Weight::Semibold),
        text("Workspace").grow(1.0),
        show(move |read| read.get(conversation.streaming), |_| text("Streaming").cell_effect(CellEffectHint::StatusPulse)),
        text("Local fixture"),
    ));
    let root = vstack()
        .fill()
        .min_height(0)
        .theme_with(move |read, theme| theme.set_color_scheme(read.get(scheme)))
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.canvas).foreground(theme.primary)
        })
        .child(header)
        .child(workspace.grow(1.0).min_height(0))
        .child(editor)
        .child(status_bar((
            keybind_bar(&[("Ctrl+P", "Commands"), ("F12", "Console"), ("Shift+Enter", "New line")]).grow(1.0),
            text(move |read: &mut ReadCx<'_>| if read.get(pinned) { "" } else { "End to follow" }),
        )))
        .on_command("theme", move |write| {
            let next = if write.get(scheme) == ColorScheme::Dark { ColorScheme::Light } else { ColorScheme::Dark };
            write.set(scheme, next);
        })
        .on_command("diff", move |write| {
            let next = !write.get(split_diff);
            write.set(split_diff, next);
        })
        .on_command("sidebar", move |write| {
            let next = !write.get(sidebar);
            write.set(sidebar, next);
        })
        .on_command("bottom", move |write| jump.jump_to_bottom(write))
        .on_command("clear", move |write| write.set(conversation.history, Vec::new()))
        .on_command("quit", |write| {
            if let Some(window) = write.window_id() {
                write.close_window(window);
            }
        });
    let root = command_palette(
        build,
        root,
        [
            Command::new("Toggle light or dark theme", "theme").group("Appearance"),
            Command::new("Toggle split or unified diff", "diff").group("Appearance"),
            Command::new("Toggle files sidebar", "sidebar").group("Appearance"),
            Command::new("Jump to bottom", "bottom").group("Session").shortcut("End"),
            Command::new("Clear transcript", "clear").group("Session"),
            Command::new("Quit agent", "quit").group("Session").shortcut("Ctrl+C"),
        ],
    );
    console_overlay(build, root)
}

fn transcript(build: &mut BuildCx<'_>, conversation: Conversation, split_diff: Signal<bool>) -> El {
    let rows = build.derive_list(move |read| read.with(conversation.history, |history| history.iter().cloned().enumerate().collect()));
    vstack()
        .fill_width()
        .spacing(1)
        .child(markdown_view(build, "### Workspace\n\nAsk about the local demo or type @ to reference a file."))
        .child(tool_card(build, "Inspect workspace", ToolStatus::Succeeded, |_| text("Loaded the local demo fixture.")))
        .child(keyed(
            move |read| read.get(split_diff),
            |build, &split| {
                let layout = if split { DiffLayout::Split } else { DiffLayout::Unified };
                diff_view(build, DiffSource::Patch(PATCH.into()), DiffOptions { title: "layout.rs".into(), layout })
            },
        ))
        .child(each(rows, |build, _, turn| {
            if build.read(|read| read.with(turn, |turn| matches!(turn, Turn::User(_)))) {
                panel(BorderStyle::LeftBar, None).child(text(move |read: &mut ReadCx<'_>| read.with(turn, turn_text)))
            } else {
                markdown_view(build, move |read: &mut ReadCx<'_>| read.with(turn, turn_text))
            }
        }))
        .child(show(
            move |read| !read.with(conversation.live, String::is_empty),
            move |build| markdown_view(build, move |read: &mut ReadCx<'_>| read.get(conversation.live)),
        ))
}

fn turn_text(turn: &Turn) -> String {
    match turn {
        Turn::User(text) | Turn::Reply(text) => text.clone(),
    }
}

fn composer(build: &mut BuildCx<'_>, conversation: Conversation) -> TextInput {
    let log = build.env_key::<TuiConsoleLogKey>().unwrap_or_default();
    let draft = build.signal(String::new());
    let composer = MarkdownComposer::bind(build, draft);
    let editor = text_area(draft).rows(2, 5).autofocus().placeholder("Message the local agent").on_key(move |write, event| {
        if event.key == Key::Char('c') && event.modifiers == Modifiers::CTRL && write.get(conversation.streaming) {
            conversation.cancel(write, &log);
            return true;
        }
        if event.key != Key::Enter || !event.modifiers.is_empty() {
            return false;
        }
        let prompt = write.get(draft);
        if !prompt.trim().is_empty() && !write.get(conversation.streaming) {
            composer.set_markdown(write, "");
            conversation.start(write, prompt, log.clone());
        }
        true
    });
    composer.editor_with_completion_menu(
        build,
        editor,
        |_, query| suggestions(query),
        move |write, completion| {
            if let Some(command) = completion.action_key() {
                write.request_command_after_commit(command);
            }
        },
        |_, item, selected| {
            text(move |read: &mut ReadCx<'_>| read.with(item, |item| item.label.clone()))
                .fill_width()
                .height(1)
                .padding_start(1)
                .selectable(false)
                .style_in_env(move |read, env, patch| {
                    let theme = TuiTheme::read(read, env);
                    if read.get(selected) { patch.background(theme.selection).foreground(theme.primary).underline(true) } else { patch }
                })
        },
        octara_tui_kit::completion_menu(),
    )
}

fn changed_files(build: &mut BuildCx<'_>) -> El {
    let files = build.derive_list(|_| {
        vec![
            ("workspace", TreeItem::new("Workspace")),
            ("hosts", TreeItem::new("hosts").under("workspace")),
            ("layout", TreeItem::new("layout.rs").under("hosts")),
            ("readme", TreeItem::new("README.md").under("workspace")),
        ]
    });
    let selection = SelectionModel::single(build, Some("layout"));
    let tree = TreeViewState::new(build, files, vec!["workspace", "hosts"], selection);
    panel(BorderStyle::LeftBar, None)
        .fill_height()
        .padding(Edges::horizontal(Length::Px(1.0)))
        .child(text("Changed files").height(1).font_weight(Weight::Semibold).selectable(false))
        .child(tree_view(tree).grow(1.0).min_height(0))
}

fn suggestions(query: &TriggerQuery) -> Vec<Completion> {
    let choices = match query.trigger {
        '@' => [Completion::new("README.md", "octara-file://README.md"), Completion::new("layout.rs", "octara-file://layout.rs")],
        '/' => [Completion::action("/bottom", "bottom"), Completion::action("/quit", "quit")],
        _ => return Vec::new(),
    };
    choices.into_iter().filter(|item| item.label.trim_start_matches('/').starts_with(&query.query)).collect()
}
