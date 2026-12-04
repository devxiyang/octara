//! Normalizes retained text, rich spans and editor contents into logical paragraphs.

use super::{
    Presentation, Shape, ShapeInput, ShapeWorker, Shaper, Span, TextEngine, TextWork,
    balanced::Scratch,
    line_block::{BLOCK_LINES, LineDocument, LineLayout},
    shape_cache::LineRequest,
};
use octara_core::model::geometry::Size;
use octara_core::model::text::{InlineAttachment, RichSpan, TextShapeRequest, TextStyle, Wrap};
use octara_core::tree::{NodeId, Tree};
use smallvec::SmallVec;
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Paragraph {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) next: usize,
    pub(super) shape: Arc<Shape>,
    pub(super) first_attachment: usize,
}

pub(super) struct Document {
    pub(super) paragraphs: Vec<Paragraph>,
    pub(super) blocks: Option<LineDocument>,
    pub(super) style: TextStyle,
    offsets: Vec<(usize, usize)>,
    pub(super) placeholder: bool,
    measures: Mutex<Option<Box<MeasureCache>>>,
}

impl Document {
    pub(super) fn new(paragraphs: Vec<Paragraph>, style: TextStyle, offsets: Vec<(usize, usize)>, placeholder: bool) -> Self {
        Self { paragraphs, blocks: None, style, offsets, placeholder, measures: Mutex::default() }
    }

    pub(super) fn line_limit(&self) -> usize {
        line_limit(self.style)
    }

    pub(super) fn byte(&self, display: usize) -> usize {
        if self.placeholder {
            return 0;
        }
        if self.offsets.is_empty() {
            return display;
        }
        let i = self.offsets.partition_point(|&(at, _)| at <= display).saturating_sub(1);
        self.offsets[i].1
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Text { address: usize, len: usize, revision: u64 },
    Editor { revision: u64, composing: bool, secure: bool, revealed: bool, multiline: bool, placeholder: Arc<str> },
}

#[derive(Clone, PartialEq)]
struct Key {
    source: Source,
    style: TextStyle,
    mono: &'static str,
    font_generation: u64,
}

#[derive(Clone)]
pub(super) struct TextCache {
    key: Key,
    pub(super) document: Arc<Document>,
    pub(super) presentation: Option<CachedPresentation>,
}

#[derive(Clone)]
pub(super) struct CachedPresentation {
    pub(super) width: f32,
    pub(super) window: Option<BlockWindow>,
    pub(super) value: Arc<Presentation>,
}

#[derive(Clone)]
pub(super) struct BlockWindow {
    pub(super) range: Range<usize>,
    pub(super) layout: Arc<LineLayout>,
}

impl TextEngine {
    pub(super) fn document(&mut self, tree: &Tree, node: NodeId, committed: bool) -> Option<Arc<Document>> {
        let mut style = tree.text_style(node);
        let mono = tree.theme_at(node).typography.mono;
        let text = tree.text(node);
        let editor = tree.editor(node);
        let source = if let Some(text) = text {
            // Identity only. The address is never dereferenced.
            Source::Text { address: Arc::as_ptr(&text.text).cast::<u8>().addr(), len: text.text.len(), revision: text.text_rev }
        } else {
            let editor = editor?;
            style.wrap = if editor.multiline { Wrap::Words } else { Wrap::None };
            style.max_lines = None;
            let composing = !committed && editor.composition().is_some();
            Source::Editor {
                revision: if composing { editor.document_rev() } else { editor.value_rev() },
                composing,
                secure: editor.is_secure(),
                revealed: editor.revealed,
                multiline: editor.multiline,
                placeholder: editor.placeholder.clone(),
            }
        };
        let key = Key { source, style, mono, font_generation: self.work.font_generation };
        let cache = if committed { &self.measures } else { &self.documents };
        if let Some(entry) = cache.get(node).filter(|entry| entry.key == key) {
            return Some(entry.document.clone());
        }
        if style.max_lines.is_none() && style.wrap != Wrap::Truncate {
            let other = if committed { &self.documents } else { &self.measures };
            let previous = cache
                .get(node)
                .filter(|entry| entry.key.style == style && entry.key.mono == mono && entry.key.font_generation == key.font_generation)
                .and_then(|entry| entry.document.blocks.as_ref());
            let shared = other.get(node).filter(|entry| entry.key == key && entry.document.blocks.is_some());
            let document = if let Some(shared) = shared {
                Some(shared.document.clone())
            } else {
                let blocks = if let Some(text) = text {
                    (text.runs.is_empty()
                        && text.attachments.is_empty()
                        && text.links.is_empty()
                        && text.text.splitn(BLOCK_LINES + 1, '\n').count() > BLOCK_LINES)
                        .then(|| LineDocument::from_text(&text.text))
                } else {
                    let editor = editor?;
                    let (rope, rich, attachments) = if committed {
                        (editor.rope(), editor.committed_decorations(), editor.committed_attachments())
                    } else {
                        (editor.displayed_rope(), editor.decorations(), editor.attachments())
                    };
                    (editor.multiline
                        && !editor.is_secure()
                        && rich.is_empty()
                        && attachments.is_empty()
                        && rope.line_breaks() >= BLOCK_LINES)
                        .then(|| LineDocument::from_editor(rope, previous))
                };
                blocks.map(|blocks| {
                    self.work.documents_built += 1;
                    Arc::new(Document { blocks: Some(blocks), ..Document::new(Vec::new(), style, Vec::new(), false) })
                })
            };
            if let Some(document) = document {
                let cache = if committed { &mut self.measures } else { &mut self.documents };
                cache.insert(node, TextCache { key, document: document.clone(), presentation: None });
                return Some(document);
            }
        }
        let mut safe_value = String::new();
        let mut offsets = Vec::new();
        let mut placeholder = false;
        let mut shared = true;
        let (value, rich, attachments) = if let Some(text) = text {
            (&*text.text, text.runs.as_slice(), text.attachments.as_slice())
        } else {
            let editor = editor?;
            let value = if committed { editor.value() } else { editor.composition().map_or(editor.value(), |draft| draft.text()) };
            let value = if !committed && value.is_empty() && editor.attachments().is_empty() && !editor.placeholder.is_empty() {
                placeholder = true;
                &*editor.placeholder
            } else if editor.is_secure() && (committed || !editor.revealed) {
                for (byte, grapheme) in value.grapheme_indices(true) {
                    offsets.push((safe_value.len(), byte));
                    if editor.multiline && matches!(grapheme, "\n" | "\r\n") {
                        safe_value.push_str(grapheme);
                    } else {
                        safe_value.push('•');
                    }
                }
                offsets.push((safe_value.len(), value.len()));
                &safe_value
            } else {
                shared = !editor.is_secure();
                value
            };
            let single_line = (!editor.multiline && value.contains(['\r', '\n'])).then(|| value.replace(['\r', '\n'], " "));
            let value = if let Some(single_line) = single_line {
                safe_value = single_line;
                &*safe_value
            } else {
                value
            };
            if editor.is_secure() || placeholder {
                (value, &[][..], &[][..])
            } else if committed {
                (value, editor.committed_decorations(), editor.committed_attachments())
            } else {
                (value, editor.decorations(), editor.attachments())
            }
        };
        let spans = spans(rich, mono, style.text_scale);
        let paragraphs = self.paragraphs(value, style, &spans, attachments, shared);
        self.work.documents_built += 1;
        let document = Arc::new(Document::new(paragraphs, style, offsets, placeholder));
        let cache = if committed { &mut self.measures } else { &mut self.documents };
        cache.insert(node, TextCache { key, document: document.clone(), presentation: None });
        Some(document)
    }

