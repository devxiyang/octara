//! Direct ASCII layout for the bundled monospace face under its default features.

use super::{FontRegistry, Presentation, Run, TextEngine};
use icu_segmenter::LineSegmenter;
use octara_core::model::{
    geometry::{Point, Rect},
    paint::Glyph,
    style::Direction,
    text::{TextAlign, TextFragment, TextLine, TextStyle, Wrap},
};
use parley::PositionedLayoutItem;
use std::ops::Range;

pub(super) struct AsciiFastScanner {
    style: TextStyle,
    glyphs: [u32; 128],
    advances: [f32; 256],
    advance: f32,
    height: f32,
    baseline: f32,
    glyph_top: f32,
    glyph_height: f32,
    #[cfg(any(feature = "paint", test))]
    run: Run,
}

impl AsciiFastScanner {
    pub(super) fn new(engine: &mut TextEngine, style: TextStyle) -> Option<Self> {
        // The bundled Plex face has equal ASCII advances, no default ASCII ligatures
        // or kerning, and no ASCII input to its default composition lookups.
        if !matches!(style.family, "ui-monospace" | "monospace" | "IBM Plex Mono")
            || style.direction == Direction::Rtl
            || style.align == TextAlign::Justify
            || style.weight != 400
            || style.italic
            || style.underline
            || style.strike
            || style.letter_spacing != 0.0
            || style.tabular_nums
        {
            return None;
        }
        let sample: String = (' '..='~').collect();
        let shape = engine.shaper.plain(&sample, style.into(), &mut engine.work).at(None, false, &mut engine.work);
        let line = shape.layout.lines().next()?;
        let metrics = line.metrics();
        let mut items = line.items();
        let PositionedLayoutItem::GlyphRun(run) = items.next()? else { return None };
        if items.next().is_some() || run.run().text_range() != (0..sample.len()) || !FontRegistry::is_bundled_plex(run.run().font()) {
            return None;
        }
        let mut glyphs = [0; 128];
        let advance = run.glyphs().next()?.advance;
        if !advance.is_finite() || advance <= 0.0 || !metrics.line_height.is_finite() || metrics.line_height < 0.0 {
            return None;
        }
        let mut clusters = run.run().visual_clusters();
        for (byte, target) in (b' '..=b'~').zip(&mut glyphs[32..127]) {
            let cluster = clusters.next()?;
            let offset = usize::from(byte - b' ');
            let mut shaped = cluster.glyphs();
            let glyph = shaped.next()?;
            if cluster.text_range() != (offset..offset + 1)
                || cluster.is_rtl()
                || cluster.advance() != advance
                || glyph.advance != advance
                || glyph.x != 0.0
                || glyph.y != 0.0
                || glyph.id == 0
                || shaped.next().is_some()
            {
                return None;
            }
            *target = glyph.id;
        }
        if clusters.next().is_some() {
            return None;
        }
        let glyph_top = (metrics.content_block_min_coord - metrics.block_min_coord).clamp(0.0, metrics.line_height);
        let glyph_bottom = (metrics.content_block_max_coord - metrics.block_min_coord).clamp(glyph_top, metrics.line_height);
        let mut advances = [0.0; 256];
        for index in 1..advances.len() {
            advances[index] = advances[index - 1] + advance;
        }
        Some(Self {
            style,
            glyphs,
            advances,
            advance,
            height: metrics.line_height,
            baseline: metrics.baseline - metrics.block_min_coord,
            glyph_top,
            glyph_height: glyph_bottom - glyph_top,
            #[cfg(any(feature = "paint", test))]
            run: engine.glyph_run(&run, Vec::new(), Point::default()),
        })
    }

    pub(super) fn accepts(text: &str) -> bool {
        // Empty paragraphs keep Parley's strut and insertion metrics. Tabs and
        // controls also require normal shaping and whitespace handling.
        !text.is_empty() && text.len() <= usize::from(u16::MAX) && text.bytes().all(|byte| matches!(byte, b' '..=b'~'))
    }

    pub(super) fn line_height(&self) -> f32 {
        self.height
    }

    pub(super) fn scan(&self, text: &str, width: Option<f32>, mut line: impl FnMut(Range<usize>, f32)) {
        debug_assert!(Self::accepts(text));
        let max = width.unwrap_or(f32::INFINITY);
        if let Some(&advance) = self.advances.get(text.len()).filter(|&&advance| advance <= max) {
            line(0..text.len(), advance);
            return;
        }
        let bytes = text.as_bytes();
        let mut start = 0;
        let mut advance = 0.0;
        let mut spaces = 0.0;
        // For printable ASCII the non-complex segmenter uses the same strict
        // UAX #14 break rules as the default Parley builder.
        let mut breaks =
            LineSegmenter::new_for_non_complex_scripts(Default::default()).segment_latin1(bytes).filter(|&i| i != 0).peekable();
        let mut previous = None;
        let mut i = 0;
        while i < bytes.len() {
            if max.is_finite() {
                while breaks.next_if(|&at| at <= i).is_some() {
                    if i > start {
                        previous = Some((i, advance - spaces));
                    }
                }
            }
            let next = advance + self.advance;
            let space = bytes[i] == b' ';
            if !space
                && next > max
                && let Some((end, width)) = previous.take()
            {
                line(start..end, width.max(0.0));
                start = end;
                i = end;
                advance = 0.0;
                spaces = 0.0;
                // The attempted segment starts at the latest break. Its
                // interior has no opportunities to replay.
                continue;
            }
            advance = next;
            spaces = if space { spaces + self.advance } else { 0.0 };
            i += 1;
        }
        let hanging = spaces.min((advance - max).max(0.0));
        line(start..bytes.len(), (advance - hanging).max(0.0));
    }

    pub(super) fn push_lines(
        &self,
        text: &str,
        source: Range<usize>,
        width: f32,
        mut y: f32,
        lines: &mut Vec<TextLine>,
        out: &mut Presentation,
    ) {
        let breaks = (self.style.wrap == Wrap::Words).then_some(width);
        self.scan(text, breaks, |range, used| {
            let spare = (width - used).max(0.0);
            let x = match self.style.align {
                TextAlign::Center => spare * 0.5,
                TextAlign::Right | TextAlign::End => spare,
                _ => 0.0,
            };
            let mut pen = 0.0;
            let mut fragments = Vec::with_capacity(range.len());
            let mut glyphs = Vec::with_capacity(range.len());
            for (at, byte) in text[range.clone()].bytes().enumerate() {
                let start = source.start + range.start + at;
                fragments.push(TextFragment {
                    range: start..start + 1,
                    rect: Rect::new(pen + x, y, self.advance, self.height),
                    rtl: false,
                });
                glyphs.push(Glyph { id: self.glyphs[usize::from(byte)], x: pen, y: self.baseline, source_end: start + 1 });
                pen += self.advance;
            }
            let end = if range.end == text.len() { source.end } else { source.start + range.end };
            lines.push(TextLine {
                range: source.start + range.start..end,
                rect: Rect::new(x, y, used, self.height),
                glyph_top: y + self.glyph_top,
                glyph_height: self.glyph_height,
                fragments: fragments.into(),
            });
            out.glyphs.push(Run {
                offset: Point::new(x, y),
                glyphs: glyphs.into(),
                #[cfg(any(feature = "paint", test))]
                paint: self.run.paint.clone(),
            });
            y += self.height;
        });
    }
}
