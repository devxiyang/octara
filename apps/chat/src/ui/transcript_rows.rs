//! Transcript row presentation and message actions.

use super::transcript::{MessageRow, PartKind, TranscriptBlock, TranscriptKey};
use super::*;

pub(super) fn transcript_row(
    b: &mut BuildCx<'_>,
    chat: Chat,
    (id, key): (MessageId, TranscriptKey),
    row: RowSignal<TranscriptBlock>,
    toasts: ToastQueue<String>,
) -> El {
    let user = b.read(|read| {
        read.try_with(row, |block| match block {
            TranscriptBlock::Text { user, .. } | TranscriptBlock::Part { user, .. } | TranscriptBlock::Actions { user, .. } => *user,
        })
        .unwrap_or(false)
    });
    let content = match key {
        TranscriptKey::Text(part, index) => {
            let id = if index == 0 { format!("text-{id}-{part}") } else { format!("text-{id}-{part}-{index}") };
            markdown_block(b, move |read| {
                read.try_with(row, |row| match row {
                    TranscriptBlock::Text { block, .. } => Some(block.clone()),
                    _ => None,
                })
                .flatten()
            })
            .test_id(id)
        }
        TranscriptKey::Part(part, kind) => {
            let message = b.row_signal(chat.messages, id);
            render_part(b, id, part, message, kind).test_id(format!("part-{id}-{part}"))
        }
        TranscriptKey::Actions => {
            let status = b.memo(move |read| {
                read.try_with(row, |row| match row {
                    TranscriptBlock::Actions { status, .. } => status.clone(),
                    _ => Status::Done,
                })
                .unwrap_or(Status::Done)
            });
            let actions = if user { row_actions(chat, id, toasts).into_view() } else { answer_actions(chat, id, status, toasts) };
            vstack()
                .test_id(format!("msg-{id}"))
                .semantic_role(SemanticRole::Container)
                .label(if user { "Your message" } else { "Assistant" })
                .select_none()
                .child(actions)
        }
    };
    let actions = key == TranscriptKey::Actions;
    vstack()
        .width(FULL)
        .max_width(800.0)
        .align_self(AlignItems::Center)
        .padding(octara::Edges::horizontal(spacing_steps(4.0)))
        .padding(octara::Edges::vertical(spacing_steps(1.0)))
        .child(
            vstack()
                .width(if user && !actions { fraction(0.82) } else { FULL })
                .align_self(if user { AlignItems::End } else { AlignItems::Stretch })
                .min_width(0.0)
                .style_with(move |_, p| {
                    if user && !actions {
                        p.background(ColorToken::Surface).corner_radius(RadiusToken::Large).padding(spacing_steps(3.0))
                    } else {
                        p
                    }
                })
                .child(content),
        )
}

fn row_actions(chat: Chat, id: MessageId, toasts: ToastQueue<String>) -> El {
    hstack()
        .distribute(octara::Distribute::End)
        .child(copy_message(chat, id, "Copy message", toasts))
        .child(icon_button(icons::PENCIL).label("Edit message").build().test_id(format!("edit-{id}")).on_tap(move |w| chat.edit(w, id)))
}

fn copy_message(chat: Chat, id: MessageId, label: &str, toasts: ToastQueue<String>) -> El {
    icon_button(icons::COPY).label(label).build().test_id(format!("copy-{id}")).on_tap(move |w| {
        if let Some(text) = w.with_row(chat.messages, &id, |m| m.map(Message::text)) {
            w.request_service(ServiceRequest::WriteClipboard { items: vec![ClipboardItem::Text(text)] }, move |w, outcome| {
                let message =
                    if outcome == ServiceOutcome::ClipboardWritten { "Copied to clipboard" } else { "Couldn’t copy to clipboard" };
                toasts.push(w, message.into(), ToastOptions::default());
            });
        }
    })
}

fn answer_actions(chat: Chat, id: MessageId, status: ReadSignal<Status>, toasts: ToastQueue<String>) -> View {
    keyed(
        move |r| match r.get(status) {
            Status::Streaming => "streaming",
            Status::Failed(_) => "failed",
            Status::Stopped => "stopped",
            Status::Done => "done",
        },
        move |_, state| {
            if *state == "streaming" {
                return hstack()
                    .align(octara::Align::Center)
                    .spacing(spacing_steps(2.0))
                    .test_id(format!("streaming-{id}"))
                    .child(spinner())
                    .child(text("Answering…").font(Font::Subheadline).foreground(ColorToken::LabelSecondary));
            }
            let mut actions = vstack().spacing(spacing_steps(1.0)).select_none();
            if *state == "failed" {
                actions = actions.child(
                    text(move |r: &mut ReadCx<'_>| match r.get(status) {
                        Status::Failed(reason) => reason,
                        _ => String::new(),
                    })
                    .foreground(ColorToken::Warning)
                    .semantic_role(SemanticRole::Status)
                    .test_id(format!("failure-{id}")),
                );
            }
            if *state == "stopped" {
                actions = actions
                    .child(text("Stopped").test_id(format!("stopped-{id}")).font(Font::Caption).foreground(ColorToken::LabelSecondary));
            }
            actions.child(
                hstack().spacing(spacing_steps(1.0)).child(copy_message(chat, id, "Copy answer", toasts)).child(
                    icon_button(icons::ARROWS_CLOCKWISE)
                        .label(if *state == "failed" { "Retry" } else { "Regenerate" })
                        .build()
                        .test_id(format!("regenerate-{id}"))
                        .disabled(move |r: &mut ReadCx<'_>| !chat.has_model(r))
                        .on_tap(move |w| chat.regenerate(w, id)),
                ),
            )
        },
    )
}

