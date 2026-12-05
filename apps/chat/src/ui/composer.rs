//! Conversation editor and queued messages.

use super::*;

#[ui]
pub(super) fn composer(b: &mut BuildCx<'_>, chat: Chat, no_models: bool) -> El {
    let composer = MarkdownComposer::bind(b, chat.draft);
    let input = editor_style(textarea())
        .test_id("composer")
        .label("Message")
        .placeholder("Ask anything…")
        .width(FULL)
        .font(Font::Body)
        .rows(1, 8)
        .submit_on_enter()
        .on_submit(move |w| chat.send(w))
        .on_key(move |w, key| {
            if key.key != Key::Escape || w.get(chat.editing).is_none() {
                return false;
            }
            chat.cancel_edit(w);
            true
        });
    let input = composer.editor_with_completion(
        b,
        input,
        |_, query| chat_completions(query),
        move |w, completion| match completion.action_key() {
            Some("transit") => {
                w.set(chat.draft, rich::TRANSIT_PROMPT.into());
                w.focus("composer");
            }
            Some("attach") => attach_files(chat, w),
            _ => {}
        },
    );
    let area = vstack()
        .fill_width()
        .max_width(800)
        .align_self(AlignItems::Center)
        .fixed()
        .padding(octara::Edges::horizontal(spacing_steps(4.0)))
        .padding(octara::Edges::bottom(spacing_steps(4.0)))
        .spacing(spacing_steps(2.0));
    let panel = vstack()
        .spacing(spacing_steps(2.0))
        .padding(spacing_steps(3.0))
        .corner_radius(RadiusToken::Panel)
        .border(1)
        .border_color(ColorToken::Border)
        .background(ColorToken::Canvas);
    area.test_id("composer-area").on_file_drop(move |w, files| chat.attach_dropped(w, files)).child((
        keyed(move |r| chat.active_thread(r).unwrap_or(0), move |b, thread| queued_messages(b, chat, *thread)),
        show(
            move |r| !chat.has_model(r),
            move |_| {
                text(if no_models { "No models available. Your draft is kept." } else { "Choose a model to send. Your draft is kept." })
                    .test_id("model-status")
                    .semantic_role(SemanticRole::Status)
                    .font(octara::Font::Caption)
                    .foreground(ColorToken::LabelSecondary)
            },
        ),
        panel.child((
            show(move |r| r.get(chat.editing).is_some(), move |_| edit_banner(chat)),
            show(move |r| r.len(chat.files) > 0, move |_| attachments(chat)),
            input,
            composer_toolbar(chat),
        )),
    ))
}

#[ui]
fn queued_messages(b: &mut BuildCx<'_>, chat: Chat, thread: ThreadId) -> El {
    let queue = chat.queue.read_only().filter(b, move |q| q.thread == thread);
    vstack()
        .spacing(spacing_steps(2.0))
        .max_height(168)
        .overflow_y(Overflow::Scroll)
        .child(each(queue, move |b, id, q| queued_row(b, chat, *id, q)))
}

#[ui]
fn edit_banner(chat: Chat) -> El {
    hstack().align(octara::Align::Center).child((
        text("Editing message").grow(1.0).font(octara::Font::Subheadline),
        button("Cancel edit")
            .control_size(octara_kit::ControlSize::Small)
            .ghost()
            .build()
            .test_id("cancel-edit")
            .on_tap(move |w| chat.cancel_edit(w)),
    ))
}

#[ui]
fn attachments(chat: Chat) -> El {
    hstack().spacing(spacing_steps(1.0)).wrap(FlexWrap::Wrap).child(each(chat.files, move |b, id, file| {
        let id = *id;
        let name = b.read(|r| r.with(file, |file| file.name.clone()));
        hstack()
            .spacing(4)
            .align(Align::Center)
            .shape(Shape::Capsule)
            .padding(Edges::left(8))
            .background(ColorToken::Fill)
            .child(text(name.clone()).font(Font::Caption))
            .child(
                icon_button(icons::X)
                    .label(format!("Remove {name}"))
                    .test_id(format!("remove-file-{id}"))
                    .on_tap(move |w| chat.detach(w, id)),
            )
            .test_id(format!("file-{id}"))
    }))
}

