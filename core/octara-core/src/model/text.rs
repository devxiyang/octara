//! Shared text style values and platform editing operations.

mod document;

pub use document::TextDocument;

use crate::model::geometry::{Point, Rect, Size};
use crate::model::image::ImageSource;
use crate::model::paint::{CanvasOp, Image, NodeIcon, ObjectFit};
use crate::model::style::Direction;
use crate::model::theme::ColorValue;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

/// Resolved text and layout inputs shared by projection and background shaping.
#[derive(Clone, Debug)]
pub struct TextShapeRequest {
    pub text: Arc<str>,
    pub style: TextStyle,
    pub spans: Arc<[(Range<usize>, RichSpan)]>,
    pub attachments: Arc<[InlineAttachment]>,
    pub mono: &'static str,
    /// The content width in logical pixels. An unconstrained paragraph has no width.
    pub width: Option<f32>,
}

/// A host-provided handle to the shaping cache used by the window projection.
#[derive(Clone)]
pub struct TextPreShaper(Arc<dyn Fn(&TextShapeRequest) + Send + Sync>);

impl TextPreShaper {
    pub fn new(pre_shape: impl Fn(&TextShapeRequest) + Send + Sync + 'static) -> Self {
        Self(Arc::new(pre_shape))
    }

    pub fn pre_shape(&self, request: &TextShapeRequest) {
        (self.0)(request);
    }
}

/// How a text uses the width it is given.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Wrap {
    /// Breaks between words to fit.
    #[default]
    Words,
    /// One line per paragraph, as wide as it needs.
    None,
    /// One line with ellipsis truncation. Can shrink to zero width.
    Truncate,
    /// Soft-wrap with an even distribution of space across the paragraph's lines.
    Balance,
    /// Soft-wrap with paragraph-wide decisions to improve the shape of body text.
    Pretty,
}

impl Wrap {
    /// Whether the text may break at soft wrap opportunities.
    pub const fn allows_soft_wrap(self) -> bool {
        matches!(self, Self::Words | Self::Balance | Self::Pretty)
    }
}

/// Alignment along the line's inline axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Start,
    Center,
    End,
    Left,
    Right,
    Justify,
}

/// Font weight on the numeric scale used by CSS and OpenType.
pub type FontWeight = u16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// What a text engine needs to know about a text's style.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextStyle {
    pub direction: Direction,
    /// System multiplier for explicit sizes within this text, such as rich spans.
    pub text_scale: f32,
    pub font_size: f32,
    /// A family: a registered name, or `system-ui` / `ui-monospace` (resolved per engine).
    pub family: &'static str,
    /// Line height in pixels.
    pub line_height: f32,
    pub weight: FontWeight,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Additional space between glyphs in logical pixels.
    pub letter_spacing: f32,
    pub tabular_nums: bool,
    pub wrap: Wrap,
    pub align: TextAlign,
    pub max_lines: Option<u16>,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            direction: Direction::Ltr,
            text_scale: 1.0,
            font_size: 16.0,
            family: "system-ui",
            line_height: 24.0,
            weight: 400,
            italic: false,
            underline: false,
            strike: false,
            letter_spacing: 0.0,
            tabular_nums: false,
            wrap: Wrap::Words,
            align: TextAlign::Start,
            max_lines: None,
        }
    }
}

/// Preferred layout of the platform's soft keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardType {
    #[default]
    Default,
    Email,
    Number,
    Decimal,
    Phone,
    Url,
    Search,
}

/// Label or icon for the soft keyboard's return key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnKeyType {
    #[default]
    Default,
    Done,
    Go,
    Next,
    Search,
    Send,
}

/// Which characters the platform should capitalize as the user types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoCapitalize {
    #[default]
    Sentences,
    Words,
    Characters,
    None,
}

/// Whether the platform may automatically correct text as the user types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autocorrect {
    #[default]
    Default,
    On,
    Off,
}

/// What kind of value an editor expects, for platform autofill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextContentType {
    #[default]
    None,
    Username,
    Password,
    NewPassword,
    OneTimeCode,
    Email,
    Url,
    Telephone,
}

/// Platform input hints for an editor. Defaults preserve platform behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct InputTraits {
    pub keyboard_type: KeyboardType,
    pub return_key: ReturnKeyType,
    pub content_type: TextContentType,
    /// An explicit capitalization hint. `None` lets the platform choose.
    pub autocapitalize: Option<AutoCapitalize>,
    pub autocorrect: Autocorrect,
}

