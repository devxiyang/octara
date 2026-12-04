use octara::prelude::*;
use octara_host_tui::{TuiOptions, UnitScale};
use octara_markdown::{
    Completion, DocumentPrefetch, MarkdownComposer, MarkdownConfig, MarkdownTheme, ParseOptions, StreamingFilter, markdown_with,
    terminal_history,
};
use octara_tui_kit::text_area;
use std::{io, time::Duration};

const RESPONSE: &[&str] = &[
    "### Workspace summary\n\n",
    "The terminal host shares Octara’s **retained layout** ",
    "and routes editing through EditorSession.\n\n",
    "~~~text\n",
    "stream → completed Markdown → native scrollback\n",
    "       → active block + composer → live viewport\n",
    "~~~\n\n",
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
            units: UnitScale::LogicalPx,
            screen: octara_host_tui::ScreenMode::SplitFooter { max_live_rows: 16, exit: Default::default() },
            target_fps: 120,
            reduce_motion: true,
            ..TuiOptions::default()
        },
        agent,
    )
}

fn agent(build: &mut BuildCx<'_>) -> El {
    let sink = build.env_key::<octara::tui::TuiScrollbackKey>().expect("inline scrollback");
    let value = build.signal(String::new());
    let tail = build.signal(Tail::default());
    let streaming = build.signal(false);
    let generation = build.signal(0_u64);
    let composer = MarkdownComposer::bind(build, value);
    let profile = DocumentPrefetch::for_build(build, MarkdownTheme::compact(), ParseOptions::default());
    let (submit_sink, command_sink) = (sink.clone(), sink.clone());
    let editor =
        text_area(value).rows(2, 4).autofocus().test_id("composer").placeholder("Message the demo agent").on_key(move |write, event| {
            if event.key == Key::Char('c') && event.modifiers == Modifiers::CTRL {
                if write.get(streaming) {
                    let next = write.get(generation) + 1;
                    write.set(generation, next);
                    write.set(streaming, false);
                    let remaining = write.get(tail).source;
                    if !remaining.is_empty() {
                        submit_sink.commit(document(remaining));
                    }
                    submit_sink.commit(tool_card("Stopped", "Streaming cancelled"));
                    write.set(tail, Tail::default());
                    return true;
                }
                if !write.with(value, String::is_empty) {
                    composer.set_markdown(write, "");
                    return true;
                }
                return false;
            }
            if event.key != Key::Enter || (!matches!(event.modifiers, Modifiers::CTRL | Modifiers::META) && !event.modifiers.is_empty()) {
                return false;
            }
            let prompt = write.get(value);
            if prompt.trim().is_empty() || write.get(streaming) {
                return true;
            }
            composer.set_markdown(write, "");
            submit_sink.commit(vstack().child(text("You").font_weight(700)).child(text(prompt)));
            let token = write.get(generation) + 1;
            write.set(generation, token);
            write.set(streaming, true);
            start_stream(write, submit_sink.clone(), profile.clone(), tail, streaming, generation, token);
            true
        });
    let editor = composer.editor_with_completion(
        build,
        editor,
        |_, query| suggestions(query),
        move |write, completion| match completion.action_key() {
            Some("help") => {
                command_sink.commit(tool_card("Help", "Enter submits · Shift+Enter or Ctrl+J adds a line · Ctrl+C cancels"));
            }
            Some("quit") => write.close_window(write.window_id().expect("agent window")),
            _ => {}
        },
    );

    sink.commit(tool_card("Octara", "Local streaming demo  ·  @ files  ·  / commands"));
    vstack()
        .fill_width()
        .min_width(0)
        .child(show(
            move |read| read.with(tail, |tail| !tail.source.is_empty()),
            move |_| {
                vstack().min_height(0).max_height(144).scroll(Axis::Vertical).follow_tail().child(keyed(
                    move |read| read.with(tail, |tail| tail.preview.is_some()),
                    move |build, &plain| {
                        if plain {
                            text(move |read: &mut ReadCx<'_>| read.with(tail, |tail| tail.preview.clone().unwrap_or_default()))
                                .fill_width()
                                .min_width(0)
                        } else {
                            markdown_with(
                                build,
                                move |read: &mut ReadCx<'_>| read.with(tail, |tail| tail.source.clone()),
                                MarkdownConfig::compact(),
                            )
                        }
                    },
                ))
            },
        ))
        .child(show(
            move |read| read.get(streaming),
            |build| hstack().spacing(8).child(octara_tui_kit::spinner(build)).child(text("Streaming")),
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
        sink.commit(tool_card("Tool complete", "Workspace summary generated from the local demo fixture"));
        task.write(|write| {
            write.set(tail, Tail::default());
            write.set(streaming, false);
        });
    });
}

fn commit_block(sink: &octara::tui::ScrollbackCommit, block: octara_markdown::CachedBlock) {
    let queued =
        if let Some(paragraph) = block.rich_paragraph() { sink.commit_paragraph(paragraph) } else { sink.commit(terminal_history(block)) };
    assert!(queued, "demo history queue filled");
}

fn document(markdown: String) -> View {
    scoped(move |build| markdown_with(build, markdown.clone(), MarkdownConfig::compact()))
}

fn tool_card(title: &'static str, message: &'static str) -> El {
    vstack()
        .fill_width()
        .padding(Edges::xy(8, 0))
        .background(ColorToken::Fill)
        .child(text(title).font_weight(700))
        .child(text(message).foreground(ColorToken::LabelSecondary))
}

fn suggestions(query: &octara_markdown::TriggerQuery) -> Vec<Completion> {
    let choices = match query.trigger {
        '@' => [Completion::new("README.md", "octara-file://README.md"), Completion::new("Cargo.toml", "octara-file://Cargo.toml")],
        '/' => [Completion::action("/help", "help"), Completion::action("/quit", "quit")],
        _ => return Vec::new(),
    };
    choices.into_iter().filter(|item| item.label.trim_start_matches('/').starts_with(&query.query)).collect()
}
