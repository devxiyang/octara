//! Editor measurement, scrolling, caret and selection geometry.

use super::{Document, Presentation, TextEngine, doc_selection, geometry, leaf_origin, scrolled_editor_origin};
use super::{
    document::{BlockWindow, CachedPresentation},
    line_block::LineLayout,
};
use octara_core::model::geometry::{Point, Rect, Size, Vec2};
use octara_core::model::text::TextGeometry;
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{NodeId, Tree};
use std::{ops::Range, sync::Arc};

const INPUT_WIDTH: f32 = 160.0;

impl TextEngine {
    pub(crate) fn measure_for_layout(&mut self, tree: &Tree, node: NodeId, known: Option<f32>, width: Option<f32>) -> Option<Size> {
        if self.layout_time.is_some() && (tree.editor(node).is_some() || tree.text(node).is_some()) {
            self.time_layout_work(|text| text.measure(tree, node, known, width))
        } else {
            self.measure(tree, node, known, width)
        }
    }

    pub(crate) fn measure(&mut self, tree: &Tree, node: NodeId, known: Option<f32>, width: Option<f32>) -> Option<Size> {
        if let Some(editor) = tree.editor(node) {
            let line_height = tree.text_style(node).line_height;
            if !editor.committed_attachments().is_empty() || !editor.committed_decorations().is_empty() {
                let (width, min, max) = if editor.multiline {
                    (known.unwrap_or(INPUT_WIDTH), usize::from(editor.rows.0.max(1)), usize::from(editor.rows.1.max(editor.rows.0).max(1)))
                } else {
                    (INPUT_WIDTH, 1, 1)
                };
                let document = self.document(tree, node, true)?;
                let (measured, lines) = document.measure(Some(width), max, &mut self.shaper.wrap_scratch, &mut self.work);
                let height = (measured.height + min.saturating_sub(lines) as f32 * line_height).max(min as f32 * line_height);
                return Some(Size::new(width, height.ceil()));
            }
            if !editor.multiline {
                return Some(Size::new(INPUT_WIDTH, line_height));
            }
            let width = known.unwrap_or(INPUT_WIDTH);
            let min = usize::from(editor.rows.0.max(1));
            let max = usize::from(editor.rows.1.max(editor.rows.0).max(1));
            if min == max || (!editor.is_secure() && editor.rope().line_breaks() >= max - 1) {
                return Some(Size::new(width, (max as f32 * line_height).ceil()));
            }
            let document = self.document(tree, node, true)?;
            let lines = if let Some(blocks) = &document.blocks {
                blocks.layout(self, document.style, Some(width)).count
            } else {
                document.measure(Some(width), max, &mut self.shaper.wrap_scratch, &mut self.work).1
            };
            return Some(Size::new(width, (lines.clamp(min, max) as f32 * line_height).ceil()));
        }
        let static_text = tree.text(node)?;
        if static_text.text.is_empty() && static_text.attachments.is_empty() {
            return Some(Size::default());
        }
        let document = self.document(tree, node, false)?;
        let size = if let Some(blocks) = &document.blocks {
            blocks.layout(self, document.style, width).size
        } else {
            document.measure(width, usize::MAX, &mut self.shaper.wrap_scratch, &mut self.work).0
        };
        Some(Size::new(size.width.ceil(), size.height.ceil()))
    }

    pub(super) fn node_presentation(&mut self, tree: &Tree, node: NodeId, width: f32) -> Option<Arc<Presentation>> {
        self.presentation_for(tree, node, width, None)
    }

    pub(super) fn viewport_presentation(
        &mut self,
        tree: &Tree,
        layout: &LayoutKernel,
        node: NodeId,
        width: f32,
    ) -> Option<Arc<Presentation>> {
        self.presentation_for(tree, node, width, Some(layout))
    }