#[ui]
fn composer_toolbar(chat: Chat) -> El {
    hstack().align(octara::Align::Center).spacing(spacing_steps(2.0)).child((
        icon_button(icons::PAPERCLIP)
            .label("Attach files")
            .build()
            .test_id("attach")
            .tooltip("Choose files or drop them on the composer. File contents stay on this device.")
            .on_tap(move |w| attach_files(chat, w)),
        text("@ mentions · / commands · Enter to send").font(octara::Font::Caption).foreground(ColorToken::LabelSecondary),
        spacer().grow(1.0),
        show(
            move |r| chat.active_thread(r).is_some_and(|id| chat.is_answering(r, id)),
            move |_| {
                icon_button(icons::SQUARE).label("Stop").build().test_id("stop").on_tap(move |w| {
                    if let Some(thread) = w.get(chat.current) {
                        chat.stop(w, thread);
                    }
                })
            },
        ),
        icon_button(icons::ARROW_UP)
            .label("Send")
            .build()
            .test_id("send")
            .background(ColorToken::Accent)
            .foreground(ColorToken::OnAccent)
            .hover(|s| s.background(ColorToken::AccentHover).foreground(ColorToken::OnAccent))
            .shape(Shape::Capsule)
            .disabled(move |r: &mut ReadCx<'_>| !chat.can_send(r))
            .on_tap(move |w| chat.send(w)),
    ))
}

fn chat_completions(query: &TriggerQuery) -> Vec<Completion> {
    let needle = query.query.to_lowercase();
    let matches = |label: &str| label.to_lowercase().starts_with(&needle);
    match query.trigger {
        '@' => [("Mira", "user://mira"), ("Rowan", "user://rowan")]
            .into_iter()
            .filter(|(name, _)| matches(name))
            .map(|(name, url)| Completion::new(format!("@{name}"), url))
            .collect(),
        '/' => [("transit", "/transit · Draft the exoplanet question"), ("attach", "/attach · Choose files")]
            .into_iter()
            .filter(|(command, _)| matches(command))
            .map(|(key, label)| Completion::action(label, key))
            .collect(),
        _ => Vec::new(),
    }
}

fn attach_files(chat: Chat, w: &mut WriteCx<'_>) {
    w.call_module(
        octara_modules::picker::PickFiles { title: Some("Attach".into()), multiple: true, ..Default::default() },
        move |w, result| {
            if let Ok(files) = result {
                for file in files {
                    chat.attach_file(w, file.name, file.path);
                }
            }
        },
    );
}

fn queued_row(b: &mut BuildCx<'_>, chat: Chat, id: u64, queued: RowSignal<Queued>) -> El {
    let choices = chat.model_choices(b);
    let model =
        b.memo(move |r| r.try_with(queued, |q| choices.iter().find(|(id, _)| *id == q.model_id).map(|(_, name)| name.clone())).flatten());
    hstack()
        .test_id(format!("queued-{id}"))
        .align(octara::Align::Center)
        .spacing(spacing_steps(2.0))
        .padding(spacing_steps(2.0))
        .background(ColorToken::Surface)
        .corner_radius(RadiusToken::Medium)
        .child(
            vstack()
                .grow(1.0)
                .min_width(0.0)
                .child(
                    text(move |r: &mut ReadCx<'_>| format!("Queued · {}", r.get(model).as_deref().unwrap_or("Model unavailable")))
                        .test_id(format!("queued-model-{id}"))
                        .font(Font::Caption)
                        .foreground(ColorToken::LabelSecondary)
                        .line_limit(1),
                )
                .child(text(move |r: &mut ReadCx<'_>| r.try_with(queued, |q| q.text.clone()).unwrap_or_default()).line_limit(1)),
        )
        .child(
            icon_button(icons::ARROW_UP)
                .label("Send now")
                .build()
                .test_id(format!("send-now-{id}"))
                .disabled(move |r: &mut ReadCx<'_>| r.get(model).is_none())
                .on_tap(move |w| chat.send_now(w, id)),
        )
        .child(
            icon_button(icons::PENCIL)
                .label("Edit queued message")
                .build()
                .test_id(format!("edit-queued-{id}"))
                .on_tap(move |w| chat.edit_queued(w, id)),
        )
        .child(
            icon_button(icons::X)
                .label("Remove queued message")
                .build()
                .test_id(format!("unqueue-{id}"))
                .on_tap(move |w| chat.unqueue(w, id)),
        )
}
