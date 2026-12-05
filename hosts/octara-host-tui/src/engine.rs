#[cfg(all(unix, feature = "inspect"))]
#[path = "inspect/frame.rs"]
mod inspect_frame;

use crate::cell::Grid;
use crate::compositor::HitGrid;
use crate::effects::Effects;
use crate::history::{History, HistoryRows};
use crate::measure::TextPlacement;
use crate::raster::{self, Mapping, Raster};
use crate::screen::{Frame, Screen};
use crate::{Capabilities, CellTextMeasure, FrameWriter, ScreenMode, ScrollbackSink, TuiOptions};
use octara::tui::ConsoleLogSink;
use octara_core::model::geometry::{LayoutBox, Point, Rect, WindowViewport};
use octara_core::model::input::{ContactTarget, HostReply, Modifiers};
use octara_core::runtime::engine::{CommitOutput, HostEngine, ProjectError, ProjectFeedback, ScrollRange};
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{DirtyBitmap, NodeFlags, NodeId, RetiredNode, Tree, TreeDelta};
use std::{
    io,
    time::{Duration, Instant},
};

pub struct TuiHostEngine {
    layout: LayoutKernel,
    measure: CellTextMeasure,
    screen: Screen,
    grid: Grid,
    hits: HitGrid,
    effects: Effects,
    dirty: DirtyBitmap,
    damage: Vec<u64>,
    previous_damage: Vec<Rect>,
    all_dirty: bool,
    terminal: (usize, usize),
    mapping: Mapping,
    caret: Option<(NodeId, Rect)>,
    options: TuiOptions,
    capabilities: Capabilities,
    sink: ScrollbackSink,
    history: Option<Box<History>>,
    console: Option<ConsoleLogSink>,
    writer: Option<Box<dyn FrameWriter>>,
    active: bool,
    frame: u64,
    error: Option<io::Error>,
    failed_output: bool,
}

impl TuiHostEngine {
    pub fn new(options: TuiOptions, capabilities: Capabilities, sink: ScrollbackSink, writer: impl FrameWriter + 'static) -> Self {
        Self::create(options, capabilities, sink, Some(Box::new(writer)))
    }

    fn create(options: TuiOptions, capabilities: Capabilities, sink: ScrollbackSink, writer: Option<Box<dyn FrameWriter>>) -> Self {
        Self {
            layout: LayoutKernel::default(),
            measure: CellTextMeasure::new(capabilities.width(), options.units),
            screen: Screen::default(),
            grid: Grid::default(),
            hits: HitGrid::default(),
            effects: Effects::default(),
            dirty: DirtyBitmap::default(),
            damage: Vec::new(),
            previous_damage: Vec::new(),
            all_dirty: true,
            terminal: (1, 1),
            mapping: Mapping { scale: options.units, top: 0 },
            caret: None,
            options,
            capabilities,
            sink,
            history: None,
            console: None,
            writer,
            active: true,
            frame: 0,
            error: None,
            failed_output: false,
        }
    }

    pub(crate) fn offscreen(options: TuiOptions, capabilities: Capabilities) -> Self {
        Self::create(options, capabilities, ScrollbackSink::default(), None)
    }

    pub(crate) fn history_layout(&mut self) -> (&LayoutKernel, &mut CellTextMeasure) {
        (&self.layout, &mut self.measure)
    }

    pub fn take_error(&mut self) -> Option<io::Error> {
        self.error.take()
    }

    pub(crate) fn snapshot(&self) -> crate::testing::ScreenSnapshot {
        crate::testing::ScreenSnapshot::from_grid(&self.screen.grid)
    }

    pub fn exit_sequence(&self) -> Vec<u8> {
        if self.failed_output { Vec::new() } else { self.screen.exit(self.options) }
    }

    pub(crate) fn set_console(&mut self, console: ConsoleLogSink) {
        self.console = Some(console);
    }

    pub(crate) fn suspend(&mut self, work: &mut dyn FnMut()) -> io::Result<Option<(u16, u16)>> {
        let cleanup = self.exit_sequence();
        let writer = self.writer.as_mut().ok_or(io::ErrorKind::Unsupported)?;
        writer.suspend(&cleanup, work)
    }

    pub(crate) fn after_handoff(&mut self, cursor: Option<usize>) {
        self.all_dirty = true;
        self.screen.reset_after_handoff(cursor);
    }

    pub(crate) fn set_initial_cursor_row(&mut self, row: Option<usize>) {
        self.screen.anchor = row;
    }