/// Underline treatment for an input method's marked-text clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClauseStyle {
    Clause,
    ActiveClause,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkedClause {
    /// UTF-8 byte range relative to the marked text.
    pub range: Range<usize>,
    pub style: ClauseStyle,
}

/// An edit from a platform text input. Ranges count UTF-8 bytes in the displayed document,
/// including marked text. A missing replacement uses the marked range, then the selection.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextEdit {
    /// Replace a displayed range with uncommitted text. The start and end of `selection`
    /// encode the anchor and caret relative to `text`. No selection hides the input method's
    /// cursor. Empty text cancels the composition.
    Mark { text: String, selection: Option<Range<usize>>, replacement: Option<Range<usize>>, clauses: SmallVec<[MarkedClause; 4]> },
    /// Replace a displayed range and accept the resulting document as one committed edit.
    Insert { text: String, replacement: Option<Range<usize>> },
    /// Commit the document and its directional selection as one native edit.
    Commit { text: String, selection: (usize, usize), kind: CommitKind },
    /// Delete the UTF-8 bytes before and after the selection, keeping the selected text.
    DeleteSurrounding { before_bytes: usize, after_bytes: usize },
    /// Accept the displayed document, removing its input-method marking.
    Unmark,
    /// Restore the committed document and the selection from before composition began.
    Cancel,
}

/// How a committed edit can continue the editor's current undo step.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitKind {
    Typing,
    Deleting,
    Other,
}

impl fmt::Debug for TextEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mark { selection, replacement, .. } => {
                f.debug_struct("Mark").field("selection", selection).field("replacement", replacement).finish_non_exhaustive()
            }
            Self::Insert { replacement, .. } => f.debug_struct("Insert").field("replacement", replacement).finish_non_exhaustive(),
            Self::Commit { selection, kind, .. } => {
                f.debug_struct("Commit").field("selection", selection).field("kind", kind).finish_non_exhaustive()
            }
            Self::DeleteSurrounding { before_bytes, after_bytes } => {
                f.debug_struct("DeleteSurrounding").field("before_bytes", before_bytes).field("after_bytes", after_bytes).finish()
            }
            Self::Unmark => f.write_str("Unmark"),
            Self::Cancel => f.write_str("Cancel"),
        }
    }
}

/// An indivisible token in an editor's logical UTF-8 text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtomicRange {
    pub range: Range<usize>,
    /// Semantic tag such as "mention", "channel", or "command".
    pub kind: Arc<str>,
}

/// Overrides to the base text style for one logical UTF-8 range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RichSpan {
    pub weight: Option<FontWeight>,
    pub italic: bool,
    /// Use the theme's monospace family.
    pub mono: bool,
    pub size: Option<f32>,
    pub color: Option<ColorValue>,
    pub background: Option<ColorValue>,
    /// Draw a one-pixel border around the span background.
    pub border_color: Option<ColorValue>,
    /// Corner radius of the span background in pixels.
    pub radius: Option<f32>,
    /// Additional inline space in pixels at both ends of the span.
    pub padding_x: Option<f32>,
    /// Additional space above and below the span's glyph band, limited by its line box.
    pub padding_y: Option<f32>,
    pub underline: bool,
    pub strike: bool,
}

/// Vertical alignment of an embedded object in a text line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InlineAlign {
    #[default]
    Baseline,
    CapHeightCenter,
    Middle,
    Bottom,
}

/// The typography, paint and spacing of an inline pill in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PillStyle {
    /// Font size, also used for both dimensions of the optional icon.
    pub size: f32,
    pub weight: FontWeight,
    /// Text and icon color. Uses the containing text color when unset.
    pub color: Option<ColorValue>,
    pub background: Option<ColorValue>,
    /// An optional one-pixel inset border.
    pub border_color: Option<ColorValue>,
    pub radius: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    /// Space between the icon and a nonempty label.
    pub gap: f32,
}

impl Default for PillStyle {
    fn default() -> Self {
        Self {
            size: 13.0,
            weight: 400,
            color: None,
            background: None,
            border_color: None,
            radius: 4.0,
            padding_x: 4.0,
            padding_y: 2.0,
            gap: 4.0,
        }
    }
}