    pub(super) fn paragraphs(
        &mut self,
        value: &str,
        style: TextStyle,
        spans: &[Span],
        attachments: &[InlineAttachment],
        share: bool,
    ) -> Vec<Paragraph> {
        paragraphs(&mut self.shaper, value, style, spans, attachments, share, &mut self.work)
    }
}

fn paragraphs(
    shaper: &mut Shaper,
    value: &str,
    style: TextStyle,
    spans: &[Span],
    attachments: &[InlineAttachment],
    share: bool,
    work: &mut TextWork,
) -> Vec<Paragraph> {
    let mut start = 0;
    let mut first = 0;
    let mut current = 0;
    let mut local = Vec::new();
    value
        .match_indices('\n')
        .map(|(byte, _)| byte)
        .chain(std::iter::once(value.len()))
        .filter_map(|delimiter| {
            let hard_break = delimiter < value.len();
            while attachments.get(current).is_some_and(|attachment| attachment.range.end <= delimiter) {
                current += 1;
            }
            if hard_break && attachments.get(current).is_some_and(|attachment| attachment.range.contains(&delimiter)) {
                return None;
            }
            let mut end = delimiter;
            if hard_break
                && value[start..delimiter].ends_with('\r')
                && attachments.get(first..current).is_none_or(|items| items.last().is_none_or(|item| item.range.end < delimiter))
            {
                end -= 1;
            }
            let next = delimiter + usize::from(hard_break);
            local.clear();
            local.extend(
                spans
                    .iter()
                    .filter(|span| span.range.start < end && span.range.end > start)
                    .map(|span| Span { range: span.range.start.max(start) - start..span.range.end.min(end) - start, ..span.clone() }),
            );
            let shape = shaper.shape(
                ShapeInput {
                    text: &value[start..end],
                    style: style.into(),
                    spans: &local,
                    attachments: &attachments[first..current],
                    offset: start,
                },
                share,
                work,
            );
            let paragraph = Paragraph { start, end, next, shape, first_attachment: first };
            start = next;
            first = current;
            Some(paragraph)
        })
        .collect()
}

fn spans(rich: &[(Range<usize>, RichSpan)], mono: &'static str, text_scale: f32) -> Vec<Span> {
    rich.iter()
        .take(usize::from(u16::MAX))
        .enumerate()
        .map(|(i, (range, span))| Span {
            range: range.clone(),
            brush: (i + 1) as u16,
            family: span.mono.then_some(mono),
            size: span.size.map(|size| size * text_scale),
            weight: span.weight,
            italic: span.italic,
            underline: span.underline,
            strike: span.strike,
            inset: nonnegative(span.padding_x) + f32::from(span.border_color.is_some()),
        })
        .collect()
}

pub(super) fn nonnegative(value: Option<f32>) -> f32 {
    value.filter(|value| value.is_finite() && *value > 0.0).unwrap_or(0.0)
}

fn line_limit(style: TextStyle) -> usize {
    let limit = style.max_lines.map_or(usize::MAX, usize::from);
    if style.wrap == Wrap::Truncate { limit.min(1) } else { limit }
}

#[derive(Clone, Copy)]
struct MeasureProbe {
    width_bits: Option<u32>,
    max_lines: usize,
    size: Size,
    lines: usize,
}

#[derive(Default)]
struct MeasureCache {
    probes: SmallVec<[MeasureProbe; 4]>,
    unwrapped: Option<(Size, usize)>,
}

impl MeasureCache {
    fn get(&mut self, width_bits: Option<u32>, max_lines: usize, work: &mut TextWork) -> Option<(Size, usize)> {
        let measured = if width_bits.is_none()
            && let Some((size, lines)) = self.unwrapped
            && lines <= max_lines
        {
            (size, lines)
        } else {
            let index = self.probes.iter().position(|probe| probe.width_bits == width_bits && probe.max_lines == max_lines)?;
            let probe = self.probes[index];
            self.probes[index..].rotate_left(1);
            (probe.size, probe.lines)
        };
        work.measure_probe_hits += 1;
        Some(measured)
    }

