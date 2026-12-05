use crate::{FrameBuffer, FrameCell, TuiTheme};
use octara::prelude::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SparklineOptions {
    pub columns: u16,
    /// Chart height in terminal rows, clamped to 1–3.
    pub rows: u16,
    /// Optional inclusive lower bounds for semantic colors. Danger takes precedence.
    pub warning_at_or_above: Option<f64>,
    pub danger_at_or_above: Option<f64>,
}

impl Default for SparklineOptions {
    fn default() -> Self {
        Self { columns: 14, rows: 1, warning_at_or_above: None, danger_at_or_above: None }
    }
}

/// A cell-native micro-chart of the latest samples, ordered oldest to newest.
/// Non-finite samples leave gaps. The finite values in view determine the scale.
pub fn sparkline(build: &mut BuildCx<'_>, label: impl Into<Arc<str>>, samples: ReadSignal<Vec<f64>>, options: SparklineOptions) -> El {
    let bounds = build.signal(None::<LayoutBox>);
    let env = build.env();
    let rows = options.rows.clamp(1, 3);
    let columns =
        build.memo(move |read| read.get(bounds).map_or(options.columns, |layout| (layout.rect.w.floor() as u16).min(options.columns)));
    vstack()
        .semantic_role(SemanticRole::Media)
        .semantic_label(label.into())
        .semantic_data(move |read| {
            let (last, count) = read.with(samples, |samples| (samples.last().copied(), samples.len()));
            crate::semantic::object([
                ("latest", last.map_or(SemanticValue::Null, SemanticValue::from)),
                ("samples", count.into()),
            ])
        })
        .selectable(false)
        .pointer_events_none()
        .width(f32::from(options.columns))
        .min_width(0)
        .max_width(fraction(1.0))
        .height(f32::from(rows))
        .shrink(0.0)
        .observe_geometry(bounds)
        .frame_buffer_with(move |read| {
            let columns = read.get(columns);
            let theme = TuiTheme::read(read, env);
            Arc::new(read.with(samples, |samples| chart(samples, columns, rows, options, theme)))
        })
}

/// A labeled value above a sparkline. The tile occupies two or three rows.
pub fn metric_tile(
    build: &mut BuildCx<'_>,
    label: impl Into<Arc<str>>,
    value: impl IntoText,
    samples: ReadSignal<Vec<f64>>,
    mut options: SparklineOptions,
) -> El {
    let label = label.into();
    options.rows = options.rows.min(2);
    vstack()
        .semantic_role(SemanticRole::Region)
        .semantic_label(label.clone())
        .width(f32::from(options.columns))
        .min_width(0)
        .max_width(fraction(1.0))
        .shrink(0.0)
        .child(
            hstack()
                .height(1)
                .fill_width()
                .min_width(0)
                .spacing(1)
                .child(
                    text(label)
                        .min_width(0)
                        .grow(1.0)
                        .text_overflow(TextOverflow::Ellipsis)
                        .decorative()
                        .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted)),
                )
                .child(text(value).min_width(0).text_overflow(TextOverflow::Ellipsis).font_weight(Weight::Semibold)),
        )
        .child(sparkline(build, "Trend", samples, options))
}

fn chart(samples: &[f64], columns: u16, rows: u16, options: SparklineOptions, theme: TuiTheme) -> FrameBuffer {
    let mut frame = FrameBuffer::new(columns, rows);
    let samples = &samples[samples.len().saturating_sub(usize::from(columns))..];
    let (min, max) = samples
        .iter()
        .copied()
        .filter(|sample| sample.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), sample| (min.min(sample), max.max(sample)));
    let left = columns - samples.len() as u16;
    let subdivisions = rows * 8;
    for (index, &sample) in samples.iter().enumerate() {
        if !sample.is_finite() {
            continue;
        }
        let position = if min == max {
            0.5
        } else if (max - min).is_finite() {
            (sample - min) / (max - min)
        } else {
            (sample / 2.0 - min / 2.0) / (max / 2.0 - min / 2.0)
        };
        let filled = 1 + (position * f64::from(subdivisions - 1)).round() as u16;
        let foreground = if options.danger_at_or_above.is_some_and(|threshold| sample >= threshold) {
            theme.danger
        } else if options.warning_at_or_above.is_some_and(|threshold| sample >= threshold) {
            theme.warning
        } else {
            theme.muted
        };
        for level in 0..filled.div_ceil(8) {
            let height = (filled - level * 8).min(8);
            let glyph = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][usize::from(height)];
            frame.set(left + index as u16, rows - level - 1, FrameCell { glyph, foreground, background: Color::TRANSPARENT });
        }
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_visible_samples_and_colors_thresholds() {
        let theme = TuiTheme::for_scheme(ColorScheme::Dark);
        let options = SparklineOptions { warning_at_or_above: Some(0.0), danger_at_or_above: Some(10.0), ..Default::default() };
        let frame = chart(&[100.0, -10.0, f64::NAN, 0.0, 10.0], 4, 2, options, theme);
        assert_eq!(frame.get(0, 1).map(|cell| (cell.glyph, cell.foreground)), Some(('▁', theme.muted)));
        assert_eq!(frame.get(1, 1), None);
        assert_eq!(frame.get(2, 1).unwrap().foreground, theme.warning);
        assert_eq!(frame.get(3, 0).map(|cell| (cell.glyph, cell.foreground)), Some(('█', theme.danger)));
    }

    #[test]
    fn right_aligns_a_constant_series_and_handles_extreme_values() {
        let theme = TuiTheme::for_scheme(ColorScheme::Dark);
        let frame = chart(&[3.0, f64::INFINITY], 4, 1, SparklineOptions::default(), theme);
        assert_eq!(frame.get(0, 0), None);
        assert_eq!(frame.get(2, 0).unwrap().glyph, '▅');
        assert_eq!(frame.get(3, 0), None);
        let frame = chart(&[f64::MIN, f64::MAX], 2, 1, SparklineOptions::default(), theme);
        assert_eq!(frame.get(0, 0).unwrap().glyph, '▁');
        assert_eq!(frame.get(1, 0).unwrap().glyph, '█');
    }
}
