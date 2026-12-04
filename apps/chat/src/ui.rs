//! Conversation navigation, virtual transcript, composer and nested panels.

use crate::chat::{Chat, Options, Queued};
use crate::model::{Author, Message, MessageId, Part, PartId, Status, Thread, ThreadId, ToolState};
use crate::rich;
use octara::prelude::*;
use octara_kit::icons;
use octara_kit::theme::parts::{editor_style, focus_outline};
use octara_kit::{Choice, ContextMenuState, DialogState, MenuState, close_button};
use octara_kit::{
    ToastOptions, ToastQueue, alert_dialog, button, dialog, disclosure, icon_button, list, list_header, spinner, splitter, text_field,
    toast_viewport,
};
use octara_markdown::{
    CachedBlock, CachedDocument, Completion, DocumentPrefetch, MarkdownComposer, MarkdownTheme, ParseOptions, StreamingDocumentStore,
    StreamingFilter, TriggerQuery, markdown, markdown_block,
};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

mod settings_panel;
use settings_panel::{model_picker, settings_dialog};

const FULL: Length = fraction(1.0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Conversation,
    Conversations,
}

pub fn root(b: &mut BuildCx<'_>, options: Options) -> View {
    let chat = Chat::new(b, options);
    view(b, chat)
}

/// Builds the product UI in the same owner as its controller.
#[ui]
pub fn view(b: &mut BuildCx<'_>, chat: Chat) -> View {
    let streams: TranscriptStreams = b.window_resource();
    b.watch(move |read| read.get(chat.answering), move |_, active, _| streams.0.borrow_mut().retain(|thread, _| active.contains(thread)));
    let width = b.signal(260.0_f32);
    let nav = b.navigator(Page::Conversation);
    let toasts = ToastQueue::new(b);
    let size_class = b.env().size_class;
    let compact = b.memo(move |r| r.get(size_class) == SizeClass::Compact);
    let nav_model = b.binding(
        move |r| r.get(compact) && nav.current(r) == Page::Conversations,
        move |w, open| {
            if open {
                if w.read(|r| nav.current(r)) == Page::Conversation {
                    nav.push(w, Page::Conversations);
                }
            } else {
                nav.pop_to_root(w);
            }
        },
    );
    chat_commands(b);
    hstack()
        .test_id("panes")
        .fill()
        .background(ColorToken::Canvas)
        .on_command("chat.new", move |w| {
            chat.new_chat(w);
            if nav.pop_to_root(w) {
                w.request_command_after_commit("chat.focus_composer");
            }
        })
        .on_command("chat.stop", move |w| {
            if let Some(thread) = w.get(chat.current) {
                chat.stop(w, thread);
            }
        })
        .on_command("chat.focus_composer", move |w| {
            if nav.pop_to_root(w) {
                w.request_command_after_commit("chat.focus_composer");
            } else {
                w.focus("composer");
            }
        })
        .child((
            show(move |r| !r.get(compact), move |b| desktop_sidebar(b, chat, nav, width)),
            conversation(b, chat, nav_model, compact, toasts),
            compact_sidebar(chat, nav, nav_model),
        ))
        .into_view()
}

#[ui]
fn desktop_sidebar(b: &mut BuildCx<'_>, chat: Chat, nav: Navigator<Page>, width: Signal<f32>) -> (El, El) {
    let pane_width = b.binding(move |r| r.get(width), move |w, next: f32| w.set(width, next.clamp(180.0, 420.0)));
    (
        sidebar(b, chat, nav).fill_height().fixed().style_with(move |r, p| p.width(r.get(width))),
        splitter(pane_width).test_id("panes-divider").build(b),
    )
}

#[ui]
fn compact_sidebar(chat: Chat, nav: Navigator<Page>, open: Binding<bool>) -> View {
    dialog(DialogState::controlled(open))
        .test_id("chat-listing")
        .title("Conversations")
        .content(move |b| {
            let viewport = b.viewport();
            sidebar(b, chat, nav)
                .on_command("navigation.back", move |w| {
                    nav.pop(w);
                })
                .style_with(move |r, p| p.height((r.get(viewport).unobscured_size().height - 128.0).max(120.0)))
        })
        .into_view()
}

