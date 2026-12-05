mod chrome;
mod image;
pub(crate) use image::image_pixels;

use crate::cell::{self, Cell, Grid};
use crate::compositor::{HitGrid, OpacityStack, ScissorStack};
use crate::effects::Effects;
use crate::measure::{CellTextMeasure, TextPlacement, UnitScale};
use octara::tui::{BorderStyle, CellEffectHint, UnderlineStyle};
use octara_core::model::geometry::{Point, Rect};
use octara_core::model::semantics::Checked;
use octara_core::model::text::Wrap;
use octara_core::model::theme::{Color, TerminalBorder};
use octara_core::runtime::layout::{LayoutKernel, TextMeasure};
use octara_core::tree::{NodeFlags, NodeId, NodeKind, Tree};

#[derive(Clone, Copy)]
pub(crate) struct Mapping {
    pub scale: UnitScale,
    pub top: usize,
}

impl Mapping {
    pub(crate) fn point(self, x: f32, y: f32) -> (i32, i32) {
        ((x / self.scale.x()).round() as i32, (y / self.scale.y()).round() as i32 - self.top as i32)
    }

    pub(crate) fn logical(self, x: usize, y: usize) -> Point {
        Point::new((x as f32 + 0.5) * self.scale.x(), ((y + self.top) as f32 + 0.5) * self.scale.y())
    }

    pub(crate) fn area(self, rect: Rect) -> Area {
        let (x, y) = self.point(rect.x, rect.y);
        let (right, bottom) = self.point(rect.right(), rect.bottom());
        Area { x, y, right, bottom }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: i32,
    pub y: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub(crate) fn nonempty(self) -> bool {
        self.x < self.right && self.y < self.bottom
    }

    pub(crate) fn intersect(self, other: Self) -> Self {
        Self { x: self.x.max(other.x), y: self.y.max(other.y), right: self.right.min(other.right), bottom: self.bottom.min(other.bottom) }
    }

    fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right && y >= self.y && y < self.bottom
    }
}

pub(crate) struct Raster<'a> {
    pub tree: &'a Tree,
    pub layout: &'a LayoutKernel,
    pub measure: &'a mut CellTextMeasure,
    pub grid: &'a mut Grid,
    pub mapping: Mapping,
    pub canvas: Color,
    pub monochrome: bool,
    #[cfg(feature = "inline-images")]
    pub kitty_images: bool,
    pub hits: Option<&'a mut HitGrid>,
    pub effects: Option<&'a Effects>,
    pub selection: &'a [(NodeId, std::ops::Range<usize>)],
}

