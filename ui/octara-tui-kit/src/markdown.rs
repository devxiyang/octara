//! Markdown rendering measured in cells.

#[cfg(feature = "math-symbols")]
mod math;
mod table;

use crate::{
    BorderStyle, CodeOptions, DiffOptions, DiffSource, TuiTheme,
    code::{code_content, code_shell},
    diff_view,
};
use octara::prelude::*;
use octara_markdown::{
    CalloutKind, CompletionMenu, IntoMarkdown, Kind, MarkdownRenderer, MarkdownTheme, RenderBlock, Style, default_heading, default_list,
    default_paragraph, default_style_inline, markdown_with, quote_contents,
};
use std::sync::Arc;

pub fn terminal_markdown_renderer() -> impl MarkdownRenderer {
    TerminalMarkdown { env: None }
}

pub fn markdown_view(build: &mut BuildCx<'_>, source: impl IntoMarkdown) -> El {
    let env = build.env();
    markdown_with(build, source, TerminalMarkdown { env: Some(env) })
}

/// Cell-height completion rows and a compact popup at the editor caret.
pub fn completion_menu() -> CompletionMenu {
    CompletionMenu {
        placement: Placement::BELOW.gap(0.0).viewport_inset(0.0),
        row_height: Some(1.0),
        panel: |panel| {
            panel.min_width(18).max_width(42).max_height(8).border(1).cell_border(BorderStyle::Rounded).style_in_env(|read, env, patch| {
                let theme = TuiTheme::read(read, env);
                patch.background(theme.elevated).border_color(theme.separator)
            })
        },
        option: |option| option.height(1),
    }
}

struct TerminalMarkdown {
    env: Option<Env>,
}

impl MarkdownRenderer for TerminalMarkdown {
    fn theme(&self, read: &mut ReadCx<'_>) -> MarkdownTheme {
        let mut theme = MarkdownTheme::compact();
        theme.block_gap = 1.into();
        theme.line_height = Some(LineHeight::Relative(1.0));
        theme.tight_list_gap = 0.into();
        theme.list.task_markers = ["[ ]", "[✓]"];
        theme.list.marker_gap = 1.into();
        theme.loose_list_gap = 1.into();
        theme.inline_code.padding_x = 0.0;
        theme.inline_code.padding_y = 0.0;
        if let Some(env) = self.env {
            let tui = TuiTheme::read(read, env);
            theme.inline_code.background = Some(tui.surface.into());
            theme.inline_code.text_color = Some(tui.primary.into());
            theme.link.color = Some(tui.secondary.into());
        }
        for (index, heading) in theme.headings.iter_mut().enumerate() {
            heading.top_spacing = if index < 2 { 1 } else { 0 }.into();
            heading.bottom_spacing = 0.into();
            heading.border_bottom = None;
            heading.weight = match index {
                0..=2 => 700,
                3 => 600,
                _ => 400,
            };
        }
        theme
    }

    fn style_inline(&self, theme: &MarkdownTheme, style: &Style, label: &str, span: &mut Span) {
        default_style_inline(theme, style, label, span);
        if matches!(style, Style::Code) && span.background.is_none() {
            span.background = Some(ColorToken::FillPressed.into());
        }
        if matches!(style, Style::Link(_)) {
            span.underline = true;
        }
    }

