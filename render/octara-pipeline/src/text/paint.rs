//! Paint text, selections, and attached inline content.

use super::*;

impl TextEngine {
    #[cfg(test)]
    pub(super) fn items(&self, tree: &Tree, node: NodeId, window_active: bool) -> Vec<Item> {
        let mut items = Vec::new();
        self.append_items(tree, node, window_active, &mut items);
        items
    }

    pub fn append_items(&self, tree: &Tree, node: NodeId, window_active: bool, items: &mut Vec<Item>) {
        let Some(text) = self.projected.get(node).map(|projected| &projected.paint) else { return };
        let theme = tree.theme_at(node);
        let text_color = tree.visual(node).text;
        let mut foreground = text_color;
        let editor = tree.editor(node);
        let (rich, attachments) = tree.text(node).map_or_else(
            || editor.map_or((&[][..], &[][..]), |editor| (editor.decorations(), editor.attachments())),
            |text| (text.runs.as_slice(), text.attachments.as_slice()),
        );
        let origin = text.local_origin;
        let theme_color = |token| theme.get(token);
        let selection_color = || {
            if window_active { theme_color(ColorToken::Selection) } else { ColorToken::TextSubtle.alpha(0.28).resolve(theme).0 }
        };
        let clip = text.clip.filter(|_| !text.scrolls);
        if let Some((rect, axes)) = clip {
            items.extend(Item::clip(node, rect, axes, [0.0; 4]));
        }
        let range_rects =
            |range| geometry::range_rects(&text.presentation.lines, &range).into_iter().map(|rect| geometry::translate(rect, origin));
        for (index, (range, span)) in rich.iter().enumerate() {
            let fill = span.background.map(|color| color.resolve(theme).0);
            let border = span.border_color.map(|color| color.resolve(theme).0);
            if fill.is_none() && border.is_none() {
                continue;
            }
            let brush = u16::try_from(index + 1).unwrap_or(0);
            let rects = text.presentation.span_rects(range, brush, nonnegative(span.padding_y));
            items.extend(rects.map(|rect| {
                Item::Quad(Quad {
                    source: node,
                    rect: geometry::translate(rect, origin),
                    radius: [nonnegative(span.radius); 4],
                    fill,
                    gradient: None,
                    border: [f32::from(border.is_some()); 4],
                    border_color: border.unwrap_or(Color::TRANSPARENT),
                })
            }));
        }
        let pills = || {
            text.presentation.pills.iter().filter_map(|paint| {
                let InlineContent::Pill(pill) = &attachments.get(paint.index)?.content else { return None };
                let rect = geometry::translate(paint.rect, origin);
                (!rect.is_empty()).then_some((paint, pill, rect, pill.style.normalized()))
            })
        };
        for (_, _, rect, style) in pills() {
            let fill = style.background.map(|color| color.resolve(theme).0);
            let border = style.border_color.map(|color| color.resolve(theme).0);
            if fill.is_some() || border.is_some() {
                items.push(Item::Quad(Quad {
                    source: node,
                    rect,
                    radius: rect.corner_radii([style.radius; 4]),
                    fill,
                    gradient: None,
                    border: [f32::from(border.is_some()); 4],
                    border_color: border.unwrap_or(Color::TRANSPARENT),
                }));
            }
        }
        if let Some(editor) = editor {
            let displayed = editor.composition().map_or(editor.value(), |composition| composition.text());
            if displayed.is_empty() {
                foreground = theme_color(ColorToken::TextMuted);
            }
            if tree.focus() == Some(node) {
                let selection = editor.composition().map_or_else(|| Some(editor.selection()), |composition| composition.selection());
                if let Some((a, b)) = selection
                    && a != b
                {
                    let color = selection_color();
                    items.extend(range_rects(a.min(b)..a.max(b)).map(|rect| quad(node, rect, color)));
                }
                if let Some(composition) = editor.composition() {
                    let marked = composition.marked();
                    let mut underline = |range, thickness: f32| {
                        items.extend(range_rects(range).map(|rect| {
                            let height = thickness.min(rect.h);
                            quad(node, Rect::new(rect.x, rect.bottom() - height, rect.w, height), foreground)
                        }));
                    };
                    let mut start = marked.start;
                    for clause in composition.clauses() {
                        let range = marked.start + clause.range.start..marked.start + clause.range.end;
                        underline(start..range.start, 1.0);
                        start = range.end;
                        let thickness = match clause.style {
                            ClauseStyle::Clause => 1.0,
                            ClauseStyle::ActiveClause => 2.0,
                        };
                        underline(range, thickness);
                    }
                    underline(start..marked.end, 1.0);
                }
            }
        } else if let Some(range) = doc_selection(tree, node) {
            let color = selection_color();
            items.extend(range_rects(range).map(|rect| quad(node, rect, color)));
        }
        let color = |index| brush(rich, index).and_then(|span| span.color).map_or(foreground, |color| color.resolve(theme).0);
        items.extend(text.presentation.glyphs.iter().map(|run| run.item(node, color(run.brush), origin)));
        for (paint, pill, rect, style) in pills() {
            let range_start = attachments[paint.index].range.start;
            let color = style
                .color
                .or_else(|| rich.iter().rev().filter(|(range, _)| range.contains(&range_start)).find_map(|(_, span)| span.color))
                .map_or(text_color, |color| color.resolve(theme).0);
            if let Some(icon) = &pill.icon {
                let y = rect.y + (rect.h - style.size) * 0.5;
                paint_icon(node, icon, Rect::new(rect.x + style.padding_x, y, style.size, style.size), color, items);
            }
            items.extend(paint.glyphs.iter().map(|run| run.item(node, color, origin)));
        }
        items
            .extend(text.presentation.decorations.iter().map(|line| quad(node, geometry::translate(line.rect, origin), color(line.brush))));
        if clip.is_some() {
            items.push(Item::PopClip);
        }
    }