fn chat_commands(b: &mut BuildCx<'_>) {
    b.menus(|_| {
        vec![
            Menu { name: "File".into(), items: vec![menu_action("New Chat", "chat.new", "mod+n")] },
            Menu {
                name: "Chat".into(),
                items: vec![
                    menu_action("Focus Composer", "chat.focus_composer", "mod+l"),
                    menu_action("Stop Answering", "chat.stop", "mod+."),
                ],
            },
        ]
    });
    b.on_chord("mod+n".parse().unwrap(), |w| w.request_command("chat.new"));
    b.on_chord("mod+l".parse().unwrap(), |w| w.request_command("chat.focus_composer"));
    b.on_chord("mod+.".parse().unwrap(), |w| w.request_command("chat.stop"));
}

fn menu_action(label: &str, id: &str, shortcut: &str) -> MenuItem {
    MenuItem::Action { id: id.into(), label: label.into(), enabled: true, checked: None, shortcut: Some(shortcut.into()) }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Age {
    Today,
    Yesterday,
    Week,
    Older,
}

impl fmt::Display for Age {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Week => "Previous 7 Days",
            Self::Older => "Older",
        })
    }
}

fn age(updated: u64, now: u64) -> Age {
    const DAY: u64 = 86_400;
    match (now / DAY).saturating_sub(updated / DAY) {
        0 => Age::Today,
        1 => Age::Yesterday,
        2..=7 => Age::Week,
        _ => Age::Older,
    }
}

type Threads = ReadList<FlatKey<Age, ThreadId>, FlatItem<Age, Thread>>;

fn sidebar(b: &mut BuildCx<'_>, chat: Chat, nav: Navigator<Page>) -> El {
    let now = chat.now(b);
    let sorted = chat.threads.read_only().sort_by(b, |t| Reverse((t.updated, t.id)));
    let threads = sorted.group_by(b, move |t| age(t.updated, now)).flatten();
    let requested_focus = b.signal(None);
    let scroll = b.signal(Vec2::default());
    b.watch(
        move |r| {
            let rename = r.get(chat.renaming);
            let target = r.get(requested_focus).map(|id| (id, r.get(scroll)));
            (rename, target)
        },
        move |w, (rename, target), _| match (rename, target) {
            (Some(id), _) => w.focus(&format!("rename-{id}")),
            // Revealing a virtual row can take another cycle. The scroll offset updates
            // after projection, so this retries once the row has had a chance to mount.
            (None, Some((id, _))) => w.focus(&format!("thread-{id}")),
            (None, None) => {}
        },
    );
    vstack()
        .test_id("sidebar")
        .background(ColorToken::Surface)
        .child(
            hstack()
                .align(octara::Align::Center)
                .spacing(spacing_steps(3.0))
                .height(72.0)
                .shrink(0.0)
                .padding(octara::Edges::horizontal(spacing_steps(5.0)))
                .child(brand(32.0))
                .child(text("octara").font(Font::Title2).font_weight(600)),
        )
        .child(
            vstack().padding(octara::Edges::horizontal(spacing_steps(3.0))).padding(octara::Edges::bottom(spacing_steps(4.0))).child(
                button("New conversation")
                    .control_size(octara_kit::ControlSize::Large)
                    .build()
                    .test_id("new-chat")
                    .label("New chat")
                    .height(40.0)
                    .shrink(0.0)
                    .background(ColorToken::Canvas)
                    .on_tap(|w| w.request_command("chat.new")),
            ),
        )
        .child(
            text("Your conversations")
                .font(Font::Caption)
                .foreground(ColorToken::LabelSecondary)
                .padding(octara::Edges::horizontal(spacing_steps(5.0)))
                .padding(octara::Edges::bottom(spacing_steps(2.0))),
        )
        .child(
            list()
                .test_id("threads")
                .label("Conversations")
                .grow(1.0)
                .min_height(0.0)
                .padding(octara::Edges::horizontal(spacing_steps(2.0)))
                .overflow_y(Overflow::Scroll)
                .observe_scroll(scroll)
                .child(virtual_each(
                    threads,
                    VirtualOptions { estimated_row_height: 36.0, ..VirtualOptions::default() },
                    move |b, key, _| match *key {
                        FlatKey::Header(age) => list_header(age.to_string()).build(b).test_id(format!("age-{age:?}")),
                        FlatKey::Item(id) => thread_row(b, chat, nav, id, threads, requested_focus),
                    },
                )),
        )
        .child(
            hstack()
                .align(octara::Align::Center)
                .spacing(spacing_steps(3.0))
                .padding(spacing_steps(4.0))
                .shrink(0.0)
                .child(icon(icons::HARD_DRIVE.into()).size(spacing_steps(4.0)).a11y_hidden())
                .child(
                    text(if chat.has_store(b) { "History saved on this device" } else { "History kept for this session" })
                        .font(Font::Caption)
                        .foreground(ColorToken::LabelSecondary),
                ),
        )
}