    fn render_heading(&self, build: &mut BuildCx<'_>, block: &RenderBlock, level: u8) -> El {
        let heading = default_heading(build, block, level).style_in_env(move |read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.foreground(match level {
                1 | 2 => theme.primary,
                3 | 4 => theme.secondary,
                _ => theme.muted,
            })
        });
        if level == 1 { vstack().fill_width().min_width(0).child(heading).child(rule(build)) } else { heading }
    }

    fn render_paragraph(&self, _: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let source = block.clone();
        let block = block.clone();
        vstack().fill_width().min_width(0).child(keyed(
            move |read| {
                source.read(read).is_some_and(|block| match &block.kind {
                    Kind::Paragraph(inline) => inline.styles.iter().any(|(_, style)| {
                        matches!(style, Style::Image { .. }) || (cfg!(feature = "math-symbols") && matches!(style, Style::Math))
                    }),
                    _ => false,
                })
            },
            move |build, special| {
                if !special {
                    return default_paragraph(build, &block);
                }
                let source = block.clone();
                let parts = build.derive_list(move |read| {
                    let Some(block) = source.read(read) else { return Vec::new() };
                    let Kind::Paragraph(inline) = &block.kind else { return Vec::new() };
                    inline_flow(inline).into_iter().enumerate().collect()
                });
                let block = block.clone();
                vstack().fill_width().min_width(0).semantic_role(SemanticRole::Text).child(each(parts, move |_, _, part| {
                    let block = block.clone();
                    vstack().fill_width().min_width(0).child(keyed(
                        move |read| read.with(part, |part| matches!(part, InlinePart::Image(..))),
                        move |_, image| {
                            if *image {
                                image_with_caption(
                                    move |read| {
                                        read.with(part, |part| match part {
                                            InlinePart::Image(url, _) => url.clone(),
                                            _ => String::new(),
                                        })
                                    },
                                    move |read| {
                                        read.with(part, |part| match part {
                                            InlinePart::Image(_, alt) => alt.clone(),
                                            _ => String::new(),
                                        })
                                    },
                                )
                            } else {
                                let block = block.clone();
                                text(move |read: &mut ReadCx<'_>| {
                                    let InlinePart::Text(inline) = read.get(part) else { return Rich::default() };
                                    block.rich(read, &inline)
                                })
                                .fill_width()
                                .min_width(0)
                            }
                        },
                    ))
                }))
            },
        ))
    }

    fn render_code_block(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let source = block.clone();
        let header = build.memo(move |read| -> (Arc<str>, String) {
            let Some(block) = source.read(read) else { return (Arc::from(""), String::new()) };
            let Kind::Code { lang, text, .. } = &block.kind else { return (Arc::from(""), String::new()) };
            (Arc::from(lang.as_str()), text.clone())
        });
        let options = CodeOptions { fold_after: Some(40), ..CodeOptions::default() };
        vstack().fill_width().min_width(0).child(keyed(
            move |read| read.with(header, |(lang, code)| lang.as_ref() == "diff" && code.lines().any(|line| line.starts_with("@@ "))),
            move |build, diff| {
                if *diff {
                    let body = vstack().fill_width().min_width(0).child(keyed(
                        move |read| read.with(header, |(_, code)| code.clone()),
                        |build, patch| {
                            diff_view(
                                build,
                                DiffSource::Patch(Arc::from(patch.as_str())),
                                DiffOptions { title: "".into(), ..DiffOptions::default() },
                            )
                        },
                    ));
                    code_shell(build, header, options.clone(), body)
                } else {
                    code_content(build, move |read| read.get(header), options.clone())
                }
            },
        ))
    }

    fn render_quote(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let source = block.clone();
        let kind = build.memo(move |read| {
            source.read(read).and_then(|block| match block.kind {
                Kind::Quote { callout, .. } => callout,
                _ => None,
            })
        });
        vstack()
            .semantic_role(SemanticRole::Text)
            .cell_border(BorderStyle::LeftBar)
            .border_left(1)
            .padding_start(1)
            .min_width(0)
            .fill_width()
            .style_in_env(move |read, env, patch| {
                let theme = TuiTheme::read(read, env);
                let color = match read.get(kind) {
                    Some(CalloutKind::Note | CalloutKind::Important) => theme.info,
                    Some(CalloutKind::Tip) => theme.success,
                    Some(CalloutKind::Warning) => theme.warning,
                    Some(CalloutKind::Caution) => theme.danger,
                    None => theme.separator,
                };
                patch.border_color(color)
            })
            .child(show(
                move |read| read.get(kind).is_some(),
                move |_| {
                    text(move |read: &mut ReadCx<'_>| match read.get(kind) {
                        Some(CalloutKind::Note) => "Note",
                        Some(CalloutKind::Tip) => "Tip",
                        Some(CalloutKind::Important) => "Important",
                        Some(CalloutKind::Warning) => "Warning",
                        Some(CalloutKind::Caution) => "Caution",
                        None => "",
                    })
                    .font_weight(Weight::Semibold)
                    .height(1)
                    .selectable(false)
                },
            ))
            .child(quote_contents(build, block))
    }

    fn render_list(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        default_list(build, block)
    }

    fn render_table(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        table::view(build, block)
    }

    fn render_image(&self, _: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let source = block.clone();
        let caption = block.clone();
        image_with_caption(
            move |read| {
                source
                    .read(read)
                    .and_then(|block| match &block.kind {
                        Kind::Image { url, .. } => Some(url.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            },
            move |read| {
                caption
                    .read(read)
                    .and_then(|block| match &block.kind {
                        Kind::Image { alt, .. } => Some(alt.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            },
        )
    }

    #[cfg(feature = "math-symbols")]
    fn render_math(&self, _: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let source = block.clone();
        text(move |read: &mut ReadCx<'_>| {
            let Some(block) = source.read(read) else { return String::new() };
            match &block.kind {
                Kind::Math { tex, .. } => math::symbols(tex),
                _ => String::new(),
            }
        })
    }
}

fn image_with_caption(
    uri: impl Fn(&mut ReadCx<'_>) -> String + Clone + 'static,
    caption: impl Fn(&mut ReadCx<'_>) -> String + 'static,
) -> El {
    vstack()
        .fill_width()
        .min_width(0)
        .child(show(
            {
                let uri = uri.clone();
                move |read| !uri(read).is_empty()
            },
            move |_| {
                let url = uri.clone();
                image_source(move |read: &mut ReadCx<'_>| ImageSource::Uri(Arc::from(url(read))))
                    .object_fit(ObjectFit::Contain)
                    .fill_width()
                    .max_width(36)
                    .height(6)
                    .selectable(false)
            },
        ))
        .child(
            text(caption)
                .height(1)
                .min_width(0)
                .text_overflow(TextOverflow::Ellipsis)
                .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted)),
        )
}

pub(super) fn rule(build: &mut BuildCx<'_>) -> El {
    let geometry = build.signal(None::<LayoutBox>);
    text(move |read: &mut ReadCx<'_>| {
        let width = read.get(geometry).map_or(0, |layout| layout.rect.w.clamp(0.0, 4096.0) as usize);
        "─".repeat(width)
    })
    .observe_geometry(geometry)
    .height(1)
    .fill_width()
    .min_width(0)
    .text_wrap(TextWrap::None)
    .selectable(false)
    .decorative()
    .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).separator))
}

#[derive(Clone, PartialEq)]
enum InlinePart {
    Text(octara_markdown::Inline),
    Image(String, String),
}

fn inline_flow(inline: &octara_markdown::Inline) -> Vec<InlinePart> {
    let mut parts = Vec::new();
    let mut cursor = 0;
    let mut images: Vec<_> = inline
        .styles
        .iter()
        .filter_map(|(range, style)| {
            let Style::Image { url, .. } = style else { return None };
            inline.text.get(range.clone()).map(|alt| (range, url, alt))
        })
        .collect();
    images.sort_unstable_by_key(|(range, _, _)| range.start);
    for (range, url, alt) in images {
        if range.start < cursor {
            continue;
        }
        if cursor < range.start {
            parts.push(InlinePart::Text(fragment(inline, cursor..range.start)));
        }
        parts.push(InlinePart::Image(url.clone(), alt.to_owned()));
        cursor = range.end;
    }
    if cursor < inline.text.len() {
        parts.push(InlinePart::Text(fragment(inline, cursor..inline.text.len())));
    }
    parts
}

fn fragment(inline: &octara_markdown::Inline, range: std::ops::Range<usize>) -> octara_markdown::Inline {
    let styles = inline
        .styles
        .iter()
        .filter_map(|(span, style)| {
            let start = span.start.max(range.start);
            let end = span.end.min(range.end);
            (start < end && !matches!(style, Style::Image { .. })).then(|| (start - range.start..end - range.start, style.clone()))
        })
        .collect();
    project_inline(&octara_markdown::Inline { text: inline.text[range].to_owned(), styles })
}

fn project_inline(inline: &octara_markdown::Inline) -> octara_markdown::Inline {
    let mut inline = inline.clone();
    let images: Vec<_> = inline
        .styles
        .iter()
        .filter(|(_, style)| matches!(style, Style::Image { .. }))
        .map(|(range, _)| (range.clone(), String::new()))
        .collect();
    #[cfg(feature = "math-symbols")]
    let images = images
        .into_iter()
        .chain(inline.styles.iter().filter_map(|(range, style)| {
            if matches!(style, Style::Math) { Some((range.clone(), math::symbols(inline.text.get(range.clone())?))) } else { None }
        }))
        .collect::<Vec<_>>();
    let mut replacements = images;
    replacements.sort_unstable_by_key(|(range, _)| range.start);
    inline.styles.retain(|(_, style)| !matches!(style, Style::Image { .. }));
    // Relocate surrounding styles against the edited UTF-8 byte ranges.
    for (range, new) in replacements.into_iter().rev() {
        if inline.text.get(range.clone()).is_none() {
            continue;
        }
        inline.text.replace_range(range.clone(), &new);
        let remap = |offset: usize, right| {
            if offset <= range.start {
                offset
            } else if offset >= range.end {
                offset - range.len() + new.len()
            } else if right {
                range.start + new.len()
            } else {
                range.start
            }
        };
        for (span, _) in &mut inline.styles {
            *span = remap(span.start, false)..remap(span.end, true);
        }
    }
    inline.styles.retain(|(range, _)| !range.is_empty());
    inline
}
