//! Worker-side text descriptions for the default Markdown renderer.

use crate::{
    CachedBlock, Kind, MarkdownTheme,
    cache::ThemeKey,
    render::{prefetch_rich, selectable_line},
};
use octara::prelude::*;
use std::sync::Arc;

/// The role of a text node in the default Markdown layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownTextKind {
    Paragraph,
    Heading(u8),
    CodeLine,
}

/// A text node's logical text and spans, ready to combine with its layout constraints.
#[derive(Clone)]
pub struct MarkdownText {
    pub kind: MarkdownTextKind,
    pub rich: Arc<Rich>,
    theme: ThemeKey,
}

impl CachedBlock {
    /// Text that can be pre-shaped for the default paragraph, heading, and code views.
    ///
    /// Generate text with a renderer's own callbacks when it changes inline text or styles.
    /// Complex blocks have additional layout-dependent content and can warm their code separately.
    pub fn text_descriptions(&self) -> Vec<MarkdownText> {
        let profile = self.profile();
        let description = |kind, rich| MarkdownText { kind, rich, theme: profile.theme.clone() };
        let theme = profile.theme.theme();
        match &self.ast().kind {
            Kind::Paragraph(inline) | Kind::Heading(_, inline) => {
                let Some(rich) = prefetch_rich(inline, theme) else { return Vec::new() };
                let kind = match self.ast().kind {
                    Kind::Heading(level, _) => MarkdownTextKind::Heading(level),
                    _ => MarkdownTextKind::Paragraph,
                };
                vec![description(kind, Arc::new(rich))]
            }
            Kind::Code { lang: _lang, text, .. } => {
                #[cfg(feature = "highlight")]
                if let Some(lines) = profile.cache.code_lines(profile.theme.clone(), profile.highlighter.clone(), _lang, text) {
                    return lines.iter().cloned().map(|line| description(MarkdownTextKind::CodeLine, line)).collect();
                }
                text.split('\n').map(|line| description(MarkdownTextKind::CodeLine, Arc::new(selectable_line(line).into()))).collect()
            }
            _ => Vec::new(),
        }
    }
}

impl MarkdownText {
    /// Uses a fully resolved style and the text node's actual content width.
    pub fn shape_request(&self, style: TextStyle, mono: &'static str, width: Option<f32>) -> TextShapeRequest {
        TextShapeRequest {
            text: self.rich.as_str().into(),
            style,
            spans: Arc::from(self.rich.spans()),
            attachments: Arc::from(self.rich.attachments()),
            mono,
            width,
        }
    }

    /// Resolves the default Markdown role against the window theme and the enclosing text style.
    ///
    /// Supply the text node's content width after subtracting padding and line numbers.
    pub fn request(&self, base: TextStyle, theme: &Theme, width: Option<f32>) -> TextShapeRequest {
        let style = self.style(base, theme, self.theme.theme());
        let width = if style.wrap == TextWrap::None { None } else { width };
        self.shape_request(style, theme.typography.mono, width)
    }

    fn style(&self, mut base: TextStyle, theme: &Theme, markdown: &MarkdownTheme) -> TextStyle {
        let (size, line_height) = match self.kind {
            MarkdownTextKind::Paragraph => (markdown.text_size, markdown.line_height),
            MarkdownTextKind::Heading(level) => {
                let heading = markdown.headings[usize::from(level.clamp(1, 6) - 1)];
                base.weight = heading.weight;
                (heading.size, Some(heading.line_height))
            }
            MarkdownTextKind::CodeLine => {
                base.family = theme.typography.mono;
                base.wrap = if markdown.code_block.wrap_lines { TextWrap::Words } else { TextWrap::None };
                (markdown.code_block.font_size, markdown.line_height)
            }
        };
        let scale = match size {
            FontSize::Token(token) => theme.text_scale_of(token),
            FontSize::Len(length) => length
                .resolve_pixels(theme)
                .map_or_else(|| theme.text_scale_of(Font::Body), |size| TextScale::new(size, size * theme.metrics.line_height)),
        };
        base.font_size = scale.size * base.text_scale;
        base.line_height = match line_height {
            Some(LineHeight::Len(length)) => length.resolve_pixels(theme).unwrap_or(scale.line_height),
            Some(LineHeight::Relative(ratio)) => ratio * scale.size,
            None => scale.line_height,
        } * base.text_scale;
        let tracking = scale.tracking_pixels();
        if base.letter_spacing == 0.0 && tracking.is_finite() {
            base.letter_spacing = tracking * base.text_scale;
        }
        base
    }
}
