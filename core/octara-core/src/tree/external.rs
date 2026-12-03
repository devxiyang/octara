//! Borrowed snapshot contracts for application-owned document and extent indexes.

use std::ops::Range;

/// An immutable UTF-8 snapshot. Chunks borrow directly from the provider.
pub trait ExternalTextSource {
    /// Revisions change when a provider publishes new text or chunk boundaries.
    fn revision(&self) -> u64;

    fn len_bytes(&self) -> usize;

    /// Returns a nonempty chunk covering `byte` and the chunk's absolute start.
    /// A chunk always begins and ends on UTF-8 character boundaries.
    fn chunk_at(&self, byte: usize) -> Option<(usize, &str)>;
}

impl ExternalTextSource for str {
    fn revision(&self) -> u64 {
        0
    }

    fn len_bytes(&self) -> usize {
        self.len()
    }

    fn chunk_at(&self, byte: usize) -> Option<(usize, &str)> {
        (byte < self.len()).then_some((0, self))
    }
}

/// Iterates the requested UTF-8 range without materializing a document.
/// An invalid range or inconsistent provider produces an error and ends iteration.
pub fn external_text_chunks<S: ExternalTextSource + ?Sized>(
    source: &S,
    range: Range<usize>,
) -> impl Iterator<Item = Result<&str, InvalidExternalText>> {
    let mut at = range.start;
    let len = source.len_bytes();
    let mut invalid = at > range.end
        || range.end > len
        || (at == range.end
            && at < len
            && !source.chunk_at(at).is_some_and(|(start, chunk)| {
                at.checked_sub(start).is_some_and(|byte| byte < chunk.len() && chunk.is_char_boundary(byte))
            }));
    std::iter::from_fn(move || {
        if std::mem::take(&mut invalid) {
            at = range.end;
            return Some(Err(InvalidExternalText));
        }
        if at == range.end {
            return None;
        }
        let chunk = source.chunk_at(at).and_then(|(start, chunk)| {
            if start.checked_add(chunk.len())? > len {
                return None;
            }
            let begin = at.checked_sub(start)?;
            let end = range.end.checked_sub(start)?.min(chunk.len());
            (begin < end).then(|| chunk.get(begin..end).map(|text| (start + end, text))).flatten()
        });
        match chunk {
            Some((end, text)) => {
                at = end;
                Some(Ok(text))
            }
            None => {
                at = range.end;
                Some(Err(InvalidExternalText))
            }
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidExternalText;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtentAxis {
    Row,
    Column,
}

/// An immutable grid geometry snapshot backed by an application-owned index.
///
/// Each axis has `len + 1` finite, nondecreasing boundaries in logical pixels.
/// Boundary zero is zero. Equal boundaries describe an item with zero extent.
/// Implementations may store aggregates and calculate offsets on demand.
pub trait ExternalExtentSource {
    fn revision(&self) -> u64;
    fn len(&self, axis: ExtentAxis) -> usize;
    fn is_empty(&self, axis: ExtentAxis) -> bool {
        self.len(axis) == 0
    }
    fn offset(&self, axis: ExtentAxis, boundary: usize) -> f64;
}

/// Finds the candidate axis ranks overlapping a half-open viewport without
/// copying extents. Zero-sized items between visible items may occur in the range.
pub fn external_extent_range<S: ExternalExtentSource + ?Sized>(source: &S, axis: ExtentAxis, view: Range<f64>) -> Range<usize> {
    let len = source.len(axis);
    if !(view.start < view.end && view.start.is_finite() && view.end.is_finite()) {
        return 0..0;
    }
    let start = partition(len, |item| source.offset(axis, item + 1) <= view.start);
    let end = partition(len, |item| source.offset(axis, item) < view.end);
    start..end.max(start)
}

fn partition(mut len: usize, before: impl Fn(usize) -> bool) -> usize {
    let mut first = 0;
    while len != 0 {
        let half = len / 2;
        let mid = first + half;
        if before(mid) {
            first = mid + 1;
            len -= half + 1;
        } else {
            len = half;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_uses_borrowed_chunks_and_validates_utf8() {
        struct Document<'a>(&'a str, &'a str);
        impl ExternalTextSource for Document<'_> {
            fn revision(&self) -> u64 {
                4
            }
            fn len_bytes(&self) -> usize {
                self.0.len() + self.1.len()
            }
            fn chunk_at(&self, byte: usize) -> Option<(usize, &str)> {
                if byte < self.0.len() { Some((0, self.0)) } else { Some((self.0.len(), self.1)) }
            }
        }
        let first = String::from("before");
        let second = String::from("a\u{00e9}b");
        let document = Document(&first, &second);
        let mut chunks = external_text_chunks(&document, 2..9);
        let left = chunks.next().unwrap().unwrap();
        let right = chunks.next().unwrap().unwrap();
        assert_eq!(left, "fore");
        assert_eq!(right.len(), 3);
        assert_eq!(left.as_ptr(), first[2..].as_ptr());
        assert_eq!(right.as_ptr(), second.as_ptr());
        assert_eq!(chunks.next(), None);
        assert_eq!(external_text_chunks(&document, 8..10).next(), Some(Err(InvalidExternalText)));
    }

    #[test]
    fn extent_boundary_queries_are_half_open_and_logarithmic() {
        struct Uniform;
        impl ExternalExtentSource for Uniform {
            fn revision(&self) -> u64 {
                2
            }
            fn len(&self, axis: ExtentAxis) -> usize {
                if axis == ExtentAxis::Row { 1_000_000 } else { 100 }
            }
            fn offset(&self, axis: ExtentAxis, boundary: usize) -> f64 {
                boundary as f64 * if axis == ExtentAxis::Row { 8.0 } else { 10.0 }
            }
        }
        assert_eq!(external_extent_range(&Uniform, ExtentAxis::Row, 80.0..96.0), 10..12);
        assert_eq!(external_extent_range(&Uniform, ExtentAxis::Column, -2.0..14.0), 0..2);
        assert_eq!(external_extent_range(&Uniform, ExtentAxis::Column, 1080.0..1100.0), 100..100);
    }
}
