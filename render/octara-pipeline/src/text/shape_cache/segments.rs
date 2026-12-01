//! Measured legal break opportunities and their width columns.

use super::*;
use crate::text::balanced::{MAX_ADVANCE, Quality, Scratch, UNIT};

/// Each span between Parley's wrap opportunities has a body and optional preserved
/// trailing spaces. Keep their advances in separate arrays so the probe only loads
/// the body while deciding whether the whole segment fits.
pub(super) struct SegmentWidths {
    pub(super) widths: Box<[f32]>,
    pub(super) trailing_spaces: Box<[f32]>,
    starts: Box<[u64]>,
    ends: Box<[u64]>,
    chars: Box<[u32]>,
    natural_width: f32,
    line_height: f32,
    original_advances: Option<AtomAdvances>,
}

/// The atom widths restore Parley's exact f32 accumulation along the chosen
/// path when regrouped f32 segment sums would change its rounding.
struct AtomAdvances {
    values: Box<[f32]>,
    ends: Box<[(u32, u32)]>,
}

impl SegmentWidths {
    pub(super) fn eligible(layout: &Layout<u16>, text: &str, style: ShapeStyle) -> bool {
        !layout.is_rtl()
            && layout.inline_boxes().len() == 0
            && layout.styles().len() == 1
            && style.line_height.is_none_or(|height| height.is_finite() && height >= 0.0)
            && style.letter_spacing == 0.0
            && text.chars().all(|ch| {
                matches!(ch, ' '..='~' | '\u{00a0}'..='\u{024f}' | '\u{3001}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}') && ch != '\u{00ad}'
            })
    }

    pub(super) fn extract(layout: &Layout<u16>, text: &str, work: &mut TextWork) -> Option<Self> {
        // In Parley 0.13 the shaped atoms and their wrap flags are private. At zero width every
        // eligible wrap before a positive-width atom is taken. UAX #14 has no break before a
        // regular space, and regular spaces are the only hanging atoms admitted here.
        let mut intrinsic = layout.clone();
        intrinsic.set_alignment(Alignment::Left, AlignmentOptions::default());
        intrinsic.break_all_lines(Some(0.0));
        work.line_breaks += 1;
        let line_height = intrinsic.get(0)?.metrics().line_height;
        if !line_height.is_finite() || line_height < 0.0 {
            return None;
        }
        let mut widths = Vec::with_capacity(intrinsic.len());
        let mut trailing_spaces = Vec::with_capacity(intrinsic.len());
        let mut starts = Vec::with_capacity(intrinsic.len() + 1);
        let mut ends = Vec::with_capacity(intrinsic.len() + 1);
        let mut chars = Vec::with_capacity(intrinsic.len() + 1);
        let mut atom_ends = Vec::with_capacity(intrinsic.len() + 1);
        let mut atom_advances = Vec::with_capacity(text.len());
        starts.push(0);
        ends.push(0);
        chars.push(0);
        atom_ends.push((0, 0));
        let mut natural_width = 0.0;
        let mut total_units = 0u64;
        let mut regroup_exactly = true;
        let mut char_count = 0u32;
        let mut byte = 0;
        for line in intrinsic.lines() {
            let line_start = byte;
            let mut advance = 0.0;
            let mut trailing = 0.0;
            let mut trailing_units = 0;
            let mut trailing_atoms = 0;
            for run in line.runs() {
                if run.is_rtl() {
                    return None;
                }
                for cluster in run.clusters() {
                    let range = cluster.text_range();
                    let ch = text.get(range.clone())?.chars().next()?;
                    if range.start != byte || range.len() != ch.len_utf8() {
                        return None;
                    }
                    byte = range.end;
                    char_count = char_count.checked_add(1)?;
                    if cluster.is_ligature_continuation() {
                        if ch == ' ' {
                            return None;
                        }
                        continue;
                    }
                    let atom_advance = if cluster.is_ligature_start() {
                        if ch == ' ' {
                            return None;
                        }
                        // Parley divides this shaped cluster's advance across its graphemes.
                        // Sum the original glyph advances in their LTR shaping order.
                        cluster.glyphs().map(|glyph| glyph.advance).sum()
                    } else {
                        cluster.advance()
                    };
                    let units = f64::from(atom_advance) * UNIT;
                    if !units.is_finite() || units <= 0.0 || units.fract() != 0.0 || units > MAX_ADVANCE as f64 {
                        return None;
                    }
                    let units = units as u64;
                    total_units += units;
                    if total_units > MAX_ADVANCE {
                        return None;
                    }
                    regroup_exactly &= units.is_multiple_of(1 << 12);
                    atom_advances.push(atom_advance);
                    advance += atom_advance;
                    if ch == ' ' {
                        trailing += atom_advance;
                        trailing_units += units;
                        trailing_atoms += 1;
                    } else {
                        trailing = 0.0;
                        trailing_units = 0;
                        trailing_atoms = 0;
                    }
                }
            }
            let metrics = line.metrics();
            if advance != metrics.advance
                || trailing != metrics.hanging_advance
                || line_height != metrics.line_height
                || (line_start != 0 && text.as_bytes().get(line_start) == Some(&b' '))
            {
                return None;
            }
            let atom_end = u32::try_from(atom_advances.len()).ok()?;
            widths.push(advance - trailing);
            trailing_spaces.push(trailing);
            chars.push(char_count);
            atom_ends.push((atom_end - trailing_atoms, atom_end));
            ends.push(total_units - trailing_units);
            starts.push(total_units);
            natural_width += advance;
        }
        // A common 2^-12 unit and at most 24 bits in the total guarantee
        // that regrouping these positive advances is exact in f32.
        let original_advances = (!(regroup_exactly && total_units <= 1 << 36))
            .then(|| AtomAdvances { values: atom_advances.into_boxed_slice(), ends: atom_ends.into_boxed_slice() });
        (byte == text.len()).then(|| Self {
            widths: widths.into_boxed_slice(),
            trailing_spaces: trailing_spaces.into_boxed_slice(),
            starts: starts.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
            chars: chars.into_boxed_slice(),
            natural_width,
            line_height,
            original_advances,
        })
    }

