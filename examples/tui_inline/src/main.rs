use octara::prelude::*;
use octara_host_tui::{ScreenMode, TuiOptions};
use octara_markdown::{
    Completion, DocumentPrefetch, MarkdownComposer, MarkdownRendererKey, MarkdownTheme, ParseOptions, StreamingFilter, markdown_block,
};
use octara_tui_kit::{
    BorderStyle, Composer, ComposerOptions, PasteAttachmentPolicy, TuiTheme, composer, markdown_view, panel, terminal_markdown_renderer,
};
use octara_tui_kit::{ThemeSurfaceMode, TuiThemeKey};
use std::{io, sync::Arc, time::Duration};

const RESPONSE: &[&str] = &[
    "# Workspace summary\n\n",
    "The terminal host shares Octara’s **retained layout** ",
    "and routes editing through EditorSession.\n\n",
    "~~~rust\n",
    "fn frame() {\n",
    "    commit_completed_markdown();\n    paint_live_composer();\n}\n",
    "~~~\n\n",
    "> [!NOTE]\n> The prompt and response become one native scrollback turn.\n\n",
    "| 字段 | Value |\n| --- | --- |\n| 状态 | 保持对齐 |\n\n",
    "~~~diff\n@@ -1 +1 @@\n-fixed width\n+cell width\n~~~\n\n",
    "CJK and combining marks stay aligned: 終端, cafe\u{301}.\n\n",
    "Try resizing while a block is streaming, or use ",
    "[@README](https://github.com/octoii-works/octara) to explore the project.\n",
];

#[derive(Clone, Default, PartialEq)]
struct Tail {
    source: String,
    preview: Option<Rich>,
}

fn main() -> io::Result<()> {
    octara_host_tui::run(
        TuiOptions {
            screen: ScreenMode::SplitFooter { max_live_rows: 16, exit: Default::default() },
            target_fps: 120,
            ..TuiOptions::default()
        },
        agent,
    )
}