    #[cfg(feature = "paint")]
    pub(crate) fn attachments(&self, node: NodeId) -> (Option<Item>, Vec<(usize, Rect)>) {
        let Some(text) = self.projected.get(node).map(|projected| &projected.paint) else { return (None, Vec::new()) };
        let positions =
            text.presentation.attachments.iter().map(|&(index, rect)| (index, geometry::translate(rect, text.local_origin))).collect();
        (text.clip.filter(|_| !text.scrolls).and_then(|(rect, axes)| Item::clip(node, rect, axes, [0.0; 4])), positions)
    }

    pub fn attachment_bounds(&self, node: NodeId, index: usize, layout: &LayoutKernel) -> Option<Rect> {
        let text = self.projected.get(node)?;
        let presentation = &text.paint.presentation;
        let rect = presentation
            .attachments
            .iter()
            .find_map(|&(candidate, rect)| (candidate == index).then_some(rect))
            .or_else(|| presentation.pills.iter().find_map(|pill| (pill.index == index).then_some(pill.rect)))?;
        let bounds = layout.bounds(node)?;
        let origin = text.paint.viewport_origin(layout, node);
        let origin = Point::new(bounds.x + origin.x, bounds.y + origin.y);
        Some(geometry::translate(rect, origin))
    }

    pub fn canvas_items(&mut self, source: NodeId, text: &CanvasText, mut style: TextStyle, color: Color) -> Vec<Item> {
        let ratio = style.line_height / style.font_size.max(1.0);
        style.font_size = text.size.map_or(style.font_size, |size| size * style.text_scale) * text.scale;
        style.line_height = style.font_size * ratio;
        style.weight = text.weight.unwrap_or(style.weight);
        style.wrap = match (text.max_width, style.wrap) {
            (Some(_), wrap @ (Wrap::Balance | Wrap::Pretty)) => wrap,
            (Some(_), _) => Wrap::Words,
            (None, _) => Wrap::None,
        };
        style.align = TextAlign::Start;
        style.max_lines = None;
        let document = Document::new(self.paragraphs(&text.text, style, &[], &[], true), style, Vec::new(), false);
        let presentation = self.present(&document, text.max_width);
        let shift = |align, extent| match align {
            Align::Start => 0.0,
            Align::Center => extent * 0.5,
            Align::End => extent,
        };
        let origin =
            Point::new(text.at.x - shift(text.align, presentation.size.width), text.at.y - shift(text.valign, presentation.size.height));
        presentation
            .glyphs
            .iter()
            .map(|run| run.item(source, color, origin))
            .chain(presentation.decorations.iter().map(|line| quad(source, geometry::translate(line.rect, origin), color)))
            .collect()
    }
}

fn brush(rich: &[(Range<usize>, RichSpan)], brush: u16) -> Option<RichSpan> {
    brush.checked_sub(1).and_then(|index| rich.get(usize::from(index))).map(|(_, span)| *span)
}

fn quad(source: NodeId, rect: Rect, color: Color) -> Item {
    Item::Quad(Quad { source, rect, radius: [0.0; 4], fill: Some(color), gradient: None, border: [0.0; 4], border_color: color })
}
