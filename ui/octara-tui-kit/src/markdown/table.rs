use crate::{TuiTheme, chrome::header_rule};
use octara::prelude::*;
use octara::tui::TuiCapabilitiesKey;
use octara_markdown::{Align as ColumnAlign, Block, Inline, Kind, RenderBlock};
use std::{fmt, sync::Arc};
use unicode_width::UnicodeWidthStr;

const STACK_BELOW: usize = 60;
const GAP: usize = 2;

#[derive(PartialEq)]
struct TableLayout {
    block: Option<Arc<Block>>,
    columns: usize,
}

impl fmt::Display for TableLayout {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} columns", self.columns)
    }
}

pub(super) fn view(build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
    let caps = build.env_key::<TuiCapabilitiesKey>();
    let geometry = build.signal(None::<LayoutBox>);
    let source = block.clone();
    let renderer = block.clone();
    vstack().fill_width().min_width(0).observe_geometry(geometry).child(keyed(
        move |read| {
            let columns = read.get(geometry).map_or_else(
                || caps.map_or(80, |caps| usize::from(read.get(caps).columns)),
                |layout| layout.rect.w.floor().max(1.0) as usize,
            );
            TableLayout { block: source.read(read), columns }
        },
        move |build, layout| {
            let Some(Kind::Table { head, rows, align }) = layout.block.as_deref().map(|block| &block.kind) else {
                return vstack();
            };
            if layout.columns < STACK_BELOW || head.len().saturating_mul(GAP + 2) > layout.columns {
                stacked(head, rows, &renderer)
            } else {
                let widths = column_widths(layout.columns, head, rows);
                let mut table = vstack()
                    .fill_width()
                    .min_width(0)
                    .semantic_role(SemanticRole::Table)
                    .child(row(head, align, &widths, &renderer, true))
                    .child(header_rule(build));
                for cells in rows {
                    table = table.child(row(cells, align, &widths, &renderer, false));
                }
                table
            }
        },
    ))
}

fn column_widths(columns: usize, head: &[Inline], rows: &[Vec<Inline>]) -> Vec<usize> {
    let budget = columns.saturating_sub(GAP * head.len().saturating_sub(1));
    let mut wanted: Vec<_> = head.iter().map(|inline| UnicodeWidthStr::width(inline.text.as_str()).max(2)).collect();
    for cells in rows {
        for (width, value) in wanted.iter_mut().zip(cells) {
            *width = (*width).max(UnicodeWidthStr::width(value.text.as_str()));
        }
    }
    let mut widths = vec![2; head.len()];
    let mut available = budget.saturating_sub(head.len() * 2);
    // Share spare width evenly until all natural widths fit.
    while available > 0 {
        let mut filled = false;
        for (width, target) in widths.iter_mut().zip(&wanted) {
            if *width < *target {
                *width += 1;
                available -= 1;
                filled = true;
                if available == 0 {
                    break;
                }
            }
        }
        if !filled {
            break;
        }
    }
    widths
}

fn row(values: &[Inline], align: &[ColumnAlign], widths: &[usize], renderer: &RenderBlock, heading: bool) -> El {
    let mut row = hstack().spacing(GAP as f32).align(Align::Start).min_width(0).semantic_role(SemanticRole::Item);
    for ((value, width), alignment) in values.iter().zip(widths).zip(align.iter().copied().chain(std::iter::repeat(ColumnAlign::Left))) {
        let alignment = match alignment {
            ColumnAlign::Center => TextAlign::Center,
            ColumnAlign::Right => TextAlign::End,
            _ => TextAlign::Start,
        };
        let element = cell(value, renderer).width(*width as f32).min_width(0).shrink(0.0).text_align(alignment);
        row = row.child(if heading { element.font_weight(Weight::Semibold).semantic_role(SemanticRole::Heading) } else { element });
    }
    row
}

fn stacked(head: &[Inline], rows: &[Vec<Inline>], renderer: &RenderBlock) -> El {
    let mut table = vstack().spacing(1).min_width(0).fill_width().semantic_role(SemanticRole::Table);
    for values in rows {
        let mut record = vstack().min_width(0).fill_width().semantic_role(SemanticRole::Item);
        for (header, value) in head.iter().zip(values) {
            let renderer = renderer.clone();
            let prefix = format!("{}: ", header.text);
            let value = super::project_inline(value);
            record = record.child(
                text(move |read: &mut ReadCx<'_>| {
                    let value = renderer.rich(read, &value);
                    // Rich preserves selection and links; shift spans and link ranges after the label.
                    let mut output = rich().span(prefix.as_str(), Span { weight: Some(600), ..Span::default() }).text(value.as_str());
                    for (range, style) in value.spans() {
                        output = output.style_range(range.start + prefix.len()..range.end + prefix.len(), *style);
                    }
                    for (range, url) in value.navigation_links() {
                        output = output.link_range(range.start + prefix.len()..range.end + prefix.len(), url.as_ref());
                    }
                    output
                })
                .min_width(0)
                .fill_width(),
            );
        }
        table = table.child(record);
    }
    table
}

fn cell(value: &Inline, renderer: &RenderBlock) -> El {
    let renderer = renderer.clone();
    let value = super::project_inline(value);
    text(move |read: &mut ReadCx<'_>| renderer.rich(read, &value))
        .text_wrap(TextWrap::Words)
        .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).primary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_budget_cells_for_wide_glyphs() {
        let head = [Inline { text: "字段".into(), ..Inline::default() }, Inline { text: "Value".into(), ..Inline::default() }];
        assert_eq!(column_widths(12, &head, &[]), [4, 5]);
        assert_eq!(column_widths(8, &head, &[]), [3, 3]);
    }
}
