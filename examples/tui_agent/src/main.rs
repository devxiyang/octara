mod showcase;

use octara::prelude::*;
use octara::tui::{
    BlockedReason, CellEffectHint, ConsoleLogSink, ProgramStatus, ProgressState, TuiCapabilitiesKey, TuiConsoleLogKey, TuiNotification,
    TuiNotificationKey, TuiProgramStatus, TuiProgramStatusKey, TuiWindow, TuiWindowKey,
};
use octara_host_tui::TuiOptions;
use octara_markdown::{Completion, MarkdownComposer, TriggerQuery};
use octara_tui_kit::{
    ApprovalDecision, BorderStyle, Command, Composer, ComposerAttachment, ComposerOptions, ComposerSteering, DiffLayout, DiffOptions,
    DiffSource, EditorKeymap, KeybindAction, PasteAttachmentPolicy, SelectionModel, ThemeSurfaceMode, ThinkingSummary, ToolStatus,
    TreeItem, TreeViewState, TuiTheme, TuiThemeKey, approval_bar, command_palette, composer_with_steering, console_overlay, diff_view,
    keybind_bar_actions, markdown_view, panel, scroll_box, split_pane, status_bar, thinking_block, tool_card, tree_view,
};
use std::{io, sync::Arc, time::Duration};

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
    User { text: String, attachments: Arc<[ComposerAttachment]> },
    Reply(String),
}

#[derive(Clone, Copy)]
struct Conversation {
    history: Signal<Vec<Turn>>,
    live: Signal<String>,
    streaming: Signal<bool>,
    generation: Signal<u64>,
    approval: Signal<bool>,
    always_approve: Signal<bool>,
    correction: Signal<Option<String>>,
}

impl Conversation {
    fn new(build: &mut BuildCx<'_>, review: bool) -> Self {
        Self {
            history: build.signal(Vec::new()),
            live: build.signal(String::new()),
            streaming: build.signal(review),
            generation: build.signal(0),
            approval: build.signal(review),
            always_approve: build.signal(false),
            correction: build.signal(None),
        }
    }

    fn start(self, write: &mut WriteCx<'_>, prompt: String, attachments: Vec<ComposerAttachment>, services: Services) {
        let Services { log, window, notification, active, status } = services;
        push_turn(write, self.history, Turn::User { text: prompt, attachments: attachments.into() });
        let token = write.get(self.generation) + 1;
        write.set(self.generation, token);
        write.set(self.streaming, true);
        write.set(self.approval, false);
        write.set(self.correction, None);
        if let Some(status) = &status {
            status.set_status(ProgramStatus::Working, Some("Preparing a local response"));
        }
        log.log("Started local response");
        if let Some(window) = &window {
            window.set_progress(ProgressState::Indeterminate);
        }
        write.spawn("scripted terminal response", move |task| async move {
            let mut response = String::new();
            for (index, chunk) in RESPONSE.iter().enumerate() {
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
                    if let Some(window) = &window {
                        window.set_progress(ProgressState::Hidden);
                    }
                    return;
                }
                if let Some(window) = &window {
                    window.set_progress(ProgressState::Normal(((index + 1) * 100 / RESPONSE.len()) as u8));
                }
            }
            let (focused, approval) = task
                .write(|write| {
                    if let Some(correction) = write.get(self.correction) {
                        response.push_str("\n\nFollow-up received: ");
                        response.push_str(&correction);
                    }
                    push_turn(write, self.history, Turn::Reply(response));
                    write.set(self.live, String::new());
                    write.set(self.streaming, false);
                    let approval = !write.get(self.always_approve);
                    write.set(self.approval, approval);
                    (write.get(active), approval)
                })
                .unwrap_or((true, false));
            if let Some(status) = status {
                if approval {
                    status.set_status(ProgramStatus::Blocked(BlockedReason::Permission), Some("Review the proposed change"));
                } else {
                    status.set_status(ProgramStatus::Done, Some("Local response ready"));
                }
            }
            if let Some(window) = &window {
                window.set_progress(ProgressState::Hidden);
            }
            if !focused && let Some(notification) = notification {
                notification.notify(Some("Octara"), "The local response is ready.");
            }
            log.log("Completed local response");
        });
    }

    fn cancel(self, write: &mut WriteCx<'_>, services: &Services) {
        let next = write.get(self.generation) + 1;
        write.set(self.generation, next);
        let partial = write.get(self.live);
        if !partial.is_empty() {
            push_turn(write, self.history, Turn::Reply(partial));
        }
        write.set(self.live, String::new());
        write.set(self.streaming, false);
        if let Some(window) = &services.window {
            window.set_progress(ProgressState::Hidden);
        }
        write.set(self.approval, false);
        if let Some(status) = &services.status {
            status.set_status(ProgramStatus::Idle, None);
        }
        services.log.log("Response cancelled");
    }
}