    fn presentation_for(&mut self, tree: &Tree, node: NodeId, width: f32, viewport: Option<&LayoutKernel>) -> Option<Arc<Presentation>> {
        let document = self.document(tree, node, false)?;
        let window = document.blocks.as_ref().zip(viewport).map(|(blocks, viewport)| {
            let layout = blocks.layout(self, document.style, Some(width));
            let range = viewport.content_bounds(node).zip(viewport.clip(node)).map_or(0..0, |(content, clip)| {
                let (effective, origin) = if tree.editor(node).is_some() {
                    (content.intersect(&clip), content.y - viewport.visual_scroll_offset(node).y)
                } else {
                    (clip, leaf_origin(tree, node, content, layout.size.height).y)
                };
                let y = effective.y - origin;
                let (ahead_min, ahead_max) = scroll_span(tree, viewport, node);
                blocks.visible(&layout, y - effective.h + ahead_min.y, y + 2.0 * effective.h + ahead_max.y)
            });
            BlockWindow { range, layout }
        });
        let range = window.as_ref().map(|window| &window.range);
        let cache = self.documents.get(node).expect("document cache");
        if let Some(cached) = cache
            .presentation
            .as_ref()
            .filter(|cached| cached.width == width && cached.window.as_ref().map(|window| &window.range) == range)
        {
            return Some(cached.value.clone());
        }
        if document.blocks.is_some() && window.is_none() {
            return None;
        }
        let value = Arc::new(if let Some((blocks, window)) = document.blocks.as_ref().zip(window.as_ref()) {
            blocks.present(self, document.style, width, &window.layout, window.range.clone())
        } else {
            self.present(&document, Some(width))
        });
        self.work.presentations_built += 1;
        self.documents.get_mut(node).expect("document cache").presentation =
            Some(CachedPresentation { width, window, value: value.clone() });
        Some(value)
    }

    pub(crate) fn editor_scroll_range(&mut self, tree: &Tree, node: NodeId, width: f32, height: f32) -> f32 {
        if let Some(document) = self.document(tree, node, false)
            && let Some(blocks) = &document.blocks
        {
            return (blocks.layout(self, document.style, Some(width)).size.height - height).max(0.0);
        }
        self.node_presentation(tree, node, width).map_or(0.0, |text| (text.size.height - height).max(0.0))
    }

    pub(crate) fn editor_caret_in_content(&mut self, tree: &Tree, node: NodeId, width: f32) -> Option<Rect> {
        let editor = tree.editor(node)?;
        let (_, at) = editor.composition().map_or_else(|| Some(editor.selection()), |composition| composition.selection())?;
        let document = self.document(tree, node, false)?;
        if let Some(blocks) = &document.blocks {
            let layout = blocks.layout(self, document.style, Some(width));
            let logical = blocks.logical_at_byte(at);
            let line = blocks.present(self, document.style, width, &layout, logical..logical + 1);
            return geometry::caret(&line.lines, at);
        }
        let text = self.node_presentation(tree, node, width)?;
        geometry::caret(&text.lines, at)
    }

    pub(crate) fn link_bounds_in(&mut self, tree: &Tree, node: NodeId, range: &Range<usize>, content: Rect) -> Option<Rect> {
        let text = self.node_presentation(tree, node, content.w)?;
        let bounds = geometry::union(text.range_rects(range, None))?;
        Some(geometry::translate(bounds, leaf_origin(tree, node, content, text.size.height)))
    }

    pub(super) fn editor_origin(
        &self,
        tree: &Tree,
        node: NodeId,
        content: Rect,
        presentation: &Presentation,
        caret: Option<Rect>,
    ) -> Point {
        let mut origin = Point::new(content.x, content.y);
        if tree.editor(node).is_some_and(|editor| !editor.multiline) {
            origin.y += ((content.h - presentation.size.height) * 0.5).max(0.0);
            let current =
                self.projected.get(node).and_then(|previous| Some(previous.paint.clip?.0.x - previous.paint.local_origin.x)).unwrap_or(0.0);
            let max = (presentation.size.width + 1.0 - content.w).max(0.0);
            let (low, high) = caret.map_or((0.0, max), |caret| {
                let low = (caret.right() - content.w).clamp(0.0, max);
                (low, caret.x.clamp(low, max))
            });
            origin.x -= current.clamp(low, high);
        }
        origin
    }

    pub(crate) fn caret_in(&mut self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        if tree.focus() != Some(node) {
            return None;
        }
        let content = layout.content_bounds(node)?;
        let presentation = self.viewport_presentation(tree, layout, node, content.w)?;
        let caret = self.editor_caret_in_content(tree, node, content.w)?;
        let origin = scrolled_editor_origin(layout, node, self.editor_origin(tree, node, content, &presentation, Some(caret)));
        let rect = geometry::translate(caret, origin).intersect(&content);
        let rect = layout.child_clip(node).map_or(rect, |clip| rect.intersect(&clip));
        (!rect.is_empty()).then_some(rect)
    }