fn part_value<R>(r: &mut ReadCx<'_>, row: MessageRow, id: PartId, f: impl Fn(Option<&Part>) -> R) -> R {
    r.try_with(row, |m| f(m.parts.iter().find(|(part_id, _)| *part_id == id).map(|(_, part)| part))).unwrap_or_else(|| f(None))
}

fn render_part(b: &mut BuildCx<'_>, id: MessageId, part: PartId, message: MessageRow, kind: PartKind) -> El {
    match kind {
        PartKind::Reasoning => {
            let open = b.signal(false);
            disclosure(open)
                .id(format!("reasoning-{id}-{part}"))
                .header(text(move |r: &mut ReadCx<'_>| {
                    part_value(r, message, part, |p| match p {
                        Some(Part::Reasoning { started, ended: Some(end), .. }) => {
                            format!("Thought for {:.1}s", end.saturating_sub(*started).as_secs_f64())
                        }
                        _ => "Thinking…".into(),
                    })
                }))
                .content(move |b| {
                    let source = stream_text(b, move |r| {
                        part_value(r, message, part, |p| match p {
                            Some(Part::Reasoning { text, .. }) => text.clone(),
                            _ => String::new(),
                        })
                    });
                    markdown(b, source)
                        .test_id(format!("reasoning-text-{id}-{part}"))
                        .theme(|theme| theme.set_color(ColorToken::Label, theme.get(ColorToken::LabelSecondary)))
                })
                .build(b)
        }
        PartKind::Tool => {
            let open = b.signal(false);
            disclosure(open)
                .id(format!("tool-{id}-{part}"))
                .header(text(move |r: &mut ReadCx<'_>| {
                    part_value(r, message, part, |p| match p {
                        Some(Part::Tool(t)) => {
                            let status = match t.state {
                                ToolState::Streaming => "Receiving input",
                                ToolState::Running => "Running",
                                ToolState::Done => "Done",
                                ToolState::Failed(_) => "Failed",
                            };
                            format!("{} · {status}", t.name)
                        }
                        _ => String::new(),
                    })
                }))
                .content(move |b| {
                    vstack()
                        .padding(spacing_steps(2.0))
                        .spacing(spacing_steps(2.0))
                        .background(ColorToken::Surface)
                        .corner_radius(RadiusToken::Medium)
                        .child(
                            text(stream_text(b, move |r| {
                                part_value(r, message, part, |p| match p {
                                    Some(Part::Tool(t)) => t.input.clone(),
                                    _ => String::new(),
                                })
                            }))
                            .test_id(format!("tool-input-{id}-{part}")),
                        )
                        .child(
                            text(move |r: &mut ReadCx<'_>| {
                                part_value(r, message, part, |p| match p {
                                    Some(Part::Tool(t)) => match &t.state {
                                        ToolState::Failed(error) => error.clone(),
                                        _ => t.output.clone().unwrap_or_default(),
                                    },
                                    _ => String::new(),
                                })
                            })
                            .test_id(format!("tool-output-{id}-{part}")),
                        )
                })
                .build(b)
        }
        PartKind::File => text(move |r: &mut ReadCx<'_>| {
            part_value(r, message, part, |p| match p {
                Some(Part::File(file)) => file.name.clone(),
                _ => String::new(),
            })
        })
        .font(Font::Caption)
        .padding(6)
        .shape(Shape::Capsule)
        .background(ColorToken::Fill),
    }
}

/// The row owns the render buffer. Its authoritative text remains available while unmounted.
fn stream_text(b: &mut BuildCx<'_>, source: impl Fn(&mut ReadCx<'_>) -> String + 'static) -> TextBuffer {
    let value = b.memo(source);
    let initial = b.sample(value);
    let buffer = b.text_buffer(initial);
    b.watch(
        move |r| r.get(value),
        move |w, next, previous| {
            let Some(previous) = previous else { return };
            if let Some(suffix) = next.strip_prefix(previous) {
                w.append_text(buffer, suffix);
            } else {
                w.splice_text(buffer, TextBufferEdit::Splice { range: 0..previous.len(), insert: next.clone() });
            }
        },
    );
    buffer
}
