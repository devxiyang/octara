//! Markdown rendering in cell coordinates with terminal chrome.

use crate::{BorderStyle, CodeOptions, TuiTheme, code::code_content, panel};
use octara::prelude::*;
use octara_markdown::{
    CompletionMenu, IntoMarkdown, Kind, MarkdownRenderer, MarkdownTheme, RenderBlock, default_list, default_quote, default_table,
    markdown_with,
};
use std::sync::Arc;

pub fn terminal_markdown_renderer() -> impl MarkdownRenderer {
    TerminalMarkdown
}

pub fn markdown_view(build: &mut BuildCx<'_>, source: impl IntoMarkdown) -> El {
    markdown_with(build, source, terminal_markdown_renderer())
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

struct TerminalMarkdown;

impl MarkdownRenderer for TerminalMarkdown {
    fn theme(&self, _read: &mut ReadCx<'_>) -> MarkdownTheme {
        let mut theme = MarkdownTheme::compact();
        theme.block_gap = 1.into();
        theme.line_height = Some(LineHeight::Relative(1.0));
        theme.tight_list_gap = 0.into();
        theme.list.task_markers = ["[ ]", "[✓]"];
        theme.list.marker_gap = 1.into();
        theme.quote.bar_width = 0.into();
        theme.table.cell_padding = Edges { top: 0.into(), right: 1.into(), bottom: 0.into(), left: 1.into() };
        theme.loose_list_gap = 1.into();
        for heading in &mut theme.headings {
            heading.top_spacing = 1.into();
            heading.bottom_spacing = 0.into();
        }
        theme
    }

    fn render_code_block(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        let block = block.clone();
        code_content(
            build,
            move |read| {
                block
                    .read(read)
                    .and_then(|block| {
                        let Kind::Code { lang, text, .. } = &block.kind else { return None };
                        Some((Arc::from(lang.as_str()), text.clone()))
                    })
                    .unwrap_or_default()
            },
            CodeOptions::default(),
        )
    }

    fn render_quote(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        panel(BorderStyle::LeftBar, None).child(default_quote(build, block))
    }

    fn render_list(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        default_list(build, block)
    }

    fn render_table(&self, build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
        default_table(build, block).cell_border(BorderStyle::Single)
    }
}