    pub(crate) fn selection_rect_in(&mut self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        if let Some(editor) = tree.editor(node) {
            if tree.focus() != Some(node) {
                return None;
            }
            let (anchor, caret) = editor.composition().map_or_else(|| Some(editor.selection()), |composition| composition.selection())?;
            if anchor == caret {
                return None;
            }
            let content = layout.content_bounds(node)?;
            let presentation = self.viewport_presentation(tree, layout, node, content.w)?;
            let caret_rect = self.editor_caret_in_content(tree, node, content.w);
            let origin = scrolled_editor_origin(layout, node, self.editor_origin(tree, node, content, &presentation, caret_rect));
            let clip = layout.child_clip(node).map_or(content, |clip| content.intersect(&clip));
            return geometry::union(
                presentation
                    .range_rects(&(anchor.min(caret)..anchor.max(caret)), None)
                    .into_iter()
                    .map(|rect| geometry::translate(rect, origin).intersect(&clip))
                    .filter(|rect| !rect.is_empty()),
            );
        }
        let ranges = if let Some(selection) = tree.doc_selection(node) {
            tree.selected_text_ranges(node, selection)?
        } else {
            vec![(node, doc_selection(tree, node)?)]
        };
        geometry::union(ranges.into_iter().filter_map(|(node, range)| {
            let content = layout.content_bounds(node)?;
            let text = self.viewport_presentation(tree, layout, node, content.w)?;
            let bounds = geometry::union(text.range_rects(&range, None))?;
            let bounds = geometry::translate(bounds, leaf_origin(tree, node, content, text.size.height));
            let bounds = layout.child_clip(node).map_or(bounds, |clip| bounds.intersect(&clip));
            (!bounds.is_empty()).then_some(bounds)
        }))
    }

    pub fn selection_rect(&self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        let selection = |node, range: Range<usize>| {
            let projected = self.projected.get(node)?;
            let paint = &projected.paint;
            let bounds = layout.bounds(node)?;
            let position = Point::new(bounds.x, bounds.y);
            let origin = paint.viewport_origin(layout, node);
            let origin = Point::new(position.x + origin.x, position.y + origin.y);
            let clip = if tree.editor(node).is_some() {
                paint.clip.map(|(clip, _)| geometry::translate(clip, position))
            } else {
                layout.child_clip(node)
            };
            geometry::union(
                paint
                    .presentation
                    .range_rects(&range, None)
                    .into_iter()
                    .map(|rect| {
                        let rect = geometry::translate(rect, origin);
                        clip.map_or(rect, |clip| rect.intersect(&clip))
                    })
                    .filter(|rect| !rect.is_empty()),
            )
        };
        if let Some(editor) = tree.editor(node) {
            if tree.focus() != Some(node) {
                return None;
            }
            let (a, b) = editor.composition().map_or_else(|| Some(editor.selection()), |composition| composition.selection())?;
            return (a != b).then(|| selection(node, a.min(b)..a.max(b))).flatten();
        }
        if let Some(document) = tree.doc_selection(node) {
            return geometry::union(
                tree.selected_text_ranges(node, document)?.into_iter().filter_map(|(node, range)| selection(node, range)),
            );
        }
        selection(node, doc_selection(tree, node)?)
    }

    pub fn local_caret(&self, node: NodeId) -> Option<Rect> {
        let paint = &self.projected.get(node)?.paint;
        let caret = geometry::translate(paint.caret?, paint.local_origin);
        let caret = if paint.scrolls { caret } else { paint.clip.map_or(caret, |(clip, _)| caret.intersect(&clip)) };
        (!caret.is_empty()).then_some(caret)
    }

    pub fn caret(&self, node: NodeId, layout: &LayoutKernel) -> Option<Rect> {
        let paint = &self.projected.get(node)?.paint;
        let caret = geometry::translate(paint.caret?, paint.viewport_origin(layout, node));
        let caret = paint.clip.map_or(caret, |(clip, _)| caret.intersect(&clip));
        let bounds = layout.bounds(node)?;
        (!caret.is_empty()).then(|| geometry::translate(caret, Point::new(bounds.x, bounds.y)))
    }

    pub fn scroll_clip(&self, node: NodeId) -> Option<Rect> {
        let paint = &self.projected.get(node)?.paint;
        paint.clip.filter(|_| paint.scrolls).map(|(clip, _)| clip)
    }