fn brand(size: f32) -> El {
    hstack()
        .size(size)
        .shrink(0.0)
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .corner_radius(RadiusToken::Large)
        .background(ColorToken::Accent)
        .child(icon(icons::SPARKLE.into()).size(spacing_steps(4.0)).foreground(ColorToken::OnAccent))
        .a11y_hidden()
}

fn thread_menu_action(id: &str, label: &str) -> MenuItem {
    MenuItem::Action { id: id.to_owned(), label: label.to_owned(), enabled: true, checked: None, shortcut: None }
}

fn thread_row(
    b: &mut BuildCx<'_>,
    chat: Chat,
    nav: Navigator<Page>,
    id: ThreadId,
    threads: Threads,
    requested_focus: Signal<Option<ThreadId>>,
) -> El {
    let open = b.signal(false);
    let rename_command = format!("chat.thread.rename.{id}");
    let delete_command = format!("chat.thread.delete.{id}");
    let menu = MenuState::new(b, open, {
        let rename = rename_command.clone();
        let delete = delete_command.clone();
        move |_| Menu {
            name: "Conversation".into(),
            items: vec![thread_menu_action(&rename, "Rename"), thread_menu_action(&delete, "Delete…")],
        }
    });
    let context_menu = ContextMenuState::new(b, menu);
    let menu_group = LayerGroupId::new();
    let confirm = b.signal(false);
    let thread = b.row_signal(chat.threads, id);
    let title = b.memo(move |r| r.try_with(thread, |thread| thread.title.clone()).unwrap_or_default());
    hstack()
        .layer_group(menu_group)
        .spacing(spacing_steps(1.0))
        .align(octara::Align::Center)
        .min_width(0.0)
        .min_height(34.0)
        .child(keyed(
            move |r| r.get(chat.renaming) == Some(id),
            move |b, editing| {
                if *editing {
                    let initial = b.sample(title);
                    let draft = b.signal(initial);
                    text_field(draft.into())
                        .build()
                        .test_id(format!("rename-{id}"))
                        .label("Conversation name")
                        .submit_on_enter()
                        .grow(1.0)
                        .min_width(0.0)
                        .on_submit(move |w| {
                            let title = w.get(draft);
                            chat.rename(w, id, &title);
                        })
                        .on_blur(move |w| {
                            if w.get(chat.renaming) == Some(id) {
                                let title = w.get(draft);
                                chat.rename(w, id, &title);
                            }
                        })
                        .on_key(move |w, key| {
                            if key.key != Key::Escape {
                                return false;
                            }
                            w.set(chat.renaming, None);
                            true
                        })
                        .into_view()
                } else {
                    let trigger = button(title)
                        .ghost()
                        .build()
                        .test_id(format!("thread-{id}"))
                        .selected(move |r: &mut ReadCx<'_>| chat.active_thread(r) == Some(id))
                        .distribute(octara::Distribute::Start)
                        .grow(1.0)
                        .min_width(0.0)
                        .height(34.0)
                        .line_limit(1)
                        .overflow_x(Overflow::Hidden)
                        .style_with(move |r, p| if chat.active_thread(r) == Some(id) { p.background(ColorToken::Canvas) } else { p })
                        .on_focus(move |w| {
                            if w.get(requested_focus) == Some(id) {
                                w.set(requested_focus, None);
                            }
                        })
                        .on_tap(move |w| {
                            chat.open(w, id);
                            nav.pop_to_root(w);
                            w.request_command_after_commit("chat.focus_composer");
                        })
                        .on_key(move |w, key| {
                            if !key.modifiers.is_empty() {
                                return false;
                            }
                            let mut threads = w.keys(threads).into_iter().filter_map(|key| match key {
                                FlatKey::Item(id) => Some(id),
                                FlatKey::Header(_) => None,
                            });
                            let next = match key.key {
                                Key::Home => threads.next(),
                                Key::End => threads.next_back(),
                                Key::Up => threads.rev().skip_while(|next| *next != id).nth(1),
                                Key::Down => threads.skip_while(|next| *next != id).nth(1),
                                _ => return false,
                            };
                            let Some(next) = next else { return false };
                            w.reveal_row("threads", FlatKey::<Age, _>::Item(next));
                            if next == id {
                                w.focus(&format!("thread-{id}"));
                            } else {
                                w.set(requested_focus, Some(next));
                            }
                            true
                        });
                    octara_kit::context_menu(context_menu)
                        .test_id(format!("thread-{id}"))
                        .placement(Placement::BELOW.fit(true))
                        .trigger(
                            trigger
                                .on_command(rename_command.clone(), move |w| w.set(chat.renaming, Some(id)))
                                .on_command(delete_command.clone(), move |w| w.set(confirm, true)),
                        )
                        .into_view()
                }
            },
        ))
        .child(show(move |r| chat.is_answering(r, id), |_| spinner()))
        .child(
            icon_button(icons::DOTS_THREE)
                .label("Conversation actions")
                .build()
                .test_id(format!("thread-menu-{id}"))
                .layer_group(menu_group)
                .expanded(open)
                .on_tap(move |w| {
                    let next = !w.get(open);
                    menu.set_open(w, next);
                }),
        )
        .child(
            alert_dialog(DialogState::controlled(confirm.into()))
                .test_id(format!("delete-thread-{id}"))
                .title("Delete conversation?")
                .description("The conversation and its messages will be deleted.")
                .content(move |_| {
                    vstack().spacing(spacing_steps(2.0)).child(text(title)).child(
                        hstack()
                            .spacing(spacing_steps(2.0))
                            .distribute(octara::Distribute::End)
                            .child(close_button(button("Cancel").build().autofocus()))
                            .child(close_button(
                                button("Delete")
                                    .destructive()
                                    .build()
                                    .test_id(format!("confirm-delete-{id}"))
                                    .on_tap(move |w| chat.delete(w, id)),
                            )),
                    )
                }),
        )
}

#[ui]
fn conversation(b: &mut BuildCx<'_>, chat: Chat, listing: Binding<bool>, compact: ReadSignal<bool>, toasts: ToastQueue<String>) -> El {
    let settings_open = b.signal(false);
    let choices = chat.model_choices(b);
    let no_models = choices.is_empty();
    let choices = b.list_from(choices.into_iter().map(|(id, label)| (id, Choice::new(label)))).read_only();
    vstack().test_id("conversation").fill_height().grow(1.0).basis(0).min_width(0).child((
        conversation_header(chat, listing, compact, settings_open, choices, no_models),
        hstack().relative().grow(1.0).basis(0).min_height(0).min_width(0).child((
            keyed(move |r| chat.active_thread(r).unwrap_or(0), move |b, thread| transcript(b, chat, *thread, compact, toasts)),
            toast_viewport(toasts).test_id("chat-toasts").top(spacing_steps(4.0)).bottom(Length::Auto),
        )),
        composer(b, chat, no_models),
        settings_dialog(chat, settings_open, choices),
    ))
}

#[ui]
fn conversation_header(
    chat: Chat,
    listing: Binding<bool>,
    compact: ReadSignal<bool>,
    settings_open: Signal<bool>,
    choices: ReadList<String, Choice>,
    no_models: bool,
) -> El {
    hstack()
        .test_id("conversation-header")
        .align(octara::Align::Center)
        .spacing(spacing_steps(2.0))
        .height(64)
        .fixed()
        .padding(octara::Edges::horizontal(spacing_steps(4.0)))
        .child((
            show(
                move |r| r.get(compact),
                move |_| {
                    icon_button(icons::LIST).label("Conversations").build().test_id("conversations").on_tap(move |w| w.set(listing, true))
                },
            ),
            text(move |r: &mut ReadCx<'_>| {
                chat.active_thread(r)
                    .and_then(|id| r.with_row(chat.threads, &id, |t| t.map(|t| t.title.clone())))
                    .unwrap_or_else(|| "New chat".into())
            })
            .test_id("title")
            .role(Role::Heading)
            .level(1)
            .line_limit(1)
            .font_weight(500)
            .font(octara::Font::Subheadline)
            .grow(1.0)
            .min_width(0),
            model_picker(chat, compact, choices, no_models),
            icon_button(icons::GEAR).label("Settings").build().test_id("settings-open").on_tap(move |w| w.set(settings_open, true)),
        ))
}