    pub(crate) fn resize_from(&mut self, cursor: Option<usize>) {
        self.screen.resize_cursor = cursor;
    }

    pub(crate) fn pointer(&self, col: usize, row: usize) -> Option<Point> {
        let row = row.checked_sub(self.screen.anchor?)?;
        (row < self.screen.grid.rows && col < self.screen.grid.cols).then(|| self.mapping.logical(col, row))
    }

    pub(crate) fn wants_history(&self) -> bool {
        self.options.split_footer() && (self.sink.pending() || self.history.as_deref().is_some_and(History::pending))
    }

    pub(crate) fn set_palette(&mut self, palette: octara::tui::TuiPalette) {
        self.all_dirty |= self.capabilities.background != palette.background;
        self.capabilities.background = palette.background;
        self.capabilities.foreground = palette.foreground;
        self.capabilities.reported_scheme = palette.scheme;
    }

    pub(crate) fn pointer_shape(&self, tree: &Tree, col: usize, row: usize) -> octara::tui::TuiPointer {
        use octara::tui::TuiPointer;
        use octara_core::model::{input::CursorStyle, semantics::Role};
        let Some(hit) = self.pointer(col, row).and_then(|pos| self.hits.hit(pos, self.mapping)) else {
            return TuiPointer::Default;
        };
        std::iter::successors(Some(hit), |&node| tree.logical_parent(node))
            .find_map(|node| {
                let cursor = match tree.visual(node).cursor {
                    Some(CursorStyle::IBeam) => TuiPointer::Text,
                    Some(CursorStyle::ResizeLeftRight | CursorStyle::ResizeColumn) => TuiPointer::HorizontalResize,
                    Some(CursorStyle::ResizeUpDown | CursorStyle::ResizeRow) => TuiPointer::VerticalResize,
                    Some(CursorStyle::PointingHand) => TuiPointer::Link,
                    _ if tree.editor(node).is_some() => TuiPointer::Text,
                    _ if tree.link(node).is_some()
                        || tree.semantics(node).is_some_and(|slot| matches!(slot.role, Some(Role::Button | Role::Tab | Role::Link))) =>
                    {
                        TuiPointer::Link
                    }
                    _ => return None,
                };
                Some(cursor)
            })
            .unwrap_or_default()
    }

    pub(crate) fn wants_output(&self) -> bool {
        #[cfg(feature = "inline-images")]
        if self.active && self.screen.graphics.pending() {
            return true;
        }
        self.wants_history()
    }

    pub(crate) fn extent(&self, tree: &Tree) -> usize {
        let mut bottom = 0.0_f32;
        for root in [tree.root(), tree.overlay_root()] {
            for node in tree.paint_children(root).filter(|&node| node != tree.overlay_root() && tree.is_shown(node)) {
                if let Some(bounds) = self.layout.bounds(node) {
                    bottom = bottom.max(bounds.bottom());
                }
            }
        }
        (bottom / self.options.units.y()).round().max(1.0) as usize
    }

    fn live_limit(&self) -> usize {
        let rows = self.terminal.1;
        match self.options.screen {
            ScreenMode::AlternateScreen => rows,
            ScreenMode::SplitFooter { max_live_rows, .. } => rows.saturating_sub(1).max(1).min(usize::from(max_live_rows.max(1))),
            ScreenMode::MainScreen { height } => rows.saturating_sub(self.screen.main_anchor(rows, height)).min(usize::from(height.max(1))),
        }
    }