    pub fn editor_geometry(&self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<TextGeometry> {
        let geometry = self.geometry(node, layout)?;
        let Some((document, width, metrics)) = self.block_presentation(node) else { return Some(geometry) };
        let Some((_, caret)) = tree.editor(node).and_then(|editor| editor.displayed_selection()) else { return Some(geometry) };
        if geometry
            .lines
            .iter()
            .enumerate()
            .rfind(|(_, line)| line.range.start <= caret && caret <= line.range.end)
            .is_some_and(|(i, _)| i > 0 && i + 1 < geometry.lines.len())
        {
            return Some(geometry);
        }
        let blocks = document.blocks.as_ref()?;
        let mut scratch = Self::with_worker(self.worker.clone());
        let presentation = blocks.present(&mut scratch, document.style, width, metrics, blocks.near(blocks.logical_at_byte(caret)));
        Some(TextGeometry { lines: presentation.lines, ..geometry })
    }

    pub fn hit_text(&self, node: NodeId, layout: &LayoutKernel, point: Point) -> Option<(usize, usize)> {
        let geometry = self.geometry(node, layout)?;
        let y = point.y - geometry.origin.y;
        if let Some((document, width, metrics)) = self.block_presentation(node)
            && !geometry.lines.first().zip(geometry.lines.last()).is_some_and(|(first, last)| first.rect.y <= y && y < last.rect.bottom())
        {
            let blocks = document.blocks.as_ref()?;
            let row = blocks.logical_at_y(metrics, y);
            let mut scratch = Self::with_worker(self.worker.clone());
            let text = blocks.present(&mut scratch, document.style, width, metrics, row..row + 1);
            return geometry::hit_text(&TextGeometry { lines: text.lines, ..geometry }, point);
        }
        geometry::hit_text(&geometry, point)
    }

    pub fn vertical_byte(&self, node: NodeId, layout: &LayoutKernel, byte: usize, direction: i32, x: Option<f32>) -> Option<(usize, f32)> {
        let Some((document, width, metrics)) = self.block_presentation(node) else {
            return geometry::vertical_byte(&self.geometry(node, layout)?, byte, direction, x);
        };
        let blocks = document.blocks.as_ref()?;
        let logical = blocks.logical_at_byte(byte);
        let mut scratch = Self::with_worker(self.worker.clone());
        let source = blocks.present(&mut scratch, document.style, width, metrics, logical..logical + 1);
        let caret = geometry::caret(&source.lines, byte)?;
        let index = source.lines.iter().rposition(|line| line.range.start <= byte && byte <= line.range.end)?;
        let current = blocks.first_visual(metrics, logical) + index;
        let next = current.checked_add_signed(direction as isize).filter(|&next| next < metrics.count)?;
        let x = x.unwrap_or(caret.x);
        let target = blocks.logical_at_visual(metrics, next);
        let target_index = next - blocks.first_visual(metrics, target);
        let target =
            if target == logical { source } else { blocks.present(&mut scratch, document.style, width, metrics, target..target + 1) };
        Some((geometry::line_byte(target.lines.get(target_index)?, x), x))
    }

    pub(super) fn block_presentation(&self, node: NodeId) -> Option<(&Document, f32, &LineLayout)> {
        let cache = self.documents.get(node)?;
        let cached = cache.presentation.as_ref()?;
        Some((&cache.document, cached.width, &cached.window.as_ref()?.layout))
    }
}

pub(super) fn scroll_span(tree: &Tree, layout: &LayoutKernel, node: NodeId) -> (Vec2, Vec2) {
    let first = if tree.editor(node).is_some() && layout.scroll_range(node).is_some() { Some(node) } else { layout.scroll_ancestor(node) };
    // Scroll motion can advance on the compositor before the next projection. Cover
    // every row it can expose during the published trajectory.
    std::iter::successors(first, |&port| layout.scroll_ancestor(port))
        .filter_map(|port| {
            let active = tree.scroll(port)?.track?;
            let current = layout.visual_scroll_offset(port);
            let (min, max) = active.track.span(active.horizon_time);
            Some((
                Vec2::new((min.x - current.x).min(0.0), (min.y - current.y).min(0.0)),
                Vec2::new((max.x - current.x).max(0.0), (max.y - current.y).max(0.0)),
            ))
        })
        .fold((Vec2::default(), Vec2::default()), |(min, max), (lower, upper)| {
            (Vec2::new(min.x + lower.x, min.y + lower.y), Vec2::new(max.x + upper.x, max.y + upper.y))
        })
}