#[derive(Clone)]
struct Services {
    log: ConsoleLogSink,
    window: Option<Arc<dyn TuiWindow>>,
    notification: Option<Arc<dyn TuiNotification>>,
    active: ReadSignal<bool>,
    status: Option<Arc<dyn TuiProgramStatus>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Appearance {
    Dark,
    Light,
    Adaptive,
    File,
}

impl Appearance {
    fn scheme(self, terminal: ColorScheme) -> ColorScheme {
        match self {
            Self::Dark => ColorScheme::Dark,
            Self::Light => ColorScheme::Light,
            Self::Adaptive | Self::File => terminal,
        }
    }
}

fn push_turn(write: &mut WriteCx<'_>, history: Signal<Vec<Turn>>, turn: Turn) {
    write.mutate(history, |history| {
        history.push(turn);
        true
    });
}

fn main() -> io::Result<()> {
    #[cfg(feature = "theme-files")]
    let custom = std::env::var_os("OCTARA_TUI_THEME").map(TuiTheme::load).transpose().map_err(io::Error::other)?;
    #[cfg(not(feature = "theme-files"))]
    let custom = None;
    let review = std::env::args_os().any(|arg| arg == "--review");
    octara_host_tui::run(TuiOptions { target_fps: 120, tint_cursor: true, ..TuiOptions::default() }, move |build| {
        agent(build, custom, review)
    })
}

fn agent(build: &mut BuildCx<'_>, custom: Option<TuiTheme>, review: bool) -> El {
    let env = build.env();
    build.provide_env::<MediaResolverKey>(Arc::new(showcase::WorkspaceMedia));
    let appearance = build.signal(if custom.is_some() { Appearance::File } else { Appearance::Adaptive });
    let theme = build.memo(move |read| {
        let appearance = read.get(appearance);
        let theme = TuiTheme::for_scheme(appearance.scheme(read.get(env.color_scheme)));
        match appearance {
            Appearance::Adaptive => theme.with_surface_mode(ThemeSurfaceMode::TerminalAdaptive),
            Appearance::File => custom.unwrap_or(theme),
            _ => theme,
        }
    });
    build.provide_env::<TuiThemeKey>(theme);
    let services = Services {
        log: build.env_key::<TuiConsoleLogKey>().unwrap_or_default(),
        window: build.env_key::<TuiWindowKey>(),
        notification: build.env_key::<TuiNotificationKey>(),
        active: env.appears_active,
        status: build.env_key::<TuiProgramStatusKey>(),
    };
    if let Some(window) = &services.window {
        window.set_title("Octara Agent");
    }
    let sidebar = build.signal(true);
    #[cfg(all(feature = "pty", any(unix, windows)))]
    let show_terminal = build.signal(false);
    let split_diff = build.signal(true);
    let caps = build.env_key::<TuiCapabilitiesKey>();
    let conversation = Conversation::new(build, review);
    if review && let Some(status) = &services.status {
        status.set_status(ProgramStatus::Blocked(BlockedReason::Permission), Some("Review the proposed change"));
    }
    let scroll = scroll_box(build, "transcript", true);
    let search = scroll.search().clone();
    let find = search.clone();
    build.on_chord(Chord { key: Key::Char('f'), modifiers: Modifiers::CTRL, platform_mod: false }, move |write| search.open(write));
    let pinned = scroll.is_pinned_bottom();
    let jump = scroll.clone();
    let transcript = transcript(build, conversation, split_diff);
    let transcript = scroll.view(build, transcript);
    #[cfg(all(feature = "pty", any(unix, windows)))]
    let files = vstack().fill().child(keyed(
        move |read| read.get(show_terminal),
        |build, &terminal| {
            if terminal { embedded_terminal(build) } else { changed_files(build) }
        },
    ));
    #[cfg(not(all(feature = "pty", any(unix, windows))))]
    let files = changed_files(build);
    let workspace = split_pane(transcript, files, move |read: &mut ReadCx<'_>| {
        #[cfg(all(feature = "pty", any(unix, windows)))]
        if read.get(show_terminal) {
            return 36.0_f32;
        }
        if read.get(sidebar) && caps.is_some_and(|caps| read.get(caps).columns >= 100) { 29.0_f32 } else { 0.0 }
    });
    let draft = build.signal(if review { "Keep the unified diff for narrow terminals.".to_owned() } else { String::new() });
    let state = Composer::new(build, draft, PasteAttachmentPolicy::default());
    let steering_services = services.clone();
    let stop_services = services.clone();
    let approval_services = services.clone();
    let steering = ComposerSteering::new(
        conversation.streaming.read_only(),
        move |write, prompt, attachments| {
            write.set(conversation.correction, Some(prompt.clone()));
            push_turn(write, conversation.history, Turn::User { text: prompt, attachments: attachments.into() });
            steering_services.log.log("Updated the running response");
        },
        move |write| conversation.cancel(write, &stop_services),
    );
    let editor = composer_with_steering(build, state, ComposerOptions::default(), steering, move |build, field| {
        configure_composer(build, field, conversation, services, state, draft)
    });
    let approval = show(
        move |read| read.get(conversation.approval),
        move |_| {
            let services = approval_services.clone();
            approval_bar("Apply the proposed change to layout.rs?", move |write, decision| {
                write.set(conversation.approval, false);
                if decision == ApprovalDecision::ApproveAlways {
                    write.set(conversation.always_approve, true);
                }
                if review {
                    write.set(conversation.streaming, false);
                }
                let message = if decision == ApprovalDecision::Deny { "Change denied" } else { "Change approved" };
                services.log.log(message);
                if let Some(status) = &services.status {
                    status.set_status(ProgramStatus::Done, Some(message));
                }
            })
        },
    );
    let header = status_bar((
        text("Octara").font_weight(Weight::Semibold),
        text("Workspace").grow(1.0),
        show(move |read| read.get(conversation.streaming), |_| text("Streaming").cell_effect(CellEffectHint::StatusPulse)),
        text("Local fixture"),
    ));
    let root = vstack()
        .fill()
        .min_height(0)
        .theme_with(move |read, theme| theme.set_color_scheme(read.get(appearance).scheme(read.get(env.color_scheme))))
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.canvas).foreground(theme.primary)
        })
        .child(header)
        .child(workspace.grow(1.0).min_height(0))
        .child(approval)
        .child(editor)
        .child(show(move |read| !read.get(pinned), |_| status_bar(text("End to follow"))))
        .child(keybind_bar_actions(&[
            KeybindAction::new("Ctrl+P", "Commands", "tui.commands"),
            KeybindAction::new("Ctrl+F", "Find", "tui.find"),
            KeybindAction::new("Ctrl+G", "Editor", "tui.editor"),
            KeybindAction::new("F12", "Console", "tui.console"),
        ]))
        .on_command("tui.find", move |write| find.open(write))
        .on_command("theme.dark", move |write| write.set(appearance, Appearance::Dark))
        .on_command("theme.light", move |write| write.set(appearance, Appearance::Light))
        .on_command("theme.adaptive", move |write| write.set(appearance, Appearance::Adaptive))
        .on_command("theme.file", move |write| write.set(appearance, Appearance::File))
        .on_command("keys.standard", move |write| state.set_keymap(write, EditorKeymap::Standard))
        .on_command("keys.emacs", move |write| state.set_keymap(write, EditorKeymap::Emacs))
        .on_command("keys.vim", move |write| state.set_keymap(write, EditorKeymap::Vim))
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
    let commands = vec![
        Command::new("Octara Dark", "theme.dark").group("Appearance"),
        Command::new("Octara Light", "theme.light").group("Appearance"),
        Command::new("Terminal Adaptive", "theme.adaptive").group("Appearance"),
        Command::new("Toggle split or unified diff", "diff").group("Appearance"),
        Command::new("Toggle files sidebar", "sidebar").group("Appearance"),
        Command::new("Standard editing keys", "keys.standard").group("Composer"),
        Command::new("Emacs editing keys", "keys.emacs").group("Composer"),
        Command::new("Vim editing keys", "keys.vim").group("Composer"),
        Command::new("Jump to bottom", "bottom").group("Session").shortcut("End"),
        Command::new("Clear transcript", "clear").group("Session"),
        Command::new("Quit agent", "quit").group("Session").shortcut("Ctrl+C"),
    ];
    let commands = if custom.is_some() {
        let mut commands = commands;
        commands.push(Command::new("Theme file", "theme.file").group("Appearance"));
        commands
    } else {
        commands
    };
    #[cfg(all(feature = "pty", any(unix, windows)))]
    let (root, commands) = {
        let mut commands = commands;
        commands.push(Command::new("Toggle embedded terminal", "terminal").group("Workspace"));
        let root = root.on_command("terminal", move |write| {
            let open = write.get(show_terminal);
            write.set(show_terminal, !open);
        });
        (root, commands)
    };
    let root = command_palette(build, root, commands);
    console_overlay(build, root)
}