    pub(super) fn bytes(&self) -> usize {
        (self.widths.len() + self.trailing_spaces.len()) * size_of::<f32>()
            + (self.starts.len() + self.ends.len()) * size_of::<u64>()
            + self.chars.len() * size_of::<u32>()
            + self.original_advances.as_ref().map_or(0, |atoms| std::mem::size_of_val(&*atoms.values) + std::mem::size_of_val(&*atoms.ends))
    }

    pub(super) fn measure(&self, max_width: Option<f32>, limit: usize) -> Option<(Size, usize)> {
        if self.original_advances.is_some() {
            return None;
        }
        let max_width = max_width.unwrap_or(f32::MAX);
        if max_width.is_nan() || max_width < 0.0 {
            return None;
        }
        if limit == 0 {
            return Some((Size::default(), 0));
        }
        if self.natural_width <= max_width {
            return Some((Size::new(self.natural_width, self.line_height), 1));
        }

        let mut size = Size::<f32>::default();
        let mut lines = 1;
        let mut advance = 0.0;
        let mut trailing = 0.0;
        for (&body, &spaces) in self.widths.iter().zip(self.trailing_spaces.iter()) {
            let next = advance + body;
            if advance != 0.0 && next > max_width {
                size.width = size.width.max(advance - trailing);
                size.height += self.line_height;
                if lines == limit {
                    return Some((size, lines));
                }
                lines += 1;
                advance = body;
            } else {
                advance = next;
            }
            advance += spaces;
            trailing = spaces;
        }
        // At the end of a paragraph, Parley hangs preserved spaces only as far as
        // they overflow. Keep the order of its f32 operations for fractional probes.
        let overflow = (advance - max_width).max(0.0);
        let hanging = trailing - (trailing - trailing.min(overflow));
        size.width = size.width.max(advance - hanging);
        size.height += self.line_height;
        Some((size, lines))
    }

    fn needs_balancing(&self, width: f32) -> bool {
        let end = self.widths.len();
        width.is_finite()
            && width >= 0.0
            && end > 1
            && (f64::from(width) * UNIT < self.ends[end] as f64 || self.original_advances.is_some() && self.line_advances(0, end).0 > width)
    }