fn transcript(b: &mut BuildCx<'_>, chat: Chat, thread: ThreadId, compact: ReadSignal<bool>, toasts: ToastQueue<String>) -> El {
    let lightbox = rich::transcript(b, compact);
    let messages = chat.messages.read_only().filter(b, move |m| m.thread == thread);
    let theme = if b.sample(compact) { MarkdownTheme::compact() } else { MarkdownTheme::chat() };
    let loader = DocumentPrefetch::for_build(b, theme, ParseOptions::default());
    let streams: TranscriptStreams = b.window_resource();
    let prepared = prepare_transcript(b, messages, &loader);
    vstack()
        .size(FULL)
        .min_height(0.0)
        .min_width(0.0)
        .child(keyed(
            move |read| read.with(prepared, Option::is_some),
            move |b, &ready| {
                if !ready {
                    return vstack()
                        .grow(1.0)
                        .align(octara::Align::Center)
                        .distribute(octara::Distribute::Center)
                        .child(text("Preparing transcript…").role(Role::Status));
                }
                let documents = b.sample(prepared).expect("prepared transcript");
                let streams = streams.clone();
                let loader = loader.clone();
                let blocks = messages.flat_map(b, move |message| {
                    let mut streams = streams.0.borrow_mut();
                    let mut active = streams.remove(&thread);
                    let rows = transcript_blocks(message, &loader, &mut documents.borrow_mut(), &mut active);
                    if let Some(active) = active {
                        streams.insert(thread, active);
                    }
                    rows
                });
                transcript_port(b, chat, messages, blocks, compact, toasts)
            },
        ))
        .child(lightbox)
}

