//! Streaming code lines and the default code block header and scroll surface.

use super::{BlockRef, Kind, PositionKey, RenderBlock, focus_outline, keyed_rows};
use crate::{
    MarkdownLocale,
    slots::{BlockSlot, SlotContent, SlotRecord},
};
use octara::prelude::*;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
struct CodeSnapshot(BlockRef);

impl CodeSnapshot {
    fn parts(&self) -> (&str, &str, &str) {
        let Kind::Code { lang, info, text, .. } = &self.0.kind else { unreachable!("code snapshot requires a code block") };
        (lang, info, text)
    }
}

impl PartialEq for CodeSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 || self.parts() == other.parts()
    }
}

type CodeSource = ReadSignal<Option<CodeSnapshot>>;

fn code_source(build: &mut BuildCx<'_>, block: &RenderBlock) -> CodeSource {
    let signal = block.source;
    build.memo(move |r| {
        r.with(signal, |block| block.as_ref().filter(|block| matches!(block.kind, Kind::Code { .. })).cloned().map(CodeSnapshot))
    })
}

/// One keyed row per source line. Copy feedback is scoped to the mounted header.
pub fn default_code_block(build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
    let code = code_source(build, block);
    #[cfg(feature = "highlight")]
    let highlighter = crate::cache::HighlighterKey::for_build(build);
    #[cfg(feature = "highlight")]
    let context = block.context.clone();
    let mut plain = PlainLines::default();
    let lines = build.derive_list(move |r| {
        #[cfg(feature = "highlight")]
        let theme = r.get(context.theme_key);
        r.with(code, |code| {
            let Some(code) = code else { return Vec::new() };
            let (_lang, _, text) = code.parts();
            #[cfg(feature = "highlight")]
            if let Some(lines) = context.cache.code_lines(theme, highlighter.clone(), _lang, text) {
                plain = PlainLines::default();
                return keyed_rows('l', lines.iter().cloned().map(CodeLine));
            }
            plain.update(text)
        })
    });
    let digits = build.memo(move |r| r.len(lines).max(1).ilog10() as usize + 1);
    let theme = block.context.theme;
    let locale = MarkdownLocale::get(build);
    let code_block = block.clone();
    let header = show(
        move |r| r.with(theme, |theme| theme.code_block.show_header || theme.code_block.show_copy),
        move |_| {
            let code_block = code_block.clone();
            hstack()
                .align(octara::Align::Center)
                .border_bottom(1)
                .padding(octara::Edges::vertical(spacing_steps(1.0)))
                .select_none()
                .style_with(move |r, p| {
                    let s = r.with(theme, |t| t.code_block);
                    p.padding(octara::Edges::horizontal(s.padding))
                        .background(s.header_background)
                        .border_color(s.border_color)
                        .corner_radius_top(s.radius)
                })
                .child(show(
                    move |r| r.with(theme, |theme| theme.code_block.show_header),
                    move |_| {
                        text(move |r: &mut ReadCx<'_>| r.with(code, |code| code.as_ref().map(|c| c.parts().1).unwrap_or("").to_owned()))
                            .min_width(0)
                            .text_overflow(TextOverflow::Ellipsis)
                            .font(Font::Caption)
                            .foreground(ColorToken::LabelSecondary)
                    },
                ))
                .child(spacer())
                .child(show(move |r| r.with(theme, |theme| theme.code_block.show_copy), move |b| code_copy(b, &code_block, code, locale)))
        },
    );
    let reveal = block.clone();
    let body = vstack()
        .min_width(0)
        .monospaced()
        .style_with(move |r, p| {
            let s = r.with(theme, |t| t.code_block);
            let p = p.padding(s.padding).font_size(s.font_size);
            let p = if s.wrap_lines { p.text_wrap(TextWrap::Words) } else { p.overflow_x(Overflow::Scroll).text_wrap(TextWrap::None) };
            if let Some(max) = s.max_height { p.max_height(max).overflow_y(Overflow::Scroll) } else { p }
        })
        .child(each(lines, move |_, key, line| {
            let number = key.index + 1;
            let content = text(move |r: &mut ReadCx<'_>| r.try_with(line, |line| (*line.0).clone()).unwrap_or_default())
                .min_width(0)
                .style_with(move |r, p| p.shrink(if r.with(theme, |t| t.code_block.wrap_lines) { 1.0 } else { 0.0 }));
            let content = reveal.with_reveal(content, move |r| {
                let bytes = r.try_with(line, |value| value.0.as_str().len()).unwrap_or_default();
                (bytes, number < r.len(lines))
            });
            hstack()
                .align(octara::Align::Start)
                .child(show(
                    move |r| r.with(theme, |t| t.code_block.line_numbers),
                    move |_| {
                        text(move |r: &mut ReadCx<'_>| format!("{number:>width$}", width = r.get(digits)))
                            .text_wrap(TextWrap::None)
                            .select_none()
                            .decorative()
                            .monospaced_digits(true)
                            .text_align(TextAlign::Right)
                            .foreground(ColorToken::LabelSecondary)
                            .min_width(spacing_steps(6.0))
                            .padding(octara::Edges::right(spacing_steps(2.0)))
                            .shrink(0.0)
                    },
                ))
                .child(content)
        }));
    vstack()
        .min_width(0)
        .style_with(move |r, p| {
            let s = r.with(theme, |t| t.code_block);
            p.corner_radius(s.radius).border(1).border_color(s.border_color).background(s.background)
        })
        .child(header)
        .child(body)
}

pub(super) struct CodeAction {
    record: ReadSignal<Option<SlotRecord>>,
    code: ReadSignal<Arc<str>>,
    is_complete: ReadSignal<bool>,
}

impl CodeAction {
    pub(super) fn new(build: &mut BuildCx<'_>, block: &RenderBlock) -> Self {
        let record = block.slot;
        let Some(BlockSlot::Code { code, is_complete, .. }) = build.sample(record).map(|slot| slot.mount(build, record)) else {
            return Self { record, code: build.signal("".into()).read_only(), is_complete: build.signal(false).read_only() };
        };
        Self { record, code, is_complete }
    }

    pub(super) fn slot(&self, w: &mut WriteCx<'_>) -> Option<BlockSlot> {
        let SlotRecord { id, placement, content: SlotContent::Code { info, .. } } = w.read(|r| r.get(self.record))? else {
            return None;
        };
        Some(BlockSlot::Code { id, placement, info, code: self.code, is_complete: self.is_complete })
    }
}

fn code_copy(build: &mut BuildCx<'_>, block: &RenderBlock, code: CodeSource, locale: MarkdownLocale) -> El {
    let reset = build.signal(None::<TaskId>);
    let owner = build.scope();
    let caption = move |r: &mut ReadCx<'_>| if r.get(reset).is_some() { locale.copied } else { locale.copy };
    let renderer = block.context.renderer.clone();
    let action = renderer.on_code_copy().is_some().then(|| CodeAction::new(build, block));
    focus_outline(text(caption).track_interaction().semantic_role(SemanticRole::Button).focusable())
        .label(caption)
        .select_none()
        .font(Font::Caption)
        .padding(octara::Edges::horizontal(spacing_steps(2.0)))
        .padding(octara::Edges::vertical(spacing_steps(1.0)))
        .min_height(26.0)
        .corner_radius(RadiusToken::Small)
        .for_state(State::HOVER, |p| p.background(ColorToken::FillHover))
        .for_state(State::PRESSED, |p| p.background(ColorToken::FillPressed))
        .on_tap(move |w| {
            let text = w.with(code, |code| code.as_ref().map(|code| code.parts().2.to_owned()).unwrap_or_default());
            let slot = action.as_ref().and_then(|action| action.slot(w));
            let renderer = renderer.clone();
            w.request_service(ServiceRequest::WriteClipboard { items: vec![ClipboardItem::Text(text)] }, move |w, outcome| {
                if outcome != ServiceOutcome::ClipboardWritten {
                    return;
                }
                if let Some(slot) = &slot
                    && let Some(copied) = renderer.on_code_copy()
                {
                    copied(w, slot);
                }
                if let Some(task) = w.read(|r| r.get(reset)) {
                    w.cancel_task(task);
                }
                let task = w.spawn_in(owner, "Markdown copy confirmation", move |task| async move {
                    task.sleep(Duration::from_millis(1500)).await;
                    task.write(|w| w.set(reset, None));
                });
                w.set(reset, Some(task));
            });
        })
}

#[derive(Clone)]
struct CodeLine(Arc<Rich>);

impl PartialEq for CodeLine {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

/// Plain appends only repair the last line.
#[derive(Default)]
struct PlainLines {
    source: String,
    lines: Vec<CodeLine>,
}

impl PlainLines {
    fn update(&mut self, source: &str) -> Vec<(PositionKey, CodeLine)> {
        let appended = source.starts_with(&self.source);
        let (from, cut) =
            if appended { (self.lines.len().saturating_sub(1), self.source.rfind('\n').map_or(0, |at| at + 1)) } else { (0, 0) };
        let mut end = from;
        for line in source[cut..].split('\n') {
            let line = selectable_line(line);
            if self.lines.get(end).is_none_or(|old| old.0.as_str() != line) {
                let line = CodeLine(Arc::new(line.into()));
                match self.lines.get_mut(end) {
                    Some(old) => *old = line,
                    None => self.lines.push(line),
                }
            }
            end += 1;
        }
        self.lines.truncate(end);
        if !appended {
            self.source.clear();
        }
        self.source.push_str(&source[self.source.len()..]);
        keyed_rows('l', self.lines.iter().cloned())
    }
}

pub(crate) fn selectable_line(line: &str) -> &str {
    // A space gives empty lines the same selectable height as the other lines.
    if line.is_empty() { " " } else { line }
}
