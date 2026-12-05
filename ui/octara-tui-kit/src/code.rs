//! Selectable source lines with excluded line numbers.

use crate::{BorderStyle, BorderTitle, TitleAlignment, TuiTheme, panel};
use octara::prelude::*;
use octara::tui::{ClipboardOutcome, TuiClipboardKey};
use std::{ops::RangeInclusive, sync::Arc, time::Duration};

#[cfg(feature = "markdown")]
use octara_markdown::{CodeHighlighter, CodeHighlighterKey, HighlightClass};

#[derive(Clone, Debug)]
pub struct CodeOptions {
    pub filename: Arc<str>,
    pub language: Arc<str>,
    pub wrap: bool,
    pub highlighted: Option<RangeInclusive<usize>>,
    /// Enables a fold control once a source exceeds this many lines.
    pub fold_after: Option<usize>,
}

impl Default for CodeOptions {
    fn default() -> Self {
        Self { filename: "".into(), language: "".into(), wrap: false, highlighted: None, fold_after: None }
    }
}

/// Displays plain source when a syntax highlighter is absent or disabled.
#[derive(Clone, Copy, Default)]
pub struct PlainHighlighter;

#[cfg(feature = "markdown")]
impl CodeHighlighter for PlainHighlighter {
    fn highlight_spans(&self, _language: &str, _code: &str) -> Option<Vec<octara_markdown::HighlightSpan>> {
        Some(Vec::new())
    }
}

pub fn code_view(build: &mut BuildCx<'_>, source: impl IntoProp<String>, options: CodeOptions) -> El {
    let mut source = source.into_prop();
    let language = options.language.clone();
    code_content(
        build,
        move |read| {
            let source = match &mut source {
                Prop::Static(source) => source.clone(),
                Prop::Dyn(source) => source(read),
            };
            (language.clone(), source)
        },
        options,
    )
}

pub(crate) fn code_content(
    build: &mut BuildCx<'_>,
    mut source: impl FnMut(&mut ReadCx<'_>) -> (Arc<str>, String) + 'static,
    options: CodeOptions,
) -> El {
    let search = crate::SearchState::automatic(build);
    let env = build.env();
    #[cfg(feature = "markdown")]
    let highlighter = build.env_key::<CodeHighlighterKey>().or_else(default_highlighter);
    let header = build.memo(move |read| source(read));
    let lines = build.derive_list(move |read| {
        let (language, code) = read.get(header);
        let code = code.replace("\r\n", "\n");
        #[cfg(feature = "markdown")]
        {
            let palette = TuiTheme::read(read, env).syntax;
            if let Some(highlighter) = &highlighter {
                if let Some(spans) = highlighter.highlight_spans(&language, &code) {
                    return rich_lines(&code, &spans, palette).into_iter().enumerate().collect();
                }
                if let Some(lines) = highlighter.highlight(&language, &code)
                    && lines.iter().map(Rich::as_str).eq(code.split('\n'))
                {
                    return lines.into_iter().enumerate().collect();
                }
            }
        }
        #[cfg(not(feature = "markdown"))]
        let _ = (language, env);
        code.split('\n').map(|line| rich().text(line)).enumerate().collect::<Vec<_>>()
    });
    let digits = build.memo(move |read| read.len(lines).max(1).ilog10() as usize + 1);
    let mut code =
        vstack().fill_width().selectable(true).min_width(0).overflow_x(if options.wrap { Overflow::Hidden } else { Overflow::Scroll });
    let marked = options.highlighted.clone();
    let wrap = options.wrap;
    let rows = each(lines, move |_, &index, value| {
        let highlight = marked.as_ref().is_some_and(|range| range.contains(&(index + 1)));
        let gutter = text(move |read: &mut ReadCx<'_>| {
            let width = read.get(digits);
            format!("{:>width$} │ ", index + 1)
        })
        .shrink(0.0)
        .selectable(false)
        .decorative()
        .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted));
        let content = text(move |read: &mut ReadCx<'_>| read.get(value));
        hstack()
            .min_height(1)
            .align(Align::Start)
            .style_in_env(move |read, env, patch| if highlight { patch.background(TuiTheme::read(read, env).selection) } else { patch })
            .child(gutter)
            .child(if wrap { content.min_width(0).grow(1.0) } else { content.shrink(0.0).text_wrap(TextWrap::None) })
    });
    code = code.child(rows);
    let find = search.clone();
    code_shell(build, header, options, search.view(code)).semantic_action("find", "find(query)", move |write, args| find.find(write, args))
}