impl PillStyle {
    /// Resolves dimensions to finite values for native and browser layout.
    pub fn normalized(self) -> Self {
        Self {
            size: dimension(self.size).max(1.0),
            weight: self.weight.clamp(1, 1000),
            radius: dimension(self.radius),
            padding_x: dimension(self.padding_x),
            padding_y: dimension(self.padding_y),
            gap: dimension(self.gap),
            ..self
        }
    }
}

/// A single-line capsule whose label and optional icon share one inline box.
#[derive(Clone, Debug, PartialEq)]
pub struct InlinePill {
    pub icon: Option<NodeIcon>,
    pub label: Arc<str>,
    pub style: PillStyle,
}

impl InlinePill {
    /// Returns the visual label as one line, replacing each line break with a space.
    pub fn layout_label(&self) -> Cow<'_, str> {
        const LINE_BREAKS: [char; 4] = ['\r', '\n', '\u{2028}', '\u{2029}'];
        if self.label.contains(LINE_BREAKS) {
            Cow::Owned(self.label.replace("\r\n", " ").replace(LINE_BREAKS, " "))
        } else {
            Cow::Borrowed(&self.label)
        }
    }

    /// Attaches this pill to logical text. The text engine measures its intrinsic size and baseline.
    pub fn attachment(self, range: Range<usize>) -> InlineAttachment {
        InlineAttachment {
            range,
            size: Size::new(0.0, 0.0),
            align: InlineAlign::Baseline,
            baseline: None,
            content: InlineContent::Pill(self),
        }
    }
}

/// Visual content embedded in a text line.
#[derive(Clone, Debug, PartialEq)]
pub enum InlineContent {
    Spacer {
        width: f32,
    },
    Image {
        image: Image,
        fit: ObjectFit,
        radius: f32,
    },
    /// A viewport-managed image in a `text` view. The attachment size reserves its line space.
    ImageSource {
        source: ImageSource,
        fit: ObjectFit,
        radius: f32,
    },
    Icon {
        icon: NodeIcon,
        color: Option<ColorValue>,
    },
    Vector {
        ops: Arc<[CanvasOp]>,
    },
    Pill(InlinePill),
}

/// An object associated with a logical range in the containing text.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineAttachment {
    /// An empty range inserts at the given byte. A nonempty range replaces the glyphs while
    /// retaining the source text for copying and accessibility.
    pub range: Range<usize>,
    /// Reserved size for fixed attachments. The text engine measures pills intrinsically.
    pub size: Size,
    /// Alignment of a fixed attachment. Pills align to their label baseline.
    pub align: InlineAlign,
    /// The distance from the top of a baseline-aligned fixed object to its baseline, in logical
    /// pixels. `None` uses the bottom edge. Pills use the measured label baseline.
    pub baseline: Option<f32>,
    pub content: InlineContent,
}

impl InlineAttachment {
    /// The fixed layout size. Spacers contribute only horizontal advance, and pills are intrinsic.
    pub fn layout_size(&self) -> Size {
        match self.content {
            InlineContent::Spacer { width } => Size::new(dimension(width), 0.0),
            InlineContent::Pill(_) => Size::new(0.0, 0.0),
            _ => Size::new(dimension(self.size.width), dimension(self.size.height)),
        }
    }

    /// The baseline within the resolved object bounds, if specified.
    pub fn layout_baseline(&self) -> Option<f32> {
        if matches!(self.content, InlineContent::Pill(_)) {
            return None;
        }
        self.baseline.filter(|offset| offset.is_finite()).map(|offset| offset.clamp(0.0, self.layout_size().height))
    }

    /// Checks UTF-8 boundaries and that no two attachments consume the same source bytes.
    pub fn valid_ranges(attachments: &[Self], text: &str) -> bool {
        let mut ranges: Vec<_> = attachments.iter().map(|attachment| &attachment.range).collect();
        ranges.sort_unstable_by_key(|range| (range.start, range.end));
        let mut end = 0;
        ranges.into_iter().all(|range| {
            let valid = range.start >= end && text.get(range.clone()).is_some();
            end = range.end;
            valid
        })
    }
}

fn dimension(value: f32) -> f32 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

impl RichSpan {
    /// Sets vertical padding in logical pixels.
    pub fn padding_y(mut self, padding: f32) -> Self {
        self.padding_y = Some(padding);
        self
    }

    /// Set the type style for this span.
    pub fn font_style(mut self, style: FontStyle) -> Self {
        self.italic = style == FontStyle::Italic;
        self
    }
}