type PreparedDocuments = HashMap<(MessageId, PartId), CachedDocument>;
type SharedDocuments = Rc<RefCell<PreparedDocuments>>;

#[derive(Clone, Default)]
struct TranscriptStreams(Rc<RefCell<HashMap<ThreadId, ActiveTranscriptPart>>>);

fn prepare_transcript(
    b: &mut BuildCx<'_>,
    messages: ReadList<MessageId, Message>,
    loader: &DocumentPrefetch,
) -> ReadSignal<Option<SharedDocuments>> {
    #[cfg(not(target_family = "wasm"))]
    if b.has_platform_background_workers() {
        let (mut documents, pending) = b.read(|read| {
            let mut documents = PreparedDocuments::new();
            let mut pending = Vec::new();
            for id in read.keys(messages) {
                read.with_row(messages, &id, |message| {
                    let Some(message) = message else { return };
                    for (part, value) in &message.parts {
                        let Part::Text(source) = value else { continue };
                        if message.status == Status::Streaming && message.parts.last().is_some_and(|(id, _)| id == part) {
                            continue;
                        }
                        let key = (id, *part);
                        if let Some(document) = loader.cached_document(source) {
                            documents.insert(key, document);
                        } else {
                            pending.push((key, source.clone()));
                        }
                    }
                });
            }
            (documents, pending)
        });
        if pending.is_empty() {
            return b.signal(Some(Rc::new(RefCell::new(documents)))).read_only();
        }
        let ready = b.signal(None);
        let loader = loader.clone();
        b.spawn("Prepare transcript documents", move |task| async move {
            let documents = task
                .background(move || {
                    for (key, source) in pending {
                        documents.insert(key, loader.prepare(&source));
                    }
                    documents
                })
                .await;
            task.write(|write| write.set(ready, Some(Rc::new(RefCell::new(documents)))));
        });
        return ready.read_only();
    }
    #[cfg(target_family = "wasm")]
    let _ = (messages, loader);
    b.signal(Some(Rc::new(RefCell::new(PreparedDocuments::new())))).read_only()
}