/// Shared header and fold behavior for code and patch previews.
pub(crate) fn code_shell(build: &mut BuildCx<'_>, source: ReadSignal<(Arc<str>, String)>, options: CodeOptions, body: El) -> El {
    let clipboard = build.env_key::<TuiClipboardKey>();
    let copied = build.signal(ClipboardOutcome::Unsupported);
    let copy_task = build.signal(None::<TaskId>);
    let fold_after = options.fold_after;
    let folded = build.signal(false);
    let title = (!options.filename.is_empty()).then_some(BorderTitle { text: options.filename, alignment: TitleAlignment::Left });
    let filename = title.as_ref().map(|title| title.text.clone());
    let header = hstack()
        .height(1)
        .fill_width()
        .spacing(1)
        .selectable(false)
        .child(
            text(move |read: &mut ReadCx<'_>| {
                read.with(source, |(language, code)| {
                    let language = if language.is_empty() { "text" } else { language.as_ref() };
                    format!("{language} · {} lines", line_count(code))
                })
            })
            .grow(1.0)
            .min_width(0)
            .text_overflow(TextOverflow::Ellipsis)
            .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted)),
        )
        .child(show(
            move |read| fold_after.is_some_and(|limit| read.with(source, |(_, code)| line_count(code) > limit)),
            move |_| {
                ghost(
                    move |read: &mut ReadCx<'_>| if read.get(folded) { "[Expand]" } else { "[Fold]" },
                    move |write| {
                        let next = !write.get(folded);
                        write.set(folded, next);
                    },
                )
            },
        ))
        .child(clipboard.map(|clipboard| {
            ghost(
                move |read: &mut ReadCx<'_>| match read.get(copied) {
                    ClipboardOutcome::Confirmed => "Copied ✓",
                    ClipboardOutcome::SentOsc52 => "Sent ✓",
                    ClipboardOutcome::Unsupported => "[Copy]",
                },
                move |write| {
                    let (_, code) = write.get(source);
                    let outcome = clipboard.copy(&code);
                    if let Some(task) = write.get(copy_task) {
                        write.cancel_task(task);
                    }
                    write.set(copied, outcome);
                    if outcome == ClipboardOutcome::Unsupported {
                        write.set(copy_task, None);
                        return;
                    }
                    let task = write.spawn("code copy feedback", move |task| async move {
                        task.sleep(Duration::from_millis(1400)).await;
                        task.write(|write| {
                            write.set(copied, ClipboardOutcome::Unsupported);
                            write.set(copy_task, None);
                        });
                    });
                    write.set(copy_task, Some(task));
                },
            )
            .width(10)
        }));
    panel(if title.is_some() { BorderStyle::Rounded } else { BorderStyle::None }, title)
        .child(header)
        .child(body.style_with(move |read, patch| {
            let hide = read.get(folded) && fold_after.is_some_and(|limit| read.with(source, |(_, code)| line_count(code) > limit));
            patch.display(if hide { Display::None } else { Display::Flex })
        }))
        .semantic_role(SemanticRole::Code)
        .semantic_label(filename.unwrap_or_else(|| "Code".into()))
        .semantic_data(move |read| {
            let (language, lines) = read.with(source, |(language, code)| (language.to_string(), line_count(code)));
            crate::semantic::object([("language", language.into()), ("lines", lines.into()), ("folded", read.get(folded).into())])
        })
        .semantic_action("fold", "fold(boolean)", move |write, args| {
            let Some(value) = args.and_then(SemanticValue::as_bool) else { return false };
            if fold_after.is_none_or(|limit| write.with(source, |(_, code)| line_count(code) <= limit)) {
                return false;
            }
            write.set(folded, value);
            true
        })
}

fn ghost(label: impl IntoText, action: impl Fn(&mut WriteCx<'_>) + 'static) -> El {
    crate::button(label, action)
        .style_in_env(|read, env, patch| patch.background(Color::TRANSPARENT).foreground(TuiTheme::read(read, env).muted))
        .selectable(false)
}

fn line_count(code: &str) -> usize {
    if code.is_empty() { 0 } else { code.bytes().filter(|&byte| byte == b'\n').count() + 1 }
}

#[cfg(all(feature = "syntax-highlight", not(target_arch = "wasm32")))]
fn default_highlighter() -> Option<Arc<dyn CodeHighlighter>> {
    use std::sync::OnceLock;
    static HIGHLIGHTER: OnceLock<Arc<crate::TreeSitterHighlighter>> = OnceLock::new();
    Some(HIGHLIGHTER.get_or_init(Default::default).clone())
}

#[cfg(all(feature = "markdown", any(not(feature = "syntax-highlight"), target_arch = "wasm32")))]
fn default_highlighter() -> Option<Arc<dyn CodeHighlighter>> {
    None
}

#[cfg(feature = "markdown")]
fn rich_lines(code: &str, spans: &[octara_markdown::HighlightSpan], palette: crate::SyntaxPalette) -> Vec<Rich> {
    let mut spans = spans.iter().peekable();
    let mut offset = 0;
    code.split('\n')
        .map(|line| {
            let end = offset + line.len();
            let mut current = offset;
            let mut row = rich();
            while let Some(span) = spans.peek().filter(|span| span.bytes.start < end) {
                let start = span.bytes.start.max(current);
                let stop = span.bytes.end.min(end);
                if start < stop
                    && let Some(part) = code.get(start..stop)
                {
                    let color = match span.class {
                        HighlightClass::Keyword => palette.keyword,
                        HighlightClass::String => palette.string,
                        HighlightClass::TypeName => palette.type_name,
                        HighlightClass::Function => palette.function,
                        HighlightClass::Comment => palette.comment,
                        HighlightClass::Number => palette.number,
                        HighlightClass::Operator => palette.operator,
                        HighlightClass::Punctuation => palette.punctuation,
                    };
                    row = row.text(&code[current..start]).span(part, Span { color: Some(color.into()), ..Span::default() });
                    current = stop;
                }
                if span.bytes.end > end {
                    break;
                }
                spans.next();
            }
            row = row.text(&code[current..end]);
            offset = end + 1;
            row
        })
        .collect()
}