    fn paint(&mut self, tree: &Tree) {
        let desired = self.extent(tree);
        let rows = if self.writer.is_none() {
            desired
        } else if self.options.split_footer() {
            desired.min(self.live_limit())
        } else {
            self.live_limit()
        };
        let top = if self.writer.is_some() && self.options.split_footer() { desired.saturating_sub(rows) } else { 0 };
        let (cols, _) = self.terminal;
        if self.all_dirty || self.screen.grid.cols != cols || self.screen.grid.rows != rows || self.mapping.top != top {
            self.grid.reset(cols, rows, self.frame + 1);
        } else {
            self.damage.resize(rows.div_ceil(64), 0);
            self.damage.fill(0);
            let scale = self.options.units.y();
            for rect in self.previous_damage.iter().copied().chain(self.dirty.iter().filter_map(|node| {
                self.layout.bounds(node).map(|mut rect| {
                    if tree.cell_metadata(node).is_some_and(|metadata| metadata.shadow) {
                        rect.h += scale;
                    }
                    rect
                })
            })) {
                let first = ((rect.y / scale).floor() as usize).saturating_sub(top);
                let last = ((rect.bottom() / scale).ceil() as usize).saturating_sub(top).min(rows);
                for row in first..last {
                    self.damage[row / 64] |= 1 << (row % 64);
                }
            }
            self.grid.retain_rows(&self.screen.grid, &self.damage, self.frame + 1);
        }
        self.dirty.clear();
        self.previous_damage.clear();
        self.all_dirty = false;
        self.mapping.top = top;

        let canvas = self.capabilities.background.unwrap_or(tree.theme().palette.canvas);
        let selection: Vec<_> = tree
            .document_selections()
            .filter(|(_, [anchor, focus])| anchor != focus)
            .flat_map(|(region, selection)| tree.selected_text_ranges(region, selection).into_iter().flatten())
            .collect();
        let mut raster = Raster {
            tree,
            layout: &self.layout,
            measure: &mut self.measure,
            grid: &mut self.grid,
            mapping: self.mapping,
            canvas,
            monochrome: self.capabilities.color == crate::ColorTier::NoColor,
            #[cfg(feature = "inline-images")]
            kitty_images: self.capabilities.kitty_graphics,
            hits: self.options.mouse().then_some(&mut self.hits),
            effects: Some(&self.effects),
            selection: &selection,
        };
        raster.paint();
        self.caret = tree.focus().and_then(|node| Some((node, raster::caret(tree, &self.layout, &mut self.measure, node)?)));
    }

