//! Virtual transcript source, selection and prefetch.

use super::transcript_rows::transcript_row;
use super::*;

type PreparedDocuments = HashMap<(MessageId, PartId), CachedDocument>;
pub(super) type SharedDocuments = Rc<RefCell<PreparedDocuments>>;

#[derive(Clone, Default)]
pub(super) struct TranscriptStreams(pub(super) Rc<RefCell<HashMap<ThreadId, ActiveTranscriptPart>>>);

pub(super) fn prepare_transcript(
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

pub(super) fn transcript_port(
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
    let fold = b.env().display_fold;
    let compact_welcome = b.memo(move |read| {
        read.get(compact)
            || read.get(fold).is_some_and(|fold| fold.orientation == Orientation::Horizontal && fold.state != FoldState::Closed)
                && read.get(geometry).is_some_and(|layout| layout.rect.h < 420.0)
    });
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
                .child(show(move |r| r.len(messages) == 0, move |_| welcome(chat.draft, compact_welcome))),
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

pub(super) fn transcript_copy_menu(b: &mut BuildCx<'_>, port: El) -> El {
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
                .semantic_role(SemanticRole::Menu)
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
                    button(label).control_size(octara_kit::ControlSize::Small).build().test_id(id).semantic_role(SemanticRole::Item).on_tap(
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum PartKind {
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

pub(super) type MessageRow = RowSignal<Message>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum TranscriptKey {
    Text(PartId, usize),
    Part(PartId, PartKind),
    Actions,
}

#[derive(Clone, PartialEq)]
pub(super) enum TranscriptBlock {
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

pub(super) type ActiveTranscriptPart = ((MessageId, PartId), StreamingDocumentStore);

pub(super) fn transcript_blocks(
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

pub(super) type TranscriptRows = ReadList<(MessageId, TranscriptKey), TranscriptBlock>;

fn transcript_text_width(width: f32, spacing: f32, user: bool) -> f32 {
    let width = (width.min(800.0) - 8.0 * spacing).max(0.0);
    if user { (width * 0.82 - 6.0 * spacing).max(0.0) } else { width }
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn transcript_prefetch(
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