    fn store(&mut self, width_bits: Option<u32>, max_lines: usize, (size, lines): (Size, usize), complete: bool) {
        if width_bits.is_none() && complete {
            self.unwrapped = Some((size, lines));
        } else {
            if self.probes.len() == self.probes.inline_size() {
                self.probes.remove(0);
            }
            self.probes.push(MeasureProbe { width_bits, max_lines, size, lines });
        }
    }
}

impl Document {
    pub(super) fn measure(&self, width: Option<f32>, max_lines: usize, scratch: &mut Scratch, work: &mut TextWork) -> (Size, usize) {
        let request = LineRequest::new(self.style, width);
        let limit = self.line_limit().min(max_lines);
        if limit == 0 {
            return (Size::default(), 0);
        }
        let (mut size, lines) = if let [paragraph] = self.paragraphs.as_slice() {
            paragraph.shape.measure_wrapped(request, limit, scratch, work)
        } else {
            self.measure_paragraphs(request, limit, scratch, work)
        };
        if self.style.wrap == Wrap::Truncate
            && let Some(width) = width
        {
            size.width = size.width.min(width);
        }
        (size, lines)
    }

    fn measure_paragraphs(&self, request: LineRequest, limit: usize, scratch: &mut Scratch, work: &mut TextWork) -> (Size, usize) {
        let width_bits = request.width.map(f32::to_bits);
        if let Some(measured) =
            self.measures.lock().expect("text measurements").as_mut().and_then(|cache| cache.get(width_bits, limit, work))
        {
            return measured;
        }

        let mut size = Size::<f32>::default();
        let mut lines = 0;
        for paragraph in &self.paragraphs {
            let (paragraph_size, count) = paragraph.shape.measure_wrapped(request, limit - lines, scratch, work);
            size.width = size.width.max(paragraph_size.width);
            size.height += paragraph_size.height;
            lines += count;
            if lines == limit {
                break;
            }
        }
        self.measures.lock().expect("text measurements").get_or_insert_with(Box::default).store(
            width_bits,
            limit,
            (size, lines),
            lines < limit,
        );
        (size, lines)
    }
}

impl ShapeWorker {
    pub(super) fn pre_shape(&self, request: &TextShapeRequest) {
        let text = &request.text;
        if request.spans.iter().any(|(range, _)| text.get(range.clone()).is_none())
            || !InlineAttachment::valid_ranges(&request.attachments, text)
        {
            return;
        }
        let mut attachments = request.attachments.to_vec();
        attachments.sort_by_key(|item| (item.range.start, item.range.end));
        let mut shaper = self.shaper();
        let mut work = TextWork::default();
        let style = request.style;
        let spans = spans(&request.spans, request.mono, style.text_scale);
        let request = LineRequest::new(style, request.width);
        let paragraphs = paragraphs(&mut shaper, text, style, &spans, &attachments, true, &mut work);
        let mut remaining = line_limit(style);
        for paragraph in paragraphs {
            if remaining == 0 {
                break;
            }
            let positioned = paragraph.shape.at_wrapped(request, &mut shaper.wrap_scratch, &mut work);
            remaining = remaining.saturating_sub(positioned.layout.len());
        }
        if style.wrap == Wrap::Truncate || style.max_lines.is_some_and(|lines| lines > 0) {
            shaper.plain("…", style.into(), &mut work).at(None, false, &mut work);
        }
    }
}
