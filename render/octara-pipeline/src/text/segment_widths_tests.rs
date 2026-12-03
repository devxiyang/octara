use super::*;
use octara_core::model::text::{InlineAlign, InlineContent};
use std::hint::black_box;
use std::time::Instant;

fn shaper() -> Shaper {
    ShapeWorker::new(Arc::new(FontRegistry::new(false))).shaper()
}

fn oracle(layout: &Layout<u16>, width: Option<f32>, limit: usize, justify: bool) -> (Size, usize) {
    let mut layout = layout.clone();
    layout.set_alignment(if justify { Alignment::Justify } else { Alignment::Left }, AlignmentOptions::default());
    layout.break_all_lines(width);
    (measure_lines(&layout, limit).0, layout.len().min(limit))
}

fn verify(shape: &Shape, text: &str, width: Option<f32>, layout: &Layout<u16>, justify: bool) {
    let mut work = TextWork::default();
    let was_arithmetic =
        shape.segments.get().and_then(Option::as_ref).is_some_and(|segments| segments.measure(width, usize::MAX).is_some());
    for limit in [0, 1, 2, 3, usize::MAX] {
        let expected = (measure_lines(layout, limit).0, layout.len().min(limit));
        let observed = shape.measure(width, limit, justify, &mut work);
        let bits = |(size, count): (Size, usize)| (size.width.to_bits(), size.height.to_bits(), count);
        assert_eq!(bits(observed), bits(expected), "text {text:?}, width {width:?}, limit {limit}, justify {justify}");
    }
    if was_arithmetic {
        assert_eq!(work.line_breaks, 0);
    }
}

fn probe(shape: &Shape, text: &str, widths: impl IntoIterator<Item = Option<f32>>) {
    for width in widths {
        for justify in [false, true] {
            let mut layout = shape.layout.clone();
            layout.set_alignment(if justify { Alignment::Justify } else { Alignment::Left }, AlignmentOptions::default());
            layout.break_all_lines(width);
            verify(shape, text, width, &layout, justify);
        }
    }
}

#[test]
fn segment_widths_match_parley_at_and_around_exact_break_thresholds() {
    let mut shaper = shaper();
    let style = ShapeStyle { font_size: 15.0, line_height: Some(21.3), ..TextStyle::default().into() };
    for text in [
        "",
        " ",
        "  Leading spaces and trailing  ",
        "a b c  d    e",
        "AVATAR To Wa Ty",
        "office affine waffle",
        "Caf\u{e9} \u{a0}d\u{e9}j\u{e0} vu  ",
        "This uses a\u{a0}no-break space",
        "See ( the book ) and then finish. ",
        "a-7 / path / figure 42    x",
        "AnUnbreakablyLongWord ! WithSomeMoreLongWords",
        "\u{5206}\u{884c}\u{30c6}\u{30b9}\u{30c8}\u{3001}\u{6f22}\u{5b57} abc",
    ] {
        let shape = shaper.plain(text, style, &mut TextWork::default());
        shape.measure(Some(0.0), usize::MAX, false, &mut TextWork::default());
        let segments =
            shape.segments.get().and_then(Option::as_ref).unwrap_or_else(|| panic!("expected arithmetic eligibility for {text:?}"));
        let mut probes = vec![None, Some(0.0), Some(-0.0), Some(f32::MIN_POSITIVE), Some(f32::INFINITY)];
        probes.extend((1..320).map(|i| Some(i as f32 * 0.913)));
        for start in 0..segments.widths.len() {
            let mut advance = 0.0;
            for (&body, &spaces) in segments.widths[start..].iter().zip(&segments.trailing_spaces[start..]) {
                advance += body;
                probes.extend([Some(advance.next_down().max(0.0)), Some(advance), Some(advance.next_up())]);
                advance += spaces;
            }
        }
        probe(&shape, text, probes);
        let cache = shape.widths.lock().unwrap();
        assert!(cache.natural.is_none() && cache.bounded.is_empty(), "speculative widths populated the line cache");
    }
}

#[test]
fn segment_widths_match_parley_for_mixed_words_and_whitespace() {
    let mut shaper = shaper();
    let mut work = TextWork::default();
    let mut seed = 73_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 21) as usize
    };
    let parts = [" ", "   ", "a", "waffle", "AV", "123", "-", "(", ")", ",", "!", "/", "\u{a0}", "\u{6f22}", "\u{3042}"];
    for _ in 0..120 {
        let mut text = String::new();
        for _ in 0..(4 + next() % 38) {
            text.push_str(parts[next() % parts.len()]);
        }
        let shape = shaper.plain(&text, TextStyle::default().into(), &mut work);
        probe(&shape, &text, (0..28).map(|i| Some(i as f32 * 7.761)).chain([None]));
    }
}