fn transcript(build: &mut BuildCx<'_>, conversation: Conversation, split_diff: Signal<bool>) -> El {
    let rows = build.derive_list(move |read| read.with(conversation.history, |history| history.iter().cloned().enumerate().collect()));
    let reasoning = build.signal(ThinkingSummary {
        elapsed: Duration::from_millis(4200),
        steps: vec!["Checked viewport sizing".into(), "Compared split and unified diffs".into(), "Prepared a width-aware change".into()],
    });
    vstack()
        .fill_width()
        .spacing(1)
        .child(markdown_view(build, showcase::WORKSPACE))
        .child(thinking_block(build, reasoning.read_only()))
        .child(tool_card(build, "Inspect workspace", ToolStatus::Succeeded, |_| text("Loaded the local demo fixture.")))
        .child(keyed(
            move |read| read.get(split_diff),
            |build, &split| {
                let layout = if split { DiffLayout::Split } else { DiffLayout::Unified };
                diff_view(build, DiffSource::Patch(PATCH.into()), DiffOptions { title: "layout.rs".into(), layout })
            },
        ))
        .child(each(rows, |build, _, turn| {
            if build.read(|read| read.with(turn, |turn| matches!(turn, Turn::User { .. }))) {
                panel(BorderStyle::LeftBar, None).child(text(move |read: &mut ReadCx<'_>| read.with(turn, turn_text))).child(
                    text(move |read: &mut ReadCx<'_>| {
                        read.with(turn, |turn| match turn {
                            Turn::User { attachments, .. } => {
                                attachments.iter().map(ComposerAttachment::label).collect::<Vec<_>>().join(" · ")
                            }
                            Turn::Reply(_) => String::new(),
                        })
                    })
                    .selectable(false),
                )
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
        Turn::User { text, .. } | Turn::Reply(text) => text.clone(),
    }
}

fn configure_composer(
    build: &mut BuildCx<'_>,
    editor: TextInput,
    conversation: Conversation,
    services: Services,
    state: Composer,
    draft: Signal<String>,
) -> TextInput {
    let composer = MarkdownComposer::bind(build, draft);
    let editor = editor.test_id("agent-composer").autofocus().placeholder("Message the local agent").on_key(move |write, event| {
        let cancel = event.key == Key::Char('c') && event.modifiers == Modifiers::CTRL;
        if cancel && write.get(conversation.streaming) {
            conversation.cancel(write, &services);
            return true;
        }
        if event.key != Key::Enter || !event.modifiers.is_empty() || write.get(conversation.streaming) {
            return false;
        }
        let (prompt, attachments) = state.take_submission(write);
        if !prompt.trim().is_empty() || !attachments.is_empty() {
            conversation.start(write, prompt, attachments, services.clone());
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
    panel(BorderStyle::None, None)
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

#[cfg(all(feature = "pty", any(unix, windows)))]
fn embedded_terminal(build: &mut BuildCx<'_>) -> El {
    let (terminal, status) = octara_tui_kit::terminal_pane_with_status(build, Default::default());
    vstack().fill().child(terminal.grow(1.0)).child(status_bar(text(move |read: &mut ReadCx<'_>| match read.get(status) {
        ProgramStatus::Idle => "Terminal idle",
        ProgramStatus::Working => "Terminal working",
        ProgramStatus::Done => "Terminal done",
        ProgramStatus::Blocked(_) => "Terminal blocked",
        ProgramStatus::Error => "Terminal error",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_host_tui::{Capabilities, testing::TestHarness};

    #[test]
    fn review_starts_with_inline_approval_and_a_steerable_draft() {
        let harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (80, 24), |build| agent(build, None, true)).unwrap();
        let screen = harness.snapshot().unwrap().plain_text();
        assert!(screen.contains("Apply the proposed change"));
        assert!(screen.contains("Steer"));
    }
}
