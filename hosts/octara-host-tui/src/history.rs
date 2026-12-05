use crate::ansi::Ansi;
use crate::cell::{self, Cell, Grid};
use crate::measure::ParagraphMeasure;
use crate::raster::{Mapping, Raster};
use crate::{Capabilities, ScrollbackSink, TuiHostEngine, TuiOptions};
use octara::prelude::*;
use octara_core::model::geometry::WindowViewport;
use octara_core::model::input::HostReply;
use std::{cell::RefCell, io, rc::Rc};

const BAND_CELLS: usize = 8192;
const MAX_ROWS_PER_FRAME: usize = 256;
const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_VIEWS_PER_BATCH: usize = 16;
const MAX_LAYOUT_ROWS: f32 = 1_048_576.0;

pub(crate) struct History {
    app: App,
    window: WindowId,
    generation: Signal<u64>,
    pending: Rc<RefCell<Vec<View>>>,
    viewport: WindowViewport,
    theme: Theme,
    band: Grid,
    output: Ansi,
    row: usize,
    mounted: bool,
    paragraph: Option<Rich>,
    prompt: bool,
    paragraph_cols: usize,
    paragraph_measure: ParagraphMeasure,
}

impl History {
    pub fn new(options: TuiOptions, capabilities: Capabilities, viewport: WindowViewport, theme: &Theme) -> io::Result<Self> {
        let mut app = App::new(move |_, _| Box::new(TuiHostEngine::offscreen(options, capabilities)));
        let generation = app.build(|build| build.signal(0_u64)).map_err(io::Error::other)?;
        let pending = Rc::new(RefCell::new(Vec::new()));
        let views = pending.clone();
        let viewport = Self::viewport(viewport, options);
        let mut window_options = octara::WindowOptions { viewport: viewport.clone(), ..Default::default() };
        window_options.presentation.theme = theme.clone();
        let window = app
            .runtime_mut()
            .open_window(window_options, move |mount| {
                let history = keyed(
                    move |read| read.get(generation),
                    move |_, _| vstack().fill_width().children(std::mem::take(&mut *views.borrow_mut())),
                );
                history.mount(mount, mount.root(), 0);
            })
            .map_err(io::Error::other)?;
        app.runtime_mut().take_host_commands();
        Ok(Self {
            app,
            window,
            generation,
            pending,
            viewport,
            theme: theme.clone(),
            band: Grid::default(),
            output: Ansi::default(),
            row: 0,
            mounted: false,
            paragraph: None,
            prompt: false,
            paragraph_cols: 0,
            paragraph_measure: ParagraphMeasure::default(),
        })
    }

    fn viewport(mut viewport: WindowViewport, options: TuiOptions) -> WindowViewport {
        viewport.size.height = MAX_LAYOUT_ROWS * options.units.y();
        viewport
    }

    pub fn pending(&self) -> bool {
        self.mounted || self.paragraph.is_some()
    }

    fn refresh(&mut self, viewport: WindowViewport, theme: &Theme) -> io::Result<()> {
        if self.viewport != viewport {
            self.app.dispatch(self.window, octara::Input::Host(HostReply::ViewportChanged(viewport.clone()))).map_err(io::Error::other)?;
            self.viewport = viewport;
        }
        self.app
            .update_window(self.window, |write| {
                if &self.theme != theme {
                    write.set_window_theme(theme.clone());
                }
                let next = write.get(self.generation) + 1;
                write.set(self.generation, next);
            })
            .map_err(io::Error::other)?;
        if &self.theme != theme {
            self.theme = theme.clone();
        }
        self.app.runtime_mut().take_host_commands();
        Ok(())
    }

    pub fn render(
        &mut self,
        sink: &ScrollbackSink,
        viewport: WindowViewport,
        theme: &Theme,
        options: TuiOptions,
        capabilities: Capabilities,
    ) -> io::Result<HistoryRows<'_>> {
        self.output.begin(capabilities.color, capabilities.repeat);
        self.output.set_styled_underlines(capabilities.styled_underlines);
        self.output.bytes.clear();
        if !self.mounted && (self.paragraph.is_some() || sink.paragraph_pending()) {
            return self.render_paragraphs(sink, viewport, theme, options, capabilities);
        }
        let viewport = Self::viewport(viewport, options);
        if !self.mounted {
            sink.take_views(MAX_VIEWS_PER_BATCH, &mut self.pending.borrow_mut());
            if self.pending.borrow().is_empty() {
                return Ok(HistoryRows::default());
            }
            self.refresh(viewport.clone(), theme)?;
            self.mounted = true;
            self.row = 0;
        }

