use super::*;

pub(super) fn wrap_text(clusters: &[MeasuredCluster], key: SourceKey, limit: usize, lines: &mut Lines, start: usize) {
    lines.clusters.truncate(start);
    let (mut row, mut col) =
        lines.clusters.last().map_or((0, 0), |last| if last.width == 0 { (last.row + 1, 0) } else { (last.row, last.col + last.width) });
    lines.widths.truncate(row);
    let mut widest = lines.widths.iter().copied().max().unwrap_or(0);
    for &MeasuredCluster { byte, end, width, word, glyph, .. } in &clusters[start..] {
        if width == 0 {
            lines.clusters.push(Cluster { byte, end, col, row, width, glyph });
            widest = widest.max(col);
            lines.widths.push(col);
            col = 0;
            row += 1;
            continue;
        }
        if key.wrap && col > 0 && (col.saturating_add(width) > limit || (word <= limit && col.saturating_add(word) > limit)) {
            widest = widest.max(col);
            lines.widths.push(col);
            col = 0;
            row += 1;
        }
        let (glyph, width) = if key.wrap && width > limit { (Glyph::Space, limit) } else { (glyph, width) };
        lines.clusters.push(Cluster { byte, end, col, row, width, glyph });
        col = col.saturating_add(width);
    }
    lines.cols = widest.max(col);
    lines.widths.push(col);
    if key.caret_room && col == limit {
        col = 0;
        row += 1;
        lines.widths.push(0);
    }
    lines.rows = row + 1;
    lines.end = (col, row);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appending_a_word_preserves_the_wrapped_prefix() {
        for cols in [1, 4, 8, 20] {
            let original: Arc<str> = Arc::from("CJK 中 emoji 👩‍💻 word\nnext");
            let text: Arc<str> = Arc::from(format!("{original} ended"));
            fn source(text: &Arc<str>) -> Source<'_> {
                Source {
                    text,
                    secure: false,
                    placeholder: false,
                    placeholder_text: None,
                    attachments: &[],
                    literal_text: None,
                    revision: 0,
                    wrap: true,
                    multiline: true,
                    caret_room: false,
                }
            }
            let key = SourceKey { revision: 0, wrap: true, multiline: true, secure: false, placeholder: false, caret_room: false };
            let mut old = source(&original);
            old.literal_text = Some(&original);
            let mut new = source(&text);
            new.literal_text = Some(&text);
            let mut glyphs = Vec::new();
            measure_clusters(&old, key, WidthPolicy::Mode2027, &mut glyphs, 0);
            let mut actual = Lines::default();
            wrap_text(&glyphs, key, cols, &mut actual, 0);
            let start = literal_append_start(Some(&original), &new, &glyphs);
            assert_ne!(start, 0);
            measure_clusters(&new, key, WidthPolicy::Mode2027, &mut glyphs, start);
            wrap_text(&glyphs, key, cols, &mut actual, start);
            let mut expected = Lines::default();
            measure_clusters(&new, key, WidthPolicy::Mode2027, &mut glyphs, 0);
            wrap_text(&glyphs, key, cols, &mut expected, 0);
            assert_eq!(actual.widths, expected.widths, "{cols}");
            let cells = |lines: &Lines| {
                lines.clusters.iter().map(|cluster| (cluster.byte, cluster.col, cluster.row, cluster.width)).collect::<Vec<_>>()
            };
            assert_eq!(cells(&actual), cells(&expected), "{cols}");
        }
    }
}