    fn link_at(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<NodeId> {
        let slot = tree.text(node)?;
        if slot.links.is_empty() {
            return None;
        }
        let content = self.layout.content_bounds(node)?;
        if !content.contains(pos) {
            return None;
        }
        let lines = self.measure.cached_at(node, content.w)?;
        let scale = self.options.units;
        let row = ((pos.y - content.y) / scale.y()).floor() as usize;
        let placement = TextPlacement::new(tree, node, lines, content.w, scale, false);
        let col = (pos.x - content.x) / scale.x() - placement.row_origin(lines, row) as f32;
        let byte = lines.cluster_at(row, col)?;
        slot.links
            .iter()
            .copied()
            .find(|&link| tree.link(link).is_some_and(|link| link.range.contains(&byte) && link.navigation_href().is_some()))
    }

    fn present(&mut self, tree: &Tree, viewport: WindowViewport) -> io::Result<bool> {
        let has_history = self.wants_history();
        if !self.active && !has_history {
            return Ok(false);
        }
        if has_history && self.history.is_none() {
            self.history = Some(Box::new(History::new(self.options, self.capabilities, viewport, tree.theme())?));
        }
        if self.active {
            self.paint(tree);
        } else {
            self.grid.reset(self.terminal.0, 1, self.frame + 1);
        }
        #[cfg(feature = "inline-images")]
        if self.capabilities.kitty_graphics && self.writer.is_some() {
            let rows = if self.active { self.grid.rows } else { 0 };
            self.screen.graphics.collect(tree, &self.layout, self.mapping, self.grid.cols, rows);
        }
        let caret = self.caret.filter(|_| self.active).and_then(|(node, rect)| {
            use octara::tui::TuiCaret;
            let shape = match tree.cell_metadata(node).and_then(|metadata| metadata.caret) {
                Some(TuiCaret::Bar) => crate::CursorShape::Bar,
                Some(TuiCaret::Block) => crate::CursorShape::Block,
                Some(TuiCaret::Hidden) => return None,
                None => self.options.cursor,
            };
            let (x, y) = self.mapping.point(rect.x, rect.y);
            (x >= 0 && y >= 0 && (x as usize) < self.grid.cols && (y as usize) < self.grid.rows).then_some((x as usize, y as usize, shape))
        });
        let tint = if self.options.tint_cursor
            && self.capabilities.color == crate::ColorTier::TrueColor
            && let Some((_, _, crate::CursorShape::Bar)) = caret
        {
            let accent = tree.theme_at(self.caret.expect("visible caret").0).palette.accent;
            Some(crate::cell::channels(crate::cell::composite(accent, 0, accent)))
        } else {
            None
        };
        let history = if has_history {
            self.history.as_mut().expect("history initialized").render(
                &self.sink,
                viewport,
                tree.theme(),
                self.options,
                self.capabilities,
            )?
        } else {
            HistoryRows::default()
        };
        if let Some(writer) = &mut self.writer {
            self.screen.present(
                &mut self.grid,
                Frame { terminal: self.terminal, history, caret, tint, options: self.options, capabilities: self.capabilities },
                writer.as_mut(),
            )
        } else {
            Ok(false)
        }
    }
}

impl Drop for TuiHostEngine {
    fn drop(&mut self) {
        if self.writer.is_some() && !self.failed_output {
            let cleanup = self.screen.exit(self.options);
            if let Some(writer) = &mut self.writer {
                writer.close(&cleanup);
            }
        }
    }
}

impl HostEngine for TuiHostEngine {
    fn project(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, now: f64) -> Result<ProjectFeedback, ProjectError> {
        let scale = self.options.units;
        let terminal = (
            (viewport.size.width / scale.x()).round().clamp(1.0, f32::from(u16::MAX)) as usize,
            (viewport.size.height / scale.y()).round().clamp(1.0, f32::from(u16::MAX)) as usize,
        );
        let terminal_changed = self.terminal != terminal;
        self.terminal = terminal;
        let mut layout_viewport = viewport;
        if self.writer.is_some() && !self.options.alternate() {
            layout_viewport.size.height = self.live_limit() as f32 * scale.y();
        }

        self.all_dirty |= terminal_changed;
        for retired in &delta.retired {
            self.measure.forget(retired.node());
        }

        let updates = if self.writer.is_some() {
            if self.layout.reuse_text_frames(tree, delta, layout_viewport, &mut self.measure) {
                Vec::new()
            } else {
                self.layout.project(tree, delta, layout_viewport, &mut self.measure)
            }
        } else {
            self.layout.project_intrinsic_height(tree, delta, layout_viewport, &mut self.measure)
        };
        if !self.all_dirty {
            let geometry = self.layout.changed();
            let scroll = &delta.scroll_dirty;
            let topology = &delta.topology_dirty;
            self.previous_damage.extend(
                geometry
                    .iter()
                    .chain(scroll.iter())
                    .chain(topology.iter())
                    .chain(delta.retired.iter().map(|retired| retired.node()))
                    .filter_map(|node| {
                        self.layout.previous_bounds(node).map(|mut rect| {
                            if !tree.is_live(node) || tree.cell_metadata(node).is_some_and(|metadata| metadata.shadow) {
                                rect.h += scale.y();
                            }
                            rect
                        })
                    }),
            );
            self.dirty.union_with(geometry);
            self.dirty.union_with(scroll);
            self.dirty.union_with(topology);
            self.dirty.union_with(&delta.spatial_only);
            self.dirty.extend(delta.created.iter().copied());
        }
        self.dirty.union_with(&delta.paint_dirty);
        self.dirty.union_with(&delta.editor_dirty);
        self.dirty.union_with(&delta.semantics_dirty);
        let replies = delta
            .retired
            .iter()
            .filter_map(|retired| match *retired {
                RetiredNode::Exiting { ticket, .. } => Some(HostReply::ExitFinished(ticket)),
                RetiredNode::Destroyed(_) => None,
            })
            .collect();
        let next_deadline = self.effects.sample(
            tree,
            now,
            self.active && !tree.system_preferences().reduced_motion && self.capabilities.color != crate::ColorTier::NoColor,
            self.options.frame_interval(),
            &mut self.dirty,
        );
        Ok(ProjectFeedback { updates, replies, next_deadline })
    }

    fn commit(&mut self, tree: &mut Tree, viewport: WindowViewport, _now: Duration) -> CommitOutput {
        self.layout.commit_stage();
        if self.failed_output || self.writer.is_none() {
            return CommitOutput::default();
        }
        let start = self.console.as_ref().map(|_| Instant::now());
        match self.present(tree, viewport) {
            Ok(true) => {
                if let Some((console, start)) = self.console.as_ref().zip(start) {
                    console.record_frame_time(start.elapsed());
                }
                self.frame += 1;
                CommitOutput { frame: Some(self.frame) }
            }
            Ok(false) => CommitOutput::default(),
            Err(error) => {
                self.failed_output = true;
                self.error = Some(error);
                CommitOutput::default()
            }
        }
    }

    fn rollback(&mut self) {
        self.layout.rollback_stage();
        self.all_dirty = true;
    }