impl Raster<'_> {
    pub(crate) fn paint(&mut self) {
        let screen = Area { x: 0, y: 0, right: self.grid.cols as i32, bottom: self.grid.rows as i32 };
        if let Some(hits) = &mut self.hits {
            hits.begin(self.grid);
        }
        for root in [self.tree.root(), self.tree.overlay_root()] {
            self.visit(root, ScissorStack::new(screen), OpacityStack::OPAQUE);
        }
    }

    fn clip(&self, node: NodeId) -> Option<Rect> {
        if self.mapping.top == 0 {
            self.layout.clip(node)
        } else {
            self.layout.clip_in(
                node,
                Rect::new(
                    0.0,
                    self.mapping.top as f32 * self.mapping.scale.y(),
                    self.grid.cols as f32 * self.mapping.scale.x(),
                    self.grid.rows as f32 * self.mapping.scale.y(),
                ),
            )
        }
    }

    fn visit(&mut self, node: NodeId, scissor: ScissorStack, opacity: OpacityStack) {
        if !self.tree.is_shown(node) {
            return;
        }
        let visual = self.tree.visual(node);
        let flags = self.tree.node(node).map_or_default(|core| core.flags);
        let toggle = self.tree.semantics(node).and_then(|semantics| toggle_glyphs(flags, semantics.checked));
        let metadata = self.tree.cell_metadata(node);
        let effect = metadata.and_then(|_| self.effects?.amount(node));
        let fade = effect.filter(|(hint, _)| *hint == CellEffectHint::FadeOverlay).map_or(1.0, |(_, amount)| amount);
        let opacity = opacity.push(visual.opacity * fade);
        let (Some(rect), Some(clip)) = (self.layout.bounds(node), self.clip(node)) else { return };
        let bounds = self.mapping.area(rect);
        if metadata.is_some_and(|metadata| metadata.shadow) && opacity.current() > 0.0 {
            self.shadow(bounds, scissor.current(), opacity.current(), node);
        }
        let scissor = scissor.push(self.mapping.area(clip));
        let clip = scissor.current();
        let visible = bounds.intersect(clip);
        let damaged = visible.nonempty() && (visible.y..visible.bottom).any(|y| self.grid.touched(y as usize));
        if damaged {
            if let Some(hits) = &mut self.hits
                && node != self.tree.overlay_root()
                && !self.tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
                && (visual.opacity > 0.0 || effect.is_some())
            {
                hits.cover(self.grid, visible, node);
            }
            let opacity = opacity.current();
            if opacity > 0.0 {
                let theme = self.tree.theme_at(node);
                let material = visual.material.map(|material| octara::preset::tui::material(theme, material));
                if let Some(color) =
                    visual.background.or_else(|| material.map(|material| material.fallback)).filter(|color| color.components[3] > 0.0)
                {
                    let color = alpha(color, opacity);
                    if visible.x < visible.right {
                        let opaque = (color.components[3] >= 1.0).then(|| cell::composite(color, 0, self.canvas));
                        for y in visible.y..visible.bottom {
                            if self.grid.touched(y as usize) {
                                let (y, left, right) = (y as usize, visible.x as usize, visible.right as usize);
                                if let Some(bg) = opaque {
                                    self.grid.opaque_background(y, left, right, bg);
                                } else {
                                    self.grid.tint(
                                        y,
                                        left..right,
                                        color,
                                        self.canvas,
                                        theme.palette.label,
                                        effect.is_some_and(|(hint, _)| hint == CellEffectHint::FadeOverlay) && !self.monochrome,
                                    );
                                }
                            }
                        }
                    }
                }
                let explicit = self
                    .layout
                    .geometry(node)
                    .is_some_and(|layout| layout.border.left + layout.border.right + layout.border.top + layout.border.bottom > 0.0);
                let border = metadata.and_then(|metadata| metadata.border).unwrap_or_else(|| {
                    match material.and_then(|material| material.terminal_border) {
                        Some(TerminalBorder::Rounded) => BorderStyle::Rounded,
                        Some(TerminalBorder::Single) => BorderStyle::Single,
                        None if explicit && visual.radius.iter().any(|&radius| radius > 0.0) => BorderStyle::Rounded,
                        None if explicit => BorderStyle::Single,
                        None => BorderStyle::None,
                    }
                });
                if border != BorderStyle::None {
                    let color = alpha(if visual.border.components[3] > 0.0 { visual.border } else { theme.palette.outline }, opacity);
                    self.outline(bounds, visible, color, border);
                    if !matches!(border, BorderStyle::LeftBar)
                        && let Some(title) = metadata.and_then(|metadata| metadata.title.as_ref())
                    {
                        self.title(bounds, visible, color, title);
                    }
                } else if flags.contains(NodeFlags::CELL_RULE) {
                    self.rule(bounds, visible, alpha(theme.palette.separator, opacity));
                }

                if let Some(frame) = metadata.and_then(|metadata| metadata.frame.as_deref()) {
                    let content = self.layout.content_bounds(node).map_or(bounds, |rect| self.mapping.area(rect));
                    self.frame_buffer(frame, content, visible.intersect(content), opacity);
                }

                if let Some(glyphs) = toggle {
                    let fg_color = alpha(theme.palette.accent, opacity);
                    let y = bounds.y + (bounds.bottom - bounds.y - 1) / 2;
                    if y >= visible.y && y < visible.bottom && self.grid.touched(y as usize) {
                        for (i, glyph) in glyphs.into_iter().enumerate() {
                            let x = bounds.x + i as i32;
                            if visible.contains(x, y) {
                                let bg = self.grid.cell(x as usize, y as usize).bg;
                                let fg = cell::composite(fg_color, bg, self.canvas);
                                self.grid.draw(x as usize, y as usize, glyph, 1, Cell { fg, bg, ..Cell::default() });
                            }
                        }
                    }
                } else if let Some(source) = CellTextMeasure::source(self.tree, node) {
                    self.text(node, &source, clip.intersect(inner_border(bounds, border)), opacity);
                } else if let Some(image) = image_pixels(self.tree, node) {
                    #[cfg(feature = "inline-images")]
                    let fallback = !self.kitty_images;
                    #[cfg(not(feature = "inline-images"))]
                    let fallback = true;
                    if fallback && let Some(content) = self.layout.content_bounds(node) {
                        self.draw_image(image, self.mapping.area(content), visible, opacity);
                    }
                } else if self.tree.node(node).is_some_and(|core| matches!(core.kind, NodeKind::Icon | NodeKind::Image | NodeKind::Media)) {
                    let label = self.tree.semantics(node).and_then(|semantics| semantics.label.as_deref()).unwrap_or("◇");
                    if let Some(glyph) = label.get(..label.char_indices().nth(1).map_or(label.len(), |(index, _)| index))
                        && visible.contains(bounds.x, bounds.y)
                        && self.grid.touched(bounds.y as usize)
                    {
                        let (glyph, width) = self.measure.policy.glyph(glyph);
                        let (glyph, width) = if bounds.x + width as i32 > visible.right { (" ", 1) } else { (glyph, width) };
                        let fg = cell::composite(alpha(visual.text, opacity), 0, self.canvas);
                        self.grid.draw(bounds.x as usize, bounds.y as usize, glyph, width, Cell { fg, ..Cell::default() });
                    }
                }
            }
        }
        if toggle.is_none() && opacity.current() > 0.0 {
            for child in self.tree.paint_children(node).filter(|&child| child != self.tree.overlay_root()) {
                self.visit(child, scissor, opacity);
            }
        }
        if damaged
            && let Some((CellEffectHint::StatusPulse, amount)) = effect
            && amount > 0.0
        {
            let theme = self.tree.theme_at(node);
            let tint = theme.palette.accent.with_alpha(amount);
            for y in visible.y as usize..visible.bottom as usize {
                if self.grid.touched(y) {
                    self.grid.tint(y, visible.x as usize..visible.right as usize, tint, self.canvas, theme.palette.label, true);
                }
            }
        }
        // Children can overlap a material's one-cell outline when a shared
        // component authored only a fractional pixel inset.
        if let Some(ring) = self.tree.visual(node).ring.filter(|ring| ring.color.components[3] > 0.0)
            && damaged
            && opacity.current() > 0.0
        {
            if (toggle.is_some() || bounds.bottom == bounds.y + 1) && visible.nonempty() {
                for y in visible.y..visible.bottom {
                    if self.grid.touched(y as usize) {
                        self.grid.emphasize(y as usize, visible.x as usize, visible.right as usize);
                    }
                }
            } else {
                self.outline(bounds, visible, alpha(ring.color, opacity.current()), BorderStyle::Rounded);
                if self.monochrome && visible.nonempty() {
                    for y in visible.y..visible.bottom {
                        if self.grid.touched(y as usize) {
                            if y == bounds.y || y == bounds.bottom - 1 {
                                self.grid.emphasize(y as usize, visible.x as usize, visible.right as usize);
                            } else {
                                for x in [bounds.x, bounds.right - 1] {
                                    if visible.contains(x, y) {
                                        self.grid.emphasize(y as usize, x as usize, x as usize + 1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn rule(&mut self, rect: Area, visible: Area, color: Color) {
        let vertical = rect.bottom - rect.y > rect.right - rect.x;
        let edges = if vertical { 5 } else { 10 };
        for y in visible.y..visible.bottom {
            if !self.grid.touched(y as usize) {
                continue;
            }
            for x in visible.x..visible.right {
                let fg = cell::composite(color, self.grid.cell(x as usize, y as usize).bg, self.canvas);
                self.grid.border(x as usize, y as usize, edges, BorderStyle::Single, fg);
            }
        }
    }

    fn shadow(&mut self, bounds: Area, clip: Area, opacity: f32, node: NodeId) {
        if self.monochrome || !bounds.nonempty() {
            return;
        }
        let clip = clip.intersect(Area { x: 0, y: 0, right: self.grid.cols as i32, bottom: self.grid.rows as i32 });
        let shadow = Color::new([0.0, 0.0, 0.0, 0.18 * opacity]);
        let text = self.tree.theme_at(node).palette.label;
        for area in [
            Area { x: bounds.right, y: bounds.y + 1, right: bounds.right + 1, bottom: bounds.bottom },
            Area { x: bounds.x + 1, y: bounds.bottom, right: bounds.right + 1, bottom: bounds.bottom + 1 },
        ] {
            let area = area.intersect(clip);
            if area.nonempty() {
                for y in area.y as usize..area.bottom as usize {
                    if self.grid.touched(y) {
                        self.grid.tint(y, area.x as usize..area.right as usize, shadow, self.canvas, text, false);
                    }
                }
            }
        }
    }

    fn text(&mut self, node: NodeId, source: &crate::measure::Source<'_>, clip: Area, opacity: f32) {
        let Some(content) = self.layout.content_bounds(node) else { return };
        let clip = clip.intersect(self.mapping.area(content));
        if !clip.nonempty() {
            return;
        }
        let offset = self.layout.scroll_offset(node);
        let style = self.tree.text_style(node);
        let visual = self.tree.visual(node);
        let theme = self.tree.theme_at(node);
        let scale = self.mapping.scale;
        let editor = self.tree.editor(node);
        let selection = editor
            .and_then(|editor| editor.displayed_selection())
            .filter(|(a, b)| a != b && !source.placeholder)
            .map(|(a, b)| a.min(b)..a.max(b))
            .or_else(|| self.selection.iter().find(|(text, _)| *text == node).map(|(_, range)| range.clone()));
        let runs = self.tree.text(node).map_or_else(|| editor.map_or(&[][..], |editor| editor.decorations()), |slot| &slot.runs);
        let links = self.tree.text(node).map_or(&[][..], |slot| &slot.links);
        let lines = self.measure.lines(node, source, content.w);
        let placement = TextPlacement::new(self.tree, node, lines, content.w, scale, source.placeholder);
        let (left, top) = self.mapping.point(content.x - offset.x, content.y - offset.y);
        let min_row = (clip.y - top).max(0) as usize;
        let first = lines.clusters.partition_point(|cluster| cluster.row < min_row);
        let mut base_attrs =
            attrs(style.weight, style.italic, style.underline, style.strike) | if source.placeholder { cell::DIM } else { 0 };
        if let Some(underline) = self.tree.cell_metadata(node).and_then(|metadata| metadata.underline) {
            base_attrs |= match underline.style {
                UnderlineStyle::Straight => cell::STRAIGHT_UNDERLINE,
                UnderlineStyle::Curly => cell::CURLY_UNDERLINE,
                UnderlineStyle::Dotted => cell::DOTTED_UNDERLINE,
                UnderlineStyle::Dashed => cell::DASHED_UNDERLINE,
            };
            if let Some(color) = underline.color {
                let color = cell::composite(alpha(color.resolve(theme).0, opacity), 0, self.canvas);
                base_attrs |= self.grid.add_underline_color(color);
            }
        }
        let bg_color = theme.palette.selection;
        let base_fg = alpha(visual.text, opacity);
        let solid_base = (base_fg.components[3] >= 1.0).then(|| cell::composite(base_fg, 0, self.canvas));
        let single_run = match runs {
            [(range, span)] => Some((
                range,
                span.color.map(|color| color.resolve(theme).0),
                span.background.map(|color| alpha(color.resolve(theme).0, opacity)),
                self::attrs(span.weight.unwrap_or_default(), span.italic, span.underline, span.strike),
            )),
            _ => None,
        };
        let mut marks = self.tree.has_search_marks().then(|| self.tree.search_marks(node).peekable());

        let mut foreground = None;
        let mut previous_row = usize::MAX;
        let mut row_origin = 0;
        let mut touched = false;
        for (index, cluster) in lines.clusters[first..].iter().enumerate() {
            let y = top + cluster.row as i32;
            if previous_row != cluster.row {
                if y >= clip.bottom || style.max_lines.is_some_and(|n| cluster.row >= usize::from(n)) {
                    break;
                }
                previous_row = cluster.row;
                row_origin = left + placement.row_origin(lines, cluster.row);
                touched = self.grid.touched(y as usize);
            }
            if cluster.width == 0 || !touched {
                continue;
            }
            let index = first + index;
            let x = row_origin + cluster.col as i32;
            if !clip.contains(x, y) {
                continue;
            }
            let (mut glyph, mut width) = (cluster.glyph.text(source.text, cluster), cluster.width);
            if x + width as i32 > clip.right {
                (glyph, width) = (" ", 1);
            } else if style.wrap == Wrap::Truncate
                && x + width as i32 == clip.right
                && lines.clusters.get(index + 1).is_some_and(|next| next.row == cluster.row)
            {
                (glyph, width) = ("…", 1);
            }
            let mut fg = visual.text;
            let mut bg = self.grid.cell(x as usize, y as usize).bg;
            let mut attrs = base_attrs;
            if let Some((range, text, background, style)) = &single_run {
                if range.contains(&cluster.byte) {
                    fg = text.unwrap_or(fg);
                    if let Some(color) = background {
                        bg = cell::composite(*color, bg, self.canvas);
                    }
                    attrs |= style;
                }
            } else {
                for (_, span) in runs.iter().filter(|(range, _)| range.contains(&cluster.byte)) {
                    if let Some(color) = span.color {
                        fg = color.resolve(theme).0;
                    }
                    if let Some(color) = span.background {
                        bg = cell::composite(alpha(color.resolve(theme).0, opacity), bg, self.canvas);
                    }
                    attrs |= self::attrs(span.weight.unwrap_or_default(), span.italic, span.underline, span.strike);
                }
            }
            if let Some(marks) = &mut marks {
                while marks.peek().is_some_and(|mark| mark.target.bytes.end <= cluster.byte) {
                    marks.next();
                }
                if let Some(mark) = marks.peek().filter(|mark| mark.target.bytes.start < cluster.end) {
                    bg = cell::composite(mark.color, bg, self.canvas);
                    attrs |= if mark.active { cell::BOLD | cell::REVERSE } else { cell::UNDERLINE };
                }
            }
            if selection.as_ref().is_some_and(|range| range.contains(&cluster.byte)) {
                bg = cell::composite(bg_color, bg, self.canvas);
                attrs |= cell::REVERSE;
            }
            let link = links.iter().find_map(|&id| {
                let link = self.tree.link(id)?;
                (link.range.contains(&cluster.byte) && link.navigation_href().is_some()).then_some((id, link))
            });
            let flags = link.map_or(0, |(_, link)| self.grid.add_link(&link.href));
            if let Some((id, _)) = link
                && let Some(hits) = &mut self.hits
                && !self.tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
            {
                hits.cover(self.grid, Area { x, y, right: x + width as i32, bottom: y + 1 }, id);
            }
            let fg = if let Some(packed) = solid_base.filter(|_| fg == visual.text) {
                packed
            } else if let Some((color, background, packed)) = foreground
                && color == fg
                && background == bg
            {
                packed
            } else {
                let packed = cell::composite(alpha(fg, opacity), bg, self.canvas);
                foreground = Some((fg, bg, packed));
                packed
            };
            self.grid.draw(x as usize, y as usize, glyph, width, Cell { fg, bg, attrs, flags, ..Cell::default() });
        }
    }
}

fn toggle_glyphs(flags: NodeFlags, checked: Option<Checked>) -> Option<[&'static str; 4]> {
    if flags.contains(NodeFlags::CHECKBOX_STYLE) {
        return Some(match checked.unwrap_or_default() {
            Checked::Unchecked => ["[", " ", "]", " "],
            Checked::Checked => ["[", "✓", "]", " "],
            Checked::Mixed => ["[", "−", "]", " "],
        });
    }
    flags.contains(NodeFlags::SWITCH_STYLE).then_some(if checked == Some(Checked::Checked) {
        ["[", " ", "●", "]"]
    } else {
        ["[", "●", " ", "]"]
    })
}

fn inner_border(rect: Area, border: BorderStyle) -> Area {
    if border == BorderStyle::LeftBar {
        Area { x: rect.x + 1, ..rect }
    } else if border != BorderStyle::None && rect.right - rect.x > 2 && rect.bottom - rect.y > 2 {
        Area { x: rect.x + 1, y: rect.y + 1, right: rect.right - 1, bottom: rect.bottom - 1 }
    } else {
        rect
    }
}

fn alpha(color: Color, opacity: f32) -> Color {
    color.with_alpha(color.components[3] * opacity)
}

pub(crate) fn attrs(weight: u16, italic: bool, underline: bool, strike: bool) -> u16 {
    (u16::from(weight >= 600) * cell::BOLD)
        | (u16::from(italic) * cell::ITALIC)
        | (u16::from(underline) * cell::UNDERLINE)
        | (u16::from(strike) * cell::STRIKE)
}

pub(crate) fn caret(tree: &Tree, layout: &LayoutKernel, measure: &mut CellTextMeasure, node: NodeId) -> Option<Rect> {
    let content = layout.content_bounds(node)?;
    let caret = measure.editor_caret(tree, node, content.w)?;
    let scroll = layout.scroll_offset(node);
    Some(Rect::new(content.x + caret.x - scroll.x, content.y + caret.y - scroll.y, caret.w, caret.h))
}

pub(crate) fn hit(tree: &Tree, layout: &LayoutKernel, node: NodeId, pos: Point) -> Option<NodeId> {
    if !tree.is_shown(node) || !layout.clip(node)?.contains(pos) {
        return None;
    }
    let inside = layout.bounds(node)?.contains(pos);
    tree.paint_children(node)
        .rev()
        .filter(|&child| child != tree.overlay_root())
        .find_map(|child| hit(tree, layout, child, pos))
        .or_else(|| (inside && !tree.node(node)?.flags.contains(NodeFlags::POINTER_EVENTS_NONE)).then_some(node))
}