        // Keep an in-flight layout stable. The encoder splits its remaining
        // rows at the new terminal margin while preserving the text.
        let cols = (self.viewport.size.width / options.units.x()).max(1.0) as usize;
        let terminal_cols = (viewport.size.width / options.units.x()).max(1.0) as usize;
        let band_rows = (BAND_CELLS / cols).clamp(1, 32);
        let mut emitted = 0;
        let mut physical_rows = 0;
        let done = self
            .app
            .runtime_mut()
            .with_host_engine_mut::<TuiHostEngine, _>(self.window, |tree, engine| {
                let total = engine.extent(tree);
                while self.row < total && emitted < MAX_ROWS_PER_FRAME {
                    let rows = band_rows.min(total - self.row).min(MAX_ROWS_PER_FRAME - emitted);
                    self.band.reset(cols, rows, 0);
                    let (layout, measure) = engine.history_layout();
                    Raster {
                        tree,
                        layout,
                        measure,
                        grid: &mut self.band,
                        mapping: Mapping { scale: options.units, top: self.row },
                        canvas: capabilities.background.unwrap_or(theme.palette.canvas),
                        #[cfg(feature = "inline-images")]
                        kitty_images: false,
                        monochrome: capabilities.color == crate::ColorTier::NoColor,
                        hits: None,
                        effects: None,
                        selection: &[],
                    }
                    .paint();
                    for row in 0..rows {
                        let checkpoint = self.output.bytes.len();
                        let physical = self.output.history_row_in(&self.band, row, terminal_cols);
                        if self.output.bytes.len() > MAX_FRAME_BYTES {
                            self.output.bytes.truncate(checkpoint);
                            return if emitted == 0 {
                                Err(io::Error::new(io::ErrorKind::InvalidData, "history row exceeds the terminal frame budget"))
                            } else {
                                Ok(false)
                            };
                        }
                        emitted += 1;
                        physical_rows += physical;
                        self.row += 1;
                    }
                }
                Ok(self.row == total)
            })
            .ok_or_else(|| io::Error::other("history engine missing"))??;

        if done {
            self.mounted = false;
            self.refresh(self.viewport.clone(), theme)?;
        }
        Ok(HistoryRows { bytes: &self.output.bytes, rows: physical_rows })
    }

    fn render_paragraphs(
        &mut self,
        sink: &ScrollbackSink,
        viewport: WindowViewport,
        theme: &Theme,
        options: TuiOptions,
        capabilities: Capabilities,
    ) -> io::Result<HistoryRows<'_>> {
        let cols = (viewport.size.width / options.units.x()).max(1.0) as usize;
        let canvas = capabilities.background.unwrap_or(theme.palette.canvas);
        let label = cell::composite(theme.palette.label, 0, canvas);
        let mut rows = 0;
        let mut physical_rows = 0;
        for _ in 0..MAX_VIEWS_PER_BATCH {
            if self.paragraph.is_none() {
                if sink.take_turn_end() {
                    self.output.bytes.extend_from_slice(b"\x1b]133;D\x1b\\");
                    continue;
                }
                let Some((paragraph, prompt)) = sink.take_paragraph() else { break };
                self.prompt = prompt;
                self.paragraph_measure.layout(paragraph.as_str(), cols, capabilities.width());
                self.paragraph_cols = cols;
                self.paragraph = Some(paragraph);
                self.row = 0;
            }
            let lines = &self.paragraph_measure.lines;
            let paragraph = self.paragraph.as_ref().expect("queued paragraph");
            while self.row < lines.rows && rows < MAX_ROWS_PER_FRAME {
                let start = lines.clusters.partition_point(|cluster| cluster.row < self.row);
                self.band.reset(self.paragraph_cols, 1, 0);
                for cluster in lines.clusters[start..].iter().take_while(|cluster| cluster.row == self.row) {
                    if cluster.width == 0 || cluster.col >= self.paragraph_cols {
                        continue;
                    }
                    let mut foreground = theme.palette.label;
                    let mut bg = 0;
                    let mut attrs = 0;
                    for (_, span) in paragraph.spans().iter().filter(|(range, _)| range.contains(&cluster.byte)) {
                        if let Some(color) = span.color {
                            foreground = color.resolve(theme).0;
                        }
                        if let Some(color) = span.background {
                            bg = cell::composite(color.resolve(theme).0, bg, canvas);
                        }
                        attrs |= crate::raster::attrs(span.weight.unwrap_or_default(), span.italic, span.underline, span.strike);
                    }
                    let fg = if bg == 0 && foreground == theme.palette.label { label } else { cell::composite(foreground, bg, canvas) };
                    let flags = paragraph
                        .navigation_links()
                        .find(|(range, _)| range.contains(&cluster.byte))
                        .map_or(0, |(_, url)| self.band.add_link(url));
                    let (glyph, width) = if cluster.col + cluster.width <= self.paragraph_cols {
                        (cluster.glyph.text(paragraph.as_str(), cluster), cluster.width)
                    } else {
                        (" ", 1)
                    };
                    self.band.draw(cluster.col, 0, glyph, width, Cell { fg, bg, attrs, flags, ..Default::default() });
                }
                let checkpoint = self.output.bytes.len();
                if self.prompt && self.row == 0 {
                    self.output.bytes.extend_from_slice(b"\x1b]133;A\x1b\\");
                    self.output.bytes.extend_from_slice(b"\x1b]133;B\x1b\\");
                }
                let physical = self.output.history_row_in(&self.band, 0, cols);
                if self.output.bytes.len() > MAX_FRAME_BYTES {
                    self.output.bytes.truncate(checkpoint);
                    if rows == 0 {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "history row exceeds the terminal frame budget"));
                    }
                    return Ok(HistoryRows { bytes: &self.output.bytes, rows: physical_rows });
                }
                self.row += 1;
                rows += 1;
                physical_rows += physical;
            }
            if self.row < lines.rows {
                break;
            }
            self.paragraph = None;
            if self.prompt {
                self.output.bytes.extend_from_slice(b"\x1b]133;C\x1b\\");
                self.prompt = false;
            }
            if rows == MAX_ROWS_PER_FRAME {
                break;
            }
        }
        Ok(HistoryRows { bytes: &self.output.bytes, rows: physical_rows })
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct HistoryRows<'a> {
    pub bytes: &'a [u8],
    pub rows: usize,
}
