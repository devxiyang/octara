//! Paint text, selections, and attached inline content.

use super::*;

#[cfg(any(feature = "paint", test))]
use octara_core::model::paint::{Path, PathStyle, Transform};

#[cfg(feature = "paint")]
#[derive(Default)]
pub(crate) struct AttachmentPlacement {
    pub clip: Option<(Rect, [bool; 2])>,
    pub positions: Vec<(usize, Rect)>,
}

#[cfg(any(feature = "paint", test))]
pub(crate) trait TextSink {
    fn push_clip(&mut self, rect: Rect, axes: [bool; 2]);
    fn pop_clip(&mut self);
    fn box_fill(&mut self, rect: Rect, radii: [f32; 4], fill: Option<Color>, border: Option<Color>);
    fn path(&mut self, path: &Path, style: &PathStyle, transform: Transform, color: Color);
    fn glyphs(&mut self, glyphs: GlyphRun, inherits_foreground: bool);
}

impl TextEngine {
    #[cfg(any(feature = "paint", test))]
    pub(crate) fn emit_text(&self, tree: &Tree, node: NodeId, window_active: bool, band: Option<&TextBand>, sink: &mut impl TextSink) {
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
            if window_active { theme_color(ColorToken::Selection) } else { ColorToken::LabelTertiary.alpha(0.28).resolve(theme).0 }
        };
        let presentation = &text.presentation;
        let lines = band.map_or(presentation.lines.as_ref(), |band| &presentation.lines[band.lines.clone()]);
        let includes = |rect| band.is_none_or(|band| band.contains(rect));
        let clip = text.clip.filter(|_| !text.scrolls);
        if let Some((rect, axes)) = clip {
            sink.push_clip(rect, axes);
        }
        let range_rects = |range| geometry::range_rects(lines, &range).into_iter().map(|rect| geometry::translate(rect, origin));
        for (index, (range, span)) in rich.iter().enumerate() {
            let fill = span.background.map(|color| color.resolve(theme).0);
            let border = span.border_color.map(|color| color.resolve(theme).0);
            if fill.is_none() && border.is_none() {
                continue;
            }
            let brush = u16::try_from(index + 1).unwrap_or(0);
            let rects = text.presentation.span_rects(range, brush, nonnegative(span.padding_y));
            for rect in rects.map(|rect| geometry::translate(rect, origin)).filter(|&rect| includes(rect)) {
                sink.box_fill(rect, [nonnegative(span.radius); 4], fill, border);
            }
        }
        let pills = || {
            text.presentation.pills.iter().filter_map(|paint| {
                let InlineContent::Pill(pill) = &attachments.get(paint.index)?.content else { return None };
                let rect = geometry::translate(paint.rect, origin);
                (!rect.is_empty() && includes(rect)).then_some((paint, pill, rect, pill.style.normalized()))
            })
        };
        for (_, _, rect, style) in pills() {
            let fill = style.background.map(|color| color.resolve(theme).0);
            let border = style.border_color.map(|color| color.resolve(theme).0);
            if fill.is_some() || border.is_some() {
                sink.box_fill(rect, rect.corner_radii([style.radius; 4]), fill, border);
            }
        }
        let mut selected = None;
        if let Some(editor) = editor {
            let displayed = editor.composition().map_or(editor.value(), |composition| composition.text());
            if displayed.is_empty() {
                foreground = theme_color(ColorToken::LabelSecondary);
            }
            if tree.focus() == Some(node) {
                let selection = editor.composition().map_or_else(|| Some(editor.selection()), |composition| composition.selection());
                if let Some((a, b)) = selection
                    && a != b
                {
                    selected = Some(a.min(b)..a.max(b));
                }
                if let Some(composition) = editor.composition() {
                    let marked = composition.marked();
                    let mut underline = |range, thickness: f32| {
                        for rect in range_rects(range) {
                            let height = thickness.min(rect.h);
                            sink.box_fill(Rect::new(rect.x, rect.bottom() - height, rect.w, height), [0.0; 4], Some(foreground), None);
                        }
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
        } else {
            selected = doc_selection(tree, node);
        }
        if let Some(range) = selected {
            for rect in range_rects(range).filter(|&rect| includes(rect)) {
                sink.box_fill(rect, [0.0; 4], Some(selection_color()), None);
            }
        }
        let color = |index| brush(rich, index).and_then(|span| span.color).map_or(foreground, |color| color.resolve(theme).0);
        let runs = match band {
            Some(band) if band.lines.is_empty() => &[][..],
            Some(band) if presentation.line_runs.len() == presentation.lines.len() => {
                let start = presentation.line_runs[band.lines.start].start;
                let end = presentation.line_runs[band.lines.end - 1].end;
                &presentation.glyphs[start..end]
            }
            _ => &presentation.glyphs,
        };
        for run in runs {
            sink.glyphs(
                run.glyph_run(node, color(run.paint.brush), origin),
                foreground == text_color && brush(rich, run.paint.brush).is_none_or(|span| span.color.is_none()),
            );
        }
        for (paint, pill, rect, style) in pills() {
            let range_start = attachments[paint.index].range.start;
            let color = style
                .color
                .or_else(|| rich.iter().rev().filter(|(range, _)| range.contains(&range_start)).find_map(|(_, span)| span.color))
                .map_or(text_color, |color| color.resolve(theme).0);
            if let Some(icon) = &pill.icon {
                let y = rect.y + (rect.h - style.size) * 0.5;
                crate::icon::each_shape(icon, Rect::new(rect.x + style.padding_x, y, style.size, style.size), |path, style, transform| {
                    sink.path(path, style, transform, color);
                });
            }
            for run in &paint.glyphs {
                sink.glyphs(run.glyph_run(node, color, origin), false);
            }
        }
        for line in &text.presentation.decorations {
            let rect = geometry::translate(line.rect, origin);
            if includes(rect) {
                sink.box_fill(rect, [0.0; 4], Some(color(line.brush)), None);
            }
        }
        if clip.is_some() {
            sink.pop_clip();
        }
    }

    #[cfg(feature = "paint")]
    pub(crate) fn attachments(&self, node: NodeId, band: Option<&TextBand>) -> AttachmentPlacement {
        let Some(text) = self.projected.get(node).map(|projected| &projected.paint) else { return AttachmentPlacement::default() };
        let positions = text
            .presentation
            .attachments
            .iter()
            .map(|&(index, rect)| (index, geometry::translate(rect, text.local_origin)))
            .filter(|&(_, rect)| band.is_none_or(|band| band.contains(rect)))
            .collect();
        AttachmentPlacement { clip: text.clip.filter(|_| !text.scrolls), positions }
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

    #[cfg(feature = "paint")]
    pub(crate) fn emit_canvas_text(
        &mut self,
        source: NodeId,
        text: &CanvasText,
        mut style: TextStyle,
        color: Color,
        sink: &mut impl TextSink,
    ) {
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
            Align::Start | Align::Stretch => 0.0,
            Align::Center => extent * 0.5,
            Align::End => extent,
        };
        let origin =
            Point::new(text.at.x - shift(text.align, presentation.size.width), text.at.y - shift(text.valign, presentation.size.height));
        for run in &presentation.glyphs {
            sink.glyphs(run.glyph_run(source, color, origin), false);
        }
        for line in &presentation.decorations {
            sink.box_fill(geometry::translate(line.rect, origin), [0.0; 4], Some(color), None);
        }
    }
}

#[cfg(any(feature = "paint", test))]
fn brush(rich: &[(Range<usize>, RichSpan)], brush: u16) -> Option<RichSpan> {
    brush.checked_sub(1).and_then(|index| rich.get(usize::from(index))).map(|(_, span)| *span)
}