fn transcript_port(
    b: &mut BuildCx<'_>,
    chat: Chat,
    messages: ReadList<MessageId, Message>,
    blocks: TranscriptRows,
    compact: ReadSignal<bool>,
    toasts: ToastQueue<String>,
) -> El {
    let geometry = b.signal(None::<LayoutBox>);
    let spacing = b.window_text_defaults().map_or(4.0, |(theme, _)| theme.metrics.spacing);
    let options = VirtualOptions { estimated_row_height: 88.0, ..VirtualOptions::default() }
        .measure_height(move |_, block: &TranscriptBlock, width| block.estimated_height(width, spacing))
        .logical_group(|(message, key): &(MessageId, TranscriptKey)| {
            let part = match key {
                TranscriptKey::Text(part, _) | TranscriptKey::Part(part, _) => *part,
                TranscriptKey::Actions => u64::MAX,
            };
            LogicalGroupKey(Arc::from(format!("{message}/{part}")))
        })
        .markdown_copy();
    #[cfg(not(target_family = "wasm"))]
    let options = transcript_prefetch(options, blocks, geometry, compact);
    let port = transcript_copy_menu(b, vstack());
    vstack()
        .width(FULL)
        .grow(1.0)
        .min_height(0.0)
        .min_width(0.0)
        .child(
            port.test_id("transcript")
                .label("Transcript")
                .observe_geometry(geometry)
                .width(FULL)
                .grow(1.0)
                .basis(0.0)
                .min_height(0.0)
                .overflow_y(Overflow::Scroll)
                .follow_tail()
                .selectable(true)
                .child(virtual_each_with_copy(
                    blocks,
                    options,
                    move |b, key, block| transcript_row(b, chat, *key, block, toasts),
                    |_, block| block.copy_text(),
                ))
                .child(show(move |r| r.len(messages) == 0, move |_| welcome(chat.draft, compact))),
        )
        .child(show(
            move |r| r.len(messages) > 0,
            move |_| {
                icon_button(icons::ARROW_DOWN)
                    .label("Jump to latest")
                    .build()
                    .test_id("jump")
                    .align_self(AlignItems::Center)
                    .preserve_focus_on_press()
                    .on_tap(|w| w.scroll_to_end("transcript"))
            },
        ))
}