#[test]
fn segment_widths_fall_back_to_parley_for_complex_shaping_and_metrics() {
    let mut shaper = shaper();
    let style: ShapeStyle = TextStyle::default().into();
    for (text, style) in [
        ("tabs\there and\tthere", style),
        ("one\ntwo\r\nthree\r", style),
        ("one\u{2028}two\u{2029}", style),
        ("soft\u{ad}hyphen and \u{200b}zero width", style),
        ("Spacing\u{3000}\u{2009}around text", style),
        ("Arabic \u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} 123", style),
        ("Hebrew \u{05d0}\u{05d1}\u{05d2} 123", style),
        ("right to left override", ShapeStyle { direction: Direction::Rtl, ..style }),
        ("emoji \u{1f469}\u{200d}\u{1f4bb} \u{1f1ef}\u{1f1f5} \u{1f44d}\u{1f3fd}", style),
        ("combining Cafe\u{301} and \u{915}\u{93f}", style),
        ("letter spacing", ShapeStyle { letter_spacing: -0.71, ..style }),
    ] {
        let shape = shaper.plain(text, style, &mut TextWork::default());
        assert!(shape.segment_text.is_none(), "expected Parley fallback for {text:?}");
        probe(&shape, text, [None, Some(0.0), Some(10.0), Some(55.3), Some(102.01), Some(204.8)]);
    }

    let text = "An attachment and styled text";
    let spans = [Span {
        range: 18..29,
        brush: 1,
        family: None,
        size: Some(23.7),
        weight: Some(600),
        italic: true,
        underline: false,
        strike: false,
        inset: 3.0,
    }];
    let attachments = [InlineAttachment {
        range: 3..13,
        size: Size::default(),
        align: InlineAlign::CapHeightCenter,
        baseline: None,
        content: InlineContent::Spacer { width: 19.7 },
    }];
    for (spans, attachments) in [(&spans[..], &[][..]), (&[][..], &attachments[..]), (&spans[..], &attachments[..])] {
        let mut work = TextWork::default();
        let shape = shaper.shape(ShapeInput { text, style, spans, attachments, offset: 0 }, true, &mut work);
        assert!(shape.segment_text.is_none());
        probe(&shape, text, [None, Some(0.0), Some(12.3), Some(75.1), Some(200.0)]);
    }

    let text = "AVATAR Office  ";
    let mut work = TextWork::default();
    let style = ShapeStyle { font_size: 13.193, ..style };
    let shape = shaper.plain(text, style, &mut work);
    probe(&shape, text, [None, Some(-5.0), Some(13.7), Some(120.0)]);
    assert!(
        shape.segments.get().unwrap().as_ref().and_then(|widths| widths.measure(Some(120.0), usize::MAX)).is_none(),
        "regrouping those fractional advances can change rounding"
    );
}

#[test]
#[ignore = "Run with --release --ignored --nocapture for local measurement timings"]
fn segment_widths_m4_probe_throughput() {
    const ROWS: usize = 10_000;
    const ROUNDS: usize = 25;
    let mut shaper = shaper();
    let mut work = TextWork::default();
    let style = TextStyle::default().into();
    let prepare = Instant::now();
    let corpus: Vec<_> = (0..4096)
        .map(|i| shaper.plain(&format!("Message {i}: Please confirm the new layout width before sending.  "), style, &mut work))
        .collect();
    let elapsed_prepare = prepare.elapsed();
    let extract = Instant::now();
    for shape in &corpus {
        black_box(shape.measure(Some(161.7), usize::MAX, false, &mut work));
        assert!(matches!(shape.segments.get(), Some(Some(_))));
    }
    let elapsed_extract = extract.elapsed();
    let rows: Vec<_> = (0..ROWS).map(|i| &corpus[i % corpus.len()]).collect();
    let width = Some(black_box(161.7));
    let measure = Instant::now();
    for _ in 0..ROUNDS {
        for shape in &rows {
            black_box(black_box(shape).measure(black_box(width), usize::MAX, false, &mut work));
        }
    }
    let elapsed_measure = measure.elapsed();
    let reference = Instant::now();
    for _ in 0..ROUNDS {
        for shape in &rows {
            black_box(oracle(&black_box(shape).layout, black_box(width), usize::MAX, false));
        }
    }
    let elapsed_reference = reference.elapsed();
    let ns = |time: std::time::Duration| time.as_secs_f64() * 1e9 / (ROWS * ROUNDS) as f64;
    eprintln!(
        "{} distinct shapes in {:.2} ms, then {:.2} ms to extract their segments. {ROWS} warm rows: {:.3} ms ({:.1} ns/row) arithmetic vs {:.3} ms ({:.1} ns/row) Parley, {:.1}x.",
        corpus.len(),
        elapsed_prepare.as_secs_f64() * 1000.0,
        elapsed_extract.as_secs_f64() * 1000.0,
        elapsed_measure.as_secs_f64() * 1000.0 / ROUNDS as f64,
        ns(elapsed_measure),
        elapsed_reference.as_secs_f64() * 1000.0 / ROUNDS as f64,
        ns(elapsed_reference),
        elapsed_reference.as_secs_f64() / elapsed_measure.as_secs_f64(),
    );
}