    fn hit_test(&self, tree: &Tree, pos: Point) -> Option<ContactTarget> {
        use octara_core::tree::tables::HandlerKind;
        let node = if self.options.mouse() && self.frame > 0 {
            self.hits.hit(pos, self.mapping).filter(|&node| tree.is_shown(node))
        } else {
            let overlay = tree.paint_children(tree.overlay_root()).rev().find_map(|node| raster::hit(tree, &self.layout, node, pos));
            overlay.or_else(|| raster::hit(tree, &self.layout, tree.root(), pos))
        }?;
        let node = if self.options.mouse() && self.frame > 0 { node } else { self.link_at(tree, node, pos).unwrap_or(node) };
        let action = std::iter::successors(Some(node), |&node| tree.logical_parent(node)).find(|&node| {
            tree.is_interactive(node)
                && (tree.link(node).is_some()
                    || tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::FOCUSABLE))
                    || [HandlerKind::Press, HandlerKind::Drag, HandlerKind::DragStart]
                        .iter()
                        .any(|&kind| tree.handler(node, kind).is_some()))
        });
        Some(ContactTarget { hit: tree.guard(node), action: action.map(|action| tree.guard(action)) })
    }

    fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.layout.geometry(node)
    }

    fn interaction_bounds(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        if let Some(link) = tree.link(node) {
            let owner = tree.physical_parent(node)?;
            let content = self.layout.content_bounds(owner)?;
            let lines = self.measure.cached_at(owner, content.w)?;
            let scale = self.options.units;
            let placement = TextPlacement::new(tree, owner, lines, content.w, scale, false);
            let rect = lines.range_rect(&link.range, placement, scale)?;
            return Some(Rect::new(content.x + rect.x, content.y + rect.y, rect.w, rect.h));
        }
        self.layout.bounds(node)
    }

    fn scroll_range(&self, node: NodeId) -> Option<ScrollRange> {
        self.layout.scroll_range(node)
    }

    fn scroll_anchor(&self, _tree: &Tree, node: NodeId) -> Option<NodeId> {
        self.layout.scroll_anchor(node)
    }

    fn caret_rect(&self, _tree: &Tree, node: NodeId) -> Option<Rect> {
        self.caret.filter(|(focus, _)| *focus == node).map(|(_, rect)| rect)
    }

    fn text_geometry(&self, tree: &Tree, node: NodeId) -> Option<octara_core::model::text::TextGeometry> {
        let source = CellTextMeasure::source(tree, node)?;
        let content = self.layout.content_bounds(node)?;
        let lines = self.measure.cached_at(node, content.w)?;
        let offset = self.layout.scroll_offset(node);
        let scale = self.options.units;
        let placement = TextPlacement::new(tree, node, lines, content.w, scale, source.placeholder);
        Some(lines.geometry(Point::new(content.x - offset.x, content.y - offset.y), scale, source.placeholder, placement))
    }

    fn text_pointer_hit(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<(usize, usize)> {
        let content = self.layout.content_bounds(node)?;
        let offset = self.layout.scroll_offset(node);
        let lines = self.measure.cached_at(node, content.w)?;
        let source = CellTextMeasure::source(tree, node)?;
        if source.placeholder {
            return Some((0, 0));
        }
        let scale = self.options.units;
        let row = ((pos.y - content.y + offset.y) / scale.y()).floor().max(0.0) as usize;
        let placement = TextPlacement::new(tree, node, lines, content.w, scale, source.placeholder);
        let col = (pos.x - content.x + offset.x) / scale.x() - placement.row_origin(lines, row) as f32;
        Some(lines.byte_at(row, col, source.text.len()))
    }

    fn text_vertical(&self, node: NodeId, byte: usize, direction: i32, column: Option<f32>) -> Option<(usize, f32)> {
        let lines = self.measure.cached(node)?;
        let (col, row) = lines.caret(byte);
        let next = row.checked_add_signed(direction as isize)?;
        if next >= lines.rows {
            return None;
        }
        let col = column.unwrap_or(col as f32);
        let end = lines.clusters.last().map_or(0, |cluster| cluster.end);
        Some((lines.byte_at(next, col, end).0, col))
    }

    fn document_line_selection(&self) -> bool {
        true
    }

    fn inline_paste_text(&self, text: String) -> String {
        if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
    }

    fn paste_commit_kind(&self) -> octara_core::model::text::CommitKind {
        octara_core::model::text::CommitKind::Other
    }

    fn shortcut_modifier(&self) -> Modifiers {
        Modifiers::CTRL
    }

    fn set_window_active(&mut self, active: bool) {
        self.all_dirty |= active && !self.active;
        self.active = active;
    }
}