/// A layout engine's visual text geometry. Rectangles are relative to `origin`.
/// All source positions are UTF-8 byte offsets in the layout's displayed document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextGeometry {
    pub origin: Point,
    pub lines: Arc<[TextLine]>,
}

/// A visual line of the displayed document.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    pub range: Range<usize>,
    pub rect: Rect,
    /// Top of the typographic glyph band, relative to the text origin.
    pub glyph_top: f32,
    /// Height of the glyph band after clamping it to the line box.
    pub glyph_height: f32,
    /// Grapheme boxes in visual order, with their logical ranges.
    pub fragments: Arc<[TextFragment]>,
}

/// A visible grapheme's byte range and the direction of its advance.
#[derive(Clone, Debug, PartialEq)]
pub struct TextFragment {
    pub range: Range<usize>,
    pub rect: Rect,
    pub rtl: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_surrounding_keeps_directional_selection_and_rejects_partial_codepoints() {
        let mut document = TextDocument::new("A😀中BZ".into(), 8, 5);
        assert!(!document.apply(&TextEdit::DeleteSurrounding { before_bytes: 3, after_bytes: 1 }));
        assert_eq!(document.committed(), ("A😀中BZ", 8, 5));
        assert!(document.apply(&TextEdit::DeleteSurrounding { before_bytes: 4, after_bytes: 1 }));
        assert_eq!(document.committed(), ("A中Z", 4, 1));
    }

    #[test]
    fn input_traits_deserialize_partial_platform_hints() {
        let traits: InputTraits =
            serde_json::from_str(r#"{"keyboard_type":"number","content_type":"one_time_code","autocorrect":"off"}"#).unwrap();
        assert_eq!(traits.keyboard_type, KeyboardType::Number);
        assert_eq!(traits.content_type, TextContentType::OneTimeCode);
        assert_eq!(traits.autocorrect, Autocorrect::Off);
        assert_eq!(traits.return_key, ReturnKeyType::Default);
        assert_eq!(traits.autocapitalize, None);
        assert!(size_of::<InputTraits>() <= 5);
        assert_eq!(serde_json::from_value::<InputTraits>(serde_json::to_value(traits).unwrap()).unwrap(), traits);
    }

    #[test]
    fn pill_layout_preserves_logical_bytes_and_flattens_visual_line_breaks() {
        let pill = InlinePill { icon: None, label: Arc::from(" A\r\nB\rC\nD\u{2028}E\u{2029}F "), style: PillStyle::default() };
        assert_eq!(pill.layout_label(), " A B C D E F ");
        let attachment = pill.attachment(3..9);
        assert_eq!(attachment.range, 3..9);
        assert_eq!(attachment.align, InlineAlign::Baseline);
        assert_eq!(attachment.layout_baseline(), None);
    }

    #[test]
    fn marking_and_unmarking_preserves_reverse_utf8_selection() {
        let mut document = TextDocument::new("a界b".into(), 4, 1);
        let edit =
            TextEdit::Mark { text: "語".into(), selection: Some(Range { start: 3, end: 1 }), replacement: None, clauses: SmallVec::new() };
        assert!(document.apply(&edit));
        assert_eq!(document.committed(), ("a界b", 4, 1));
        assert_eq!(document.text(), "a語b");
        assert_eq!(document.selection_endpoints(), Some((4, 1)));
        assert_eq!(document.marked(), Some(1..4));
        assert!(!format!("{document:?} {edit:?}").contains("語"));
        assert!(document.apply(&TextEdit::Unmark));
        assert_eq!(document.committed(), ("a語b", 4, 1));
        assert_eq!(document.marked(), None);
    }

    #[test]
    fn a_published_draft_preserves_its_exact_text_and_committed_selection() {
        let mut document = TextDocument::new("A界Z".into(), 4, 1);
        assert!(document.sync_composition("你好Z", 3..6, Some((6, 0))));
        assert_eq!(document.text(), "你好Z");
        assert_eq!(document.selection_endpoints(), Some((6, 0)));
        assert!(!document.sync_composition("你好Z", 1..6, None));
        assert_eq!(document.marked(), Some(3..6));
        assert!(document.apply(&TextEdit::Cancel));
        assert_eq!(document.text(), "A界Z");
        assert_eq!(document.selection_endpoints(), Some((4, 1)));
    }
}