    fn line_advances(&self, start: usize, end: usize) -> (f32, f32) {
        if let Some(atoms) = &self.original_advances {
            let start_atom = atoms.ends[start].1 as usize;
            let (body, end) = atoms.ends[end];
            let body = body as usize;
            let advance = atoms.values[start_atom..body].iter().sum::<f32>();
            (advance, atoms.values[body..end as usize].iter().fold(advance, |x, w| x + w))
        } else {
            let body = ((self.ends[end] - self.starts[start]) as f64 / UNIT) as f32;
            (body, body + self.trailing_spaces[end - 1])
        }
    }

    fn final_width(&self, advance: f32, width: f32) -> f32 {
        let trailing = self.trailing_spaces.last().copied().unwrap_or_default();
        let overflow = (advance - width).max(0.0);
        let hanging = trailing - (trailing - trailing.min(overflow));
        advance - hanging
    }

    fn width_units(width: f32) -> u64 {
        ((f64::from(width) * UNIT) as u64).min(MAX_ADVANCE)
    }

    // The exact dyadic sum can fit while the same atoms accumulate to a
    // larger f32 value in Parley. Accept that rounding at the terminal break
    // so the chosen line survives and its overflowing spaces still hang.
    fn terminal_cap(&self, start: usize, end: usize, width: f32, width_units: u64, rounded_body: f32) -> f32 {
        if end - start > 1 && self.ends[end] - self.starts[start] <= width_units { width.max(rounded_body) } else { width }
    }

    pub(super) fn measure_balanced(&self, width: f32, limit: usize, quality: Quality, scratch: &mut Scratch) -> Option<(Size, usize)> {
        if limit == 0 {
            return Some((Size::default(), 0));
        }
        if !self.needs_balancing(width) {
            if self.original_advances.is_none() || width.is_nan() || width < 0.0 {
                return self.measure(Some(width), limit);
            }
            let end = self.widths.len();
            let (body, advance) = self.line_advances(0, end);
            return (end <= 1 || body <= width).then(|| (Size::new(self.final_width(advance, width), self.line_height), 1));
        }
        let width_units = Self::width_units(width);
        let breaks = scratch.solve(&self.starts, &self.ends, width_units, quality);
        let mut size = Size::<f32>::default();
        let mut count = 0;
        for (start, end) in breaks.ranges().take(limit) {
            let (body, advance) = self.line_advances(start, end);
            let used = if end == self.widths.len() {
                self.final_width(advance, self.terminal_cap(start, end, width, width_units, body))
            } else {
                advance - self.trailing_spaces[end - 1]
            };
            size.width = size.width.max(used);
            size.height += self.line_height;
            count += 1;
        }
        Some((size, count))
    }

    pub(super) fn break_layout(&self, layout: &mut Layout<u16>, width: f32, quality: Quality, scratch: &mut Scratch) -> bool {
        if !self.needs_balancing(width) {
            return false;
        }
        let width_units = Self::width_units(width);
        let breaks = scratch.solve(&self.starts, &self.ends, width_units, quality);
        let mut breaker = layout.break_lines();
        breaker.state_mut().set_layout_max_advance(width);
        breaker.state_mut().set_line_max_advance(width);
        let mut terminal_cap = width;
        for (start, end) in breaks.ranges() {
            if end == self.widths.len() {
                let (body, _) = self.line_advances(start, end);
                terminal_cap = self.terminal_cap(start, end, width, width_units, body);
                break;
            }
            if breaker.break_next_with_length(self.chars[end] - self.chars[start]).is_none() {
                return false;
            }
        }
        if terminal_cap > width {
            breaker.state_mut().set_line_max_advance(terminal_cap);
            if breaker.break_next().is_none() {
                return false;
            }
            // The rounded cap applies only to breaking and hanging spaces.
            // Keep the available width for alignment and reported geometry.
            breaker.set_prior_line_width(width);
            breaker.finish();
        } else {
            breaker.break_remaining(width);
        }
        true
    }
}
