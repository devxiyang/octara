//! Default quote and callout rendering.

use super::*;

pub fn default_quote(build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
    let callout = block.clone();
    let appearance = block.clone();
    let theme = block.context.theme;
    let locale = MarkdownLocale::get(build);
    hstack()
        .semantic_role(SemanticRole::Text)
        .style_with(move |r, p| {
            let kind = callout_kind(&appearance, r);
            r.with(theme, |theme| {
                let quote = &theme.quote;
                match kind {
                    Some(kind) => {
                        let tone = quote.callouts.get(kind).tone;
                        p.border_left(quote.bar_width)
                            .border_color(tone.alpha(0.45))
                            .background(tone.alpha(0.10))
                            .corner_radius(RadiusToken::Small)
                            .padding(theme.block_gap)
                    }
                    None => p
                        .border_left(quote.bar_width)
                        .border_color(quote.bar_color)
                        .padding(octara::Edges::left(theme.block_gap))
                        .foreground(quote.text_color),
                }
            })
        })
        .child(
            vstack()
                .grow(1.0)
                .min_width(0)
                .style_with(move |r, p| p.spacing(r.with(theme, |theme| theme.block_gap)))
                .child(keyed(
                    move |r| QuoteHeader(callout_kind(&callout, r).map(|kind| (kind, r.with(theme, |t| t.quote.callouts.get(kind).icon)))),
                    move |_, key| {
                        let (kind, glyph) = key.0?;
                        let label = match kind {
                            CalloutKind::Note => locale.note,
                            CalloutKind::Tip => locale.tip,
                            CalloutKind::Important => locale.important,
                            CalloutKind::Warning => locale.warning,
                            CalloutKind::Caution => locale.caution,
                        };
                        Some(
                            hstack()
                                .align(octara::Align::Center)
                                .spacing(spacing_steps(1.5))
                                .font_weight(650)
                                .select_none()
                                .style_with(move |r, p| p.foreground(r.with(theme, |t| t.quote.callouts.get(kind).tone)))
                                .child(icon(glyph.into()).size(spacing_steps(4.0)).decorative())
                                .child(text(label)),
                        )
                    },
                ))
                .child(quote_contents(build, block)),
        )
}

/// Mounts the retained children of a quote without adding presentation chrome.
pub fn quote_contents(build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
    let theme = block.context.theme;
    let content = block.clone();
    blocks_view(build, block.context.clone(), move |read| {
        content.project(read, |block| match &block.kind {
            Kind::Quote { blocks, .. } => blocks.clone(),
            _ => Vec::new(),
        })
    })
    .style_with(move |read, patch| patch.spacing(read.with(theme, |theme| theme.block_gap)))
}

fn callout_kind(block: &RenderBlock, read: &mut ReadCx<'_>) -> Option<CalloutKind> {
    block.project(read, |block| match block.kind {
        Kind::Quote { callout, .. } => callout,
        _ => None,
    })
}

#[derive(PartialEq)]
struct QuoteHeader(Option<(CalloutKind, icons::PhosphorIcon)>);

impl fmt::Display for QuoteHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((kind, glyph)) = self.0 { write!(f, "{kind:?}:{}", glyph.name()) } else { f.write_str("quote") }
    }
}
