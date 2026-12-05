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

mod composer;
mod settings_panel;
mod transcript;
mod transcript_rows;
use composer::composer;
use settings_panel::{model_picker, settings_dialog};
pub use transcript::reveal_message;
use transcript::{TranscriptStreams, prepare_transcript, transcript_blocks, transcript_copy_menu, transcript_port, transcript_prefetch};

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
                .child(icon(icons::HARD_DRIVE.into()).size(spacing_steps(4.0)).decorative())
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
        .decorative()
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
            .semantic_role(SemanticRole::Heading)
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
                        .child(text("Preparing transcript…").semantic_role(SemanticRole::Status));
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
    focus_outline(vstack().track_interaction().semantic_role(SemanticRole::Button).focusable())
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
        .child(icon(symbol.into()).size(spacing_steps(4.0)).foreground(ColorToken::Accent).decorative())
        .child(text(title).font(Font::Subheadline))
        .on_tap(move |w| {
            w.set(draft, prompt.into());
            w.focus("composer");
        })
}