fn agent(build: &mut BuildCx<'_>) -> El {
    let env = build.env();
    let theme =
        build.memo(move |read| TuiTheme::for_scheme(read.get(env.color_scheme)).with_surface_mode(ThemeSurfaceMode::TerminalAdaptive));
    build.provide_env::<TuiThemeKey>(theme);
    let sink = build.env_key::<octara::tui::TuiScrollbackKey>().expect("inline scrollback");
    let value = build.signal(String::new());
    let tail = build.signal(Tail::default());
    let streaming = build.signal(false);
    let generation = build.signal(0_u64);
    let markdown = MarkdownComposer::bind(build, value);
    let state = Composer::new(build, value, PasteAttachmentPolicy::default());
    let profile = DocumentPrefetch::for_build(build, MarkdownTheme::compact(), ParseOptions::default());
    let (submit_sink, command_sink) = (sink.clone(), sink.clone());
    let editor =
        composer(build, state, ComposerOptions { streaming: Some(streaming.read_only()), ..Default::default() }, move |build, field| {
            let editor = field.autofocus().test_id("composer").placeholder("Message the demo agent").on_key(move |write, event| {
                let interrupt = event.key == Key::Char('c') && event.modifiers == Modifiers::CTRL;
                let escape = event.key == Key::Escape && event.modifiers.is_empty();
                if (interrupt || escape) && write.get(streaming) {
                    let next = write.get(generation) + 1;
                    write.set(generation, next);
                    write.set(streaming, false);
                    let remaining = write.get(tail).source;
                    if !remaining.is_empty() {
                        submit_sink.commit(document(remaining));
                    }
                    submit_sink.commit(history_card("Stopped", "Streaming cancelled"));
                    submit_sink.end_turn();
                    write.set(tail, Tail::default());
                    return true;
                }
                if interrupt && !write.with(value, String::is_empty) {
                    markdown.set_markdown(write, "");
                    return true;
                }
                if event.key != Key::Enter || (!matches!(event.modifiers, Modifiers::CTRL | Modifiers::META) && !event.modifiers.is_empty())
                {
                    return false;
                }
                let text = write.get(value);
                let attachments = write.get(state.attachments());
                if (text.trim().is_empty() && attachments.is_empty()) || write.get(streaming) {
                    return true;
                }
                let mut prompt = rich().span("You › ", Span { weight: Some(700), ..Span::default() }).text(text);
                for attachment in attachments {
                    prompt = prompt.text("\n").text(attachment.label());
                }
                if !submit_sink.begin_turn(prompt) {
                    return true;
                }
                state.take_submission(write);
                let token = write.get(generation) + 1;
                write.set(generation, token);
                write.set(streaming, true);
                start_stream(write, submit_sink.clone(), profile.clone(), tail, streaming, generation, token);
                true
            });
            markdown.editor_with_completion_menu(
                build,
                editor,
                |_, query| suggestions(query),
                move |write, completion| match completion.action_key() {
                    Some("help") => {
                        command_sink
                            .commit(history_card("Help", "Enter submits · Shift+Enter adds a line · Esc stops · Ctrl+G opens your editor"));
                    }
                    Some("quit") => write.close_window(write.window_id().expect("agent window")),
                    _ => {}
                },
                |_, item, selected| {
                    text(move |read: &mut ReadCx<'_>| read.with(item, |item| item.label.clone()))
                        .fill_width()
                        .height(1)
                        .padding_start(1)
                        .selectable(false)
                        .style_in_env(move |read, env, patch| {
                            let theme = TuiTheme::read(read, env);
                            if read.get(selected) { patch.background(theme.selection).underline(true) } else { patch }
                        })
                },
                octara_tui_kit::completion_menu(),
            )
        });

    sink.commit(history_card("Octara", "Local streaming demo  ·  @ files  ·  / commands"));
    vstack()
        .fill_width()
        .min_width(0)
        .child(show(
            move |read| read.with(tail, |tail| !tail.source.is_empty()),
            move |_| {
                vstack().min_height(0).max_height(9).scroll(Axis::Vertical).follow_tail().child(keyed(
                    move |read| read.with(tail, |tail| tail.preview.is_some()),
                    move |build, &plain| {
                        if plain {
                            text(move |read: &mut ReadCx<'_>| read.with(tail, |tail| tail.preview.clone().unwrap_or_default()))
                                .fill_width()
                                .min_width(0)
                        } else {
                            markdown_view(build, move |read: &mut ReadCx<'_>| read.with(tail, |tail| tail.source.clone()))
                        }
                    },
                ))
            },
        ))
        .child(show(
            move |read| read.get(streaming),
            |build| hstack().spacing(1).child(octara_tui_kit::spinner(build)).child(text("Streaming")),
        ))
        .child(editor.fill_width())
}

fn start_stream(
    write: &mut WriteCx<'_>,
    sink: octara::tui::ScrollbackCommit,
    profile: DocumentPrefetch,
    tail: Signal<Tail>,
    streaming: Signal<bool>,
    generation: Signal<u64>,
    token: u64,
) {
    write.spawn("local Markdown stream", move |task| async move {
        let mut store = profile.streaming_store(StreamingFilter::default());
        let mut pending = String::new();
        for chunk in RESPONSE {
            task.sleep(Duration::from_millis(75)).await;
            if task.write(|write| write.get(generation) != token).unwrap_or(true) {
                return;
            }
            pending.push_str(chunk);
            let (seam, preview) = store.update_preview(&pending);
            if seam > 0 {
                for block in store.completed_blocks() {
                    commit_block(&sink, block);
                }
                pending.drain(..seam);
            }
            task.write(|write| write.set_if_changed(tail, Tail { source: pending.clone(), preview }));
        }
        if !pending.is_empty() {
            if let Some(paragraph) = store.finish_paragraph(&pending) {
                assert!(sink.commit_paragraph(paragraph), "demo history queue filled");
            } else {
                let final_document = store.update(&pending, true);
                for index in 0..final_document.blocks().len() {
                    if let Some(block) = final_document.block(index) {
                        commit_block(&sink, block);
                    }
                }
            }
        }
        sink.commit(history_card("Tool complete", "Workspace summary generated from the local demo fixture"));
        sink.end_turn();
        task.write(|write| {
            write.set(tail, Tail::default());
            write.set(streaming, false);
        });
    });
}

fn commit_block(sink: &octara::tui::ScrollbackCommit, block: octara_markdown::CachedBlock) {
    let queued = if let Some(paragraph) = block.rich_paragraph() {
        sink.commit_paragraph(paragraph)
    } else {
        sink.commit(scoped(move |build| {
            #[allow(clippy::arc_with_non_send_sync)]
            let renderer = Arc::new(terminal_markdown_renderer());
            build.provide_env::<MarkdownRendererKey>(renderer);
            markdown_block(build, move |_| Some(block.clone()))
        }))
    };
    assert!(queued, "demo history queue filled");
}

fn document(markdown: String) -> View {
    scoped(move |build| markdown_view(build, markdown.clone()))
}

fn history_card(title: &'static str, message: &'static str) -> View {
    panel(BorderStyle::LeftBar, None).child(text(title).font_weight(Weight::Semibold)).child(text(message)).into_view()
}

fn suggestions(query: &octara_markdown::TriggerQuery) -> Vec<Completion> {
    let choices = match query.trigger {
        '@' => [Completion::new("README.md", "octara-file://README.md"), Completion::new("Cargo.toml", "octara-file://Cargo.toml")],
        '/' => [Completion::action("/help", "help"), Completion::action("/quit", "quit")],
        _ => return Vec::new(),
    };
    choices.into_iter().filter(|item| item.label.trim_start_matches('/').starts_with(&query.query)).collect()
}