fn transcript_copy_menu(b: &mut BuildCx<'_>, port: El) -> El {
    let menu = b.signal(None::<(Point, Vec<(CopyFormat, String)>)>);
    port.on_context_menu(move |write, event| {
        let items = event
            .items
            .iter()
            .filter_map(|item| match item {
                ContextMenuItem::Copy { format: format @ (CopyFormat::Plain | CopyFormat::Markdown), text } => {
                    Some((format.clone(), text.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            return false;
        }
        let at = event.position.unwrap_or(Point::new(event.rect.x, event.rect.bottom()));
        write.set(menu, Some((at, items)));
        true
    })
    .overlay_target(
        Placement::BELOW,
        bind(move |read| read.with(menu, |menu| menu.as_ref().map(|(point, _)| AnchorTarget::Point(*point)))),
        move |read| read.with(menu, Option::is_some),
        move |build| {
            let items = build.read(|read| read.with(menu, |menu| menu.as_ref().map(|(_, items)| items.clone()).unwrap_or_default()));
            vstack()
                .test_id("transcript-copy-menu")
                .role(Role::Menu)
                .padding(spacing_steps(1.0))
                .corner_radius(RadiusToken::Medium)
                .background(ColorToken::Surface)
                .focus_group(FocusGroup::vertical())
                .focusable()
                .autofocus()
                .on_key(move |write, event| {
                    if event.key != Key::Escape {
                        return false;
                    }
                    write.set(menu, None);
                    true
                })
                .child(vstack().children(items.into_iter().map(|(format, value)| {
                    let (id, label) = match format {
                        CopyFormat::Plain => ("transcript-copy-plain", "Copy"),
                        _ => ("transcript-copy-markdown", "Copy Markdown"),
                    };
                    button(label).control_size(octara_kit::ControlSize::Small).build().test_id(id).role(Role::MenuItem).on_tap(
                        move |write| {
                            write.set(menu, None);
                            write.request_service(
                                ServiceRequest::WriteClipboard { items: vec![ClipboardItem::Text(value.clone())] },
                                |_, _| {},
                            );
                        },
                    )
                })))
        },
    )
}

fn welcome(draft: Signal<String>, compact: ReadSignal<bool>) -> El {
    vstack()
        .width(FULL)
        .max_width(760.0)
        .align_self(AlignItems::Center)
        .grow(1.0)
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .spacing(spacing_steps(4.0))
        .padding(spacing_steps(5.0))
        .child(brand(48.0))
        .child(text("What would you like to explore?").font(Font::Title1).font_weight(500))
        .child(show(
            move |r| !r.get(compact),
            move |_| {
                hstack()
                    .width(FULL)
                    .spacing(spacing_steps(2.0))
                    .wrap(FlexWrap::Wrap)
                    .child(starter(
                        draft,
                        "starter-write",
                        icons::PENCIL,
                        "Help me write",
                        "Help me write a thoughtful, concise introduction. Ask me what it is for first.",
                    ))
                    .child(starter(
                        draft,
                        "starter-learn",
                        icons::BOOK_OPEN,
                        "Explain a concept",
                        "Explain a complex idea in simple terms. Ask me which topic I want to understand.",
                    ))
                    .child(starter(
                        draft,
                        "starter-build",
                        icons::CODE,
                        "Explore an idea",
                        "Help me turn an idea into a small, practical project. Ask me about my idea first.",
                    ))
                    .child(starter(draft, "starter-transit", icons::PLANET, "Explore exoplanets", rich::TRANSIT_PROMPT))
            },
        ))
}

fn starter(draft: Signal<String>, id: &str, symbol: icons::PhosphorIcon, title: &str, prompt: &'static str) -> El {
    focus_outline(vstack().track_interaction().role(Role::Button).focusable())
        .animation(Animation::interactive())
        .test_id(id)
        .label(title)
        .grow(1.0)
        .min_width(140.0)
        .padding(spacing_steps(4.0))
        .spacing(spacing_steps(2.0))
        .align(octara::Align::Start)
        .corner_radius(RadiusToken::Large)
        .background(ColorToken::Surface)
        .child(icon(symbol.into()).size(spacing_steps(4.0)).foreground(ColorToken::Accent).a11y_hidden())
        .child(text(title).font(Font::Subheadline))
        .on_tap(move |w| {
            w.set(draft, prompt.into());
            w.focus("composer");
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PartKind {
    Reasoning,
    Tool,
    File,
}

impl From<&Part> for PartKind {
    fn from(part: &Part) -> Self {
        match part {
            Part::Text(_) => unreachable!("Markdown text is projected into blocks"),
            Part::Reasoning { .. } => Self::Reasoning,
            Part::Tool(_) => Self::Tool,
            Part::File(_) => Self::File,
        }
    }
}

type MessageRow = RowSignal<Message>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TranscriptKey {
    Text(PartId, usize),
    Part(PartId, PartKind),
    Actions,
}

#[derive(Clone, PartialEq)]
enum TranscriptBlock {
    Text { user: bool, block: CachedBlock },
    Part { user: bool },
    Actions { user: bool, status: Status },
}

impl TranscriptBlock {
    fn estimated_height(&self, width: f32, spacing: f32) -> f32 {
        match self {
            Self::Text { user, block } => {
                let characters_per_line = (transcript_text_width(width, spacing, *user) / 8.0).max(1.0);
                (block.markdown().len() as f32 / characters_per_line).max(1.0) * 22.0 + 24.0
            }
            Self::Part { .. } => 56.0,
            Self::Actions { .. } => 42.0,
        }
    }

    fn copy_text(&self) -> VirtualRowText {
        match self {
            Self::Text { block, .. } => VirtualRowText { plain: block.row_text().text, markdown: Some(block.source_segment().to_owned()) },
            _ => VirtualRowText::default(),
        }
    }
}

type ActiveTranscriptPart = ((MessageId, PartId), StreamingDocumentStore);

fn transcript_blocks(
    message: &Message,
    loader: &DocumentPrefetch,
    prepared: &mut PreparedDocuments,
    active: &mut Option<ActiveTranscriptPart>,
) -> Vec<(TranscriptKey, TranscriptBlock)> {
    let user = message.author == Author::User;
    let mut blocks = Vec::new();
    for (part, value) in &message.parts {
        if let Part::Text(text) = value {
            let streaming = message.status == Status::Streaming && message.parts.last().is_some_and(|(id, _)| id == part);
            let key = (message.id, *part);
            let owns_store = active.as_ref().is_some_and(|(current, _)| *current == key);
            let document = if streaming {
                if !owns_store {
                    *active = Some((key, loader.streaming_store(StreamingFilter::default())));
                }
                active.as_mut().expect("active streamed part").1.update(text, false)
            } else if owns_store {
                active.take().expect("finished streamed part").1.update(text, true)
            } else {
                prepared.remove(&key).filter(|document| document.source() == text).unwrap_or_else(|| loader.document(text))
            };
            blocks.extend(
                (0..document.blocks().len()).map(|index| {
                    (TranscriptKey::Text(*part, index), TranscriptBlock::Text { user, block: document.block(index).unwrap() })
                }),
            );
        } else {
            blocks.push((TranscriptKey::Part(*part, PartKind::from(value)), TranscriptBlock::Part { user }));
        }
    }
    blocks.push((TranscriptKey::Actions, TranscriptBlock::Actions { user, status: message.status.clone() }));
    blocks
}

type TranscriptRows = ReadList<(MessageId, TranscriptKey), TranscriptBlock>;

fn transcript_text_width(width: f32, spacing: f32, user: bool) -> f32 {
    let width = (width.min(800.0) - 8.0 * spacing).max(0.0);
    if user { (width * 0.82 - 6.0 * spacing).max(0.0) } else { width }
}

#[cfg(not(target_family = "wasm"))]
fn transcript_prefetch(
    options: VirtualOptions<(MessageId, TranscriptKey), TranscriptBlock>,
    blocks: TranscriptRows,
    geometry: Signal<Option<LayoutBox>>,
    compact: ReadSignal<bool>,
) -> VirtualOptions<(MessageId, TranscriptKey), TranscriptBlock> {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    let queued = Rc::new(RefCell::new(None));
    let running = Rc::new(Cell::new(false));
    options.on_prefetch(move |b, hint| {
        let Some(pre_shaper) = b.text_pre_shaper() else { return };
        let Some((theme, style)) = b.window_text_defaults() else { return };
        let theme = theme.clone();
        let markdown_theme = if b.sample(compact) { MarkdownTheme::compact() } else { MarkdownTheme::chat() };
        let Some(layout) = b.sample(geometry) else { return };
        let width = layout.rect.w;
        let work = b.read(|read| {
            hint.keys
                .iter()
                .filter_map(|key| match read.get_row(blocks, key)? {
                    TranscriptBlock::Text { user, block } => Some((user, block)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        if work.is_empty() {
            return;
        }
        queued.replace(Some((work, theme, markdown_theme, style, width, pre_shaper)));
        if running.replace(true) {
            return;
        }
        let queued = queued.clone();
        let running = running.clone();
        b.spawn("Prepare transcript rows", move |task| async move {
            loop {
                let batch = queued.borrow_mut().take();
                let Some((work, theme, markdown_theme, style, width, pre_shaper)) = batch else { break };
                task.background(move || {
                    for (user, block) in work {
                        let block = block.with_theme(&markdown_theme);
                        block.warm_highlights();
                        let width = transcript_text_width(width, theme.metrics.spacing, user);
                        for text in block.text_descriptions() {
                            pre_shaper.pre_shape(&text.request(style, &theme, Some(width)));
                        }
                    }
                })
                .await;
            }
            running.set(false);
        });
    })
}

/// Reveals the action row of a message in the transcript.
pub fn reveal_message(write: &mut WriteCx<'_>, message: MessageId) {
    write.reveal_row("transcript", (message, TranscriptKey::Actions));
}

fn transcript_row(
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
                .role(Role::Group)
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
                    .role(Role::Status)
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

#[ui]
fn composer(b: &mut BuildCx<'_>, chat: Chat, no_models: bool) -> El {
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
                    .role(Role::Status)
                    .live(Live::Polite)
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
