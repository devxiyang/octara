//! The rendering view translates UIKit's text protocol into shared editor inputs.

use super::view::{NativeWindow, ViewState};
use crate::os::{ActiveEditorView, PlatformEvent, PlatformKey, PointerPhase, WindowHostEvent};
use crate::text_bridge::{HostTextBridge, native_range, utf16_offset, utf16_range};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSNotification, NSNotificationCenter, NSNumber,
    NSPoint, NSRange, NSRect, NSSet, NSSize, NSString,
};
use objc2_ui_kit::{
    NSUnderlineStyle, NSUnderlineStyleAttributeName, NSWritingDirection, UIEvent, UIKeyCommand, UIKeyInput, UIKeyModifierFlags,
    UIKeyboardDidChangeFrameNotification, UIKeyboardType, UIKeyboardWillChangeFrameNotification, UIKeyboardWillHideNotification, UIPress,
    UIPressPhase, UIPressesEvent, UIReturnKeyType, UITextAutocapitalizationType, UITextAutocorrectionType, UITextContentTypeEmailAddress,
    UITextContentTypeNewPassword, UITextContentTypeOneTimeCode, UITextContentTypePassword, UITextContentTypeTelephoneNumber,
    UITextContentTypeURL, UITextContentTypeUsername, UITextInput, UITextInputDelegate, UITextInputStringTokenizer, UITextInputTokenizer,
    UITextInputTraits, UITextLayoutDirection, UITextPosition, UITextRange, UITextSelectionRect, UITextStorageDirection, UITouch, UIView,
};
use octara::EditorRope;
use octara_core::model::geometry::{Point, Rect};
use octara_core::model::input::{EditorCommand, Key, KeyEvent, Modifiers};
use octara_core::model::text::{
    AutoCapitalize, Autocorrect, ClauseStyle, InputTraits, KeyboardType, MarkedClause, ReturnKeyType, TextContentType, TextEdit,
};
use serde_json::{Value, json};
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use std::ops::Range;

mod objects;
use objects::{Position, SelectionRect, SelectionState, TextRange, offsets, position};

#[derive(Default)]
pub(super) struct EditorState {
    bridge: RefCell<HostTextBridge>,
    delegate: RefCell<Weak<ProtocolObject<dyn UITextInputDelegate>>>,
    marked_style: RefCell<Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>>,
    // UIKit can hide its selection independently of the editor's anchor and caret.
    selection_hidden: Cell<bool>,
}

mod content;
pub(super) use content::ContentView;

impl ContentView {
    pub(super) fn native_container(&self) -> &UIView {
        &self.ivars().native_container
    }

    fn native_hit(&self, point: NSPoint, hit: Retained<UIView>) -> Retained<UIView> {
        let native = self.native_container();
        if !hit.isDescendantOfView(native) {
            return hit;
        }
        let logical = Point::new(point.x as f32, point.y as f32);
        if !std::ptr::eq(&*hit, native) && self.ivars().native_hit_test.borrow().as_ref().is_some_and(|test| test(logical)) {
            hit
        } else {
            self.as_super().retain()
        }
    }

    fn route_presses(&self, presses: &NSSet<UIPress>, phase: UIPressPhase, forward: impl FnOnce(&NSSet<UIPress>)) {
        if let Some(window) = self.window().and_then(|window| window.downcast::<NativeWindow>().ok()) {
            window.route_presses(presses, phase, forward);
        } else {
            forward(presses);
        }
    }

    fn editor(&self) -> &EditorState {
        &self.ivars().editor
    }

    fn traits(&self) -> InputTraits {
        self.editor().bridge.borrow().session().map_or_else(InputTraits::default, |session| session.traits)
    }

    fn position_offset(&self, native: &UITextPosition, offset: isize) -> Option<Retained<UITextPosition>> {
        let offset = position(native)?.checked_add_signed(offset)?;
        (offset <= self.document_length()).then(|| Position::make(self.mtm(), offset))
    }

    fn grapheme_range(&self, offset: usize, backward: bool) -> Option<Retained<UITextRange>> {
        let bridge = self.editor().bridge.borrow();
        let rope = bridge.session()?.rope();
        let start = utf16_offset(rope, offset);
        let end = rope.grapheme_edge(start, backward)?;
        self.range(rope, start.min(end)..start.max(end))
    }

    fn document_length(&self) -> usize {
        self.editor().bridge.borrow().session().map_or(0, |session| session.rope().len_utf16())
    }

    fn range(&self, rope: &EditorRope, range: Range<usize>) -> Option<Retained<UITextRange>> {
        Some(TextRange::make(self.mtm(), native_range(rope, range)?))
    }

    fn byte_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let bridge = self.editor().bridge.borrow();
        utf16_range(bridge.session()?.rope(), range)
    }

    fn has_copyable_selection(&self) -> bool {
        let editor = self.editor();
        !editor.selection_hidden.get()
            && editor
                .bridge
                .borrow()
                .session()
                .is_some_and(|session| !session.secure && session.selected_range().is_some_and(|range| !range.is_empty()))
    }

    fn wake_editor(&self) {
        self.ivars().sender.send_event(PlatformEvent::UserWake);
    }

    fn edit(&self, edit: TextEdit) {
        if self.editor().bridge.borrow_mut().edit(edit) {
            self.editor().selection_hidden.set(false);
            self.wake_editor();
        }
    }

    fn command(&self, command: EditorCommand) {
        if self.editor().bridge.borrow_mut().command(command) {
            if matches!(command, EditorCommand::SelectAll | EditorCommand::DeleteBackward) {
                self.editor().selection_hidden.set(false);
            }
            self.wake_editor();
        }
    }

    fn route_editor_key(&self, key: Key, modifiers: Modifiers) {
        if !self.offers_editor_keys() {
            return;
        }
        let event = PlatformKey { event: Some(KeyEvent::new(key, modifiers)), text: None };
        super::app::send_key(PlatformEvent::Key { window: self.ivars().id, event });
    }

    fn offers_editor_keys(&self) -> bool {
        let bridge = self.editor().bridge.borrow();
        bridge.session().is_some() && !bridge.is_composing()
    }

    fn mark(&self, text: String, selected: NSRange, attributed: Option<&NSAttributedString>) {
        if text.is_empty() {
            self.edit(TextEdit::Cancel);
            return;
        }
        let rope = EditorRope::new(&text);
        let length = rope.len_utf16();
        let start = selected.location.min(length);
        let end = start.saturating_add(selected.length).min(length);
        let selection = utf16_range(&rope, start..end);
        let style = self.editor().marked_style.borrow();
        // SAFETY: This key is an immutable UIKit constant.
        let underline = unsafe { NSUnderlineStyleAttributeName };
        let default_style = style.as_ref().and_then(|style| style.objectForKey(underline)).as_deref().and_then(clause_style);
        let mut clauses = SmallVec::new();
        if let Some(attributed) = attributed {
            let mut index = 0;
            while index < attributed.length() {
                let mut run = NSRange::new(0, 0);
                // SAFETY: The index is within the native string and the range is writable.
                let value = unsafe { attributed.attribute_atIndex_effectiveRange(underline, index, &mut run) };
                let end = run.location + run.length;
                let range = utf16_offset(&rope, index)..utf16_offset(&rope, end);
                let style = value.as_deref().and_then(clause_style).or(default_style);
                append_clauses(&mut clauses, range, selection.as_ref(), style);
                index = end;
            }
        } else {
            append_clauses(&mut clauses, 0..rope.len(), selection.as_ref(), default_style);
        }
        self.edit(TextEdit::Mark { text, selection, replacement: None, clauses });
    }

    fn project(&self, range: Range<usize>) -> NSRect {
        let bridge = self.editor().bridge.borrow();
        let Some(session) = bridge.session() else { return NSRect::ZERO };
        let Some(range) = utf16_range(session.rope(), range) else { return NSRect::ZERO };
        let rect = if session.secure { session.caret } else { session.first_rect(range).map(|(_, rect)| rect) };
        rect.map_or(NSRect::ZERO, to_native_rect)
    }

    fn project_selection(&self, offsets: Range<usize>) -> Retained<NSArray<UITextSelectionRect>> {
        let bridge = self.editor().bridge.borrow();
        let Some(session) = bridge.session() else { return NSArray::new() };
        let Some(range) = utf16_range(session.rope(), offsets) else { return NSArray::new() };
        if session.secure || range.is_empty() {
            return NSArray::new();
        }
        let rects: Vec<_> = session
            .selection_rects(range.clone())
            .into_iter()
            .map(|part| {
                SelectionRect::make(
                    self.mtm(),
                    SelectionState {
                        rect: to_native_rect(part.rect),
                        rtl: part.rtl,
                        start: part.range.contains(&range.start),
                        end: part.range.start < range.end && range.end <= part.range.end,
                    },
                )
            })
            .collect();
        NSArray::from_retained_slice(&rects)
    }

    fn text_offset_at(&self, point: NSPoint) -> Option<usize> {
        let bridge = self.editor().bridge.borrow();
        let session = bridge.session()?;
        let rope = session.rope();
        let closest = (!session.secure)
            .then(|| session.closest_character_index_at(Point::new(point.x as f32, point.y as f32)))
            .flatten()
            .or_else(|| session.selection().map(|(_, focus)| focus))
            .unwrap_or_else(|| rope.len());
        rope.byte_to_utf16(closest)
    }

    fn sync_editor(&self, input: &ActiveEditorView<'_>) {
        let changes = self.editor().bridge.borrow().sync_changes(Some(input));
        let text_changed = changes.text_changed || changes.composition_changed;
        let delegate = self.editor().delegate.borrow().load();
        let native = Some(ProtocolObject::from_ref(self));
        if let Some(delegate) = &delegate {
            if text_changed {
                delegate.textWillChange(native);
            }
            if changes.selection_changed {
                delegate.selectionWillChange(native);
            }
        }
        self.editor().bridge.borrow_mut().sync(Some(input));
        if changes.selection_changed {
            self.editor().selection_hidden.set(false);
        }
        if let Some(delegate) = &delegate {
            if changes.selection_changed {
                delegate.selectionDidChange(native);
            }
            if text_changed {
                delegate.textDidChange(native);
            }
        }
    }
}

fn delete_marked_backward(
    rope: &EditorRope,
    marked: Range<usize>,
    selection: Option<Range<usize>>,
    clauses: &[MarkedClause],
) -> Option<TextEdit> {
    let selected = selection.clone().unwrap_or(marked.end..marked.end);
    let start =
        if selected.is_empty() && selected.start <= marked.end { rope.grapheme_edge(selected.start, true)? } else { selected.start };
    let deleted = start.max(marked.start)..selected.end.min(marked.end);
    if deleted.is_empty() {
        return None;
    }
    if deleted == marked {
        return Some(TextEdit::Cancel);
    }

    let deleted = deleted.start - marked.start..deleted.end - marked.start;
    let mut text = rope.slice(marked)?;
    text.replace_range(deleted.clone(), "");
    let shift = |offset: usize| offset - offset.saturating_sub(deleted.start).min(deleted.len());
    let clauses = clauses
        .iter()
        .filter_map(|clause| {
            let range = shift(clause.range.start)..shift(clause.range.end);
            (!range.is_empty()).then_some(MarkedClause { range, style: clause.style })
        })
        .collect();
    Some(TextEdit::Mark { text, selection: selection.map(|_| deleted.start..deleted.start), replacement: None, clauses })
}

fn clause_style(value: &AnyObject) -> Option<ClauseStyle> {
    let value = value.downcast_ref::<NSNumber>()?.integerValue();
    let style = NSUnderlineStyle::from_bits_retain(value);
    if style.contains(NSUnderlineStyle::Thick) || style.contains(NSUnderlineStyle::Double) {
        Some(ClauseStyle::ActiveClause)
    } else if style.contains(NSUnderlineStyle::Single) {
        Some(ClauseStyle::Clause)
    } else {
        None
    }
}

// UIKit supplies one marked-text style for a plain string. The selected part
// identifies the active clause when the input method does not supply styled runs.
fn append_clauses(
    clauses: &mut SmallVec<[MarkedClause; 4]>,
    range: Range<usize>,
    selected: Option<&Range<usize>>,
    style: Option<ClauseStyle>,
) {
    if range.is_empty() {
        return;
    }
    let selected = selected.filter(|selected| !selected.is_empty());
    if let Some(selected) = selected.filter(|_| style != Some(ClauseStyle::ActiveClause)) {
        let active = range.start.max(selected.start)..range.end.min(selected.end);
        if !active.is_empty() {
            for (range, style) in [
                (range.start..active.start, ClauseStyle::Clause),
                (active.clone(), ClauseStyle::ActiveClause),
                (active.end..range.end, ClauseStyle::Clause),
            ] {
                if !range.is_empty() {
                    clauses.push(MarkedClause { range, style });
                }
            }
            return;
        }
    }
    if let Some(style) = style.or(selected.map(|_| ClauseStyle::Clause)) {
        clauses.push(MarkedClause { range, style });
    }
}

pub(super) struct TextInput {
    content: Retained<ContentView>,
    observer: Retained<KeyboardObserver>,
    active: bool,
    loaded_traits: InputTraits,
}

impl TextInput {
    pub(super) fn new(content: Retained<ContentView>) -> Self {
        let view = Weak::new(&*content);
        let refresh: Box<dyn Fn()> = Box::new(move || {
            if let Some(view) = view.load() {
                view.refresh_viewport();
            }
        });
        // SAFETY: Register a main-thread observer with a selector accepting NSNotification.
        let observer: Retained<KeyboardObserver> = unsafe {
            let observer: Retained<KeyboardObserver> = msg_send![super(content.mtm().alloc::<KeyboardObserver>().set_ivars(refresh)), init];
            let center = NSNotificationCenter::defaultCenter();
            for name in [UIKeyboardWillChangeFrameNotification, UIKeyboardDidChangeFrameNotification, UIKeyboardWillHideNotification] {
                center.addObserver_selector_name_object(&observer, sel!(keyboardChanged:), Some(name), None);
            }
            observer
        };
        Self { content, observer, active: true, loaded_traits: InputTraits::default() }
    }

    pub(super) fn sync(&mut self, input: Option<&ActiveEditorView<'_>>) {
        let Some(input) = input.filter(|_| self.active) else {
            self.retire();
            return;
        };
        let same_session = {
            let bridge = self.content.editor().bridge.borrow();
            bridge.session().is_some_and(|session| session.id == input.session && session.secure == input.secure)
        };
        if same_session {
            self.content.sync_editor(input);
            let traits = self.content.traits();
            if traits != self.loaded_traits && !self.is_composing() {
                self.loaded_traits = traits;
                self.content.reloadInputViews();
            }
        } else {
            self.retire();
            self.content.editor().selection_hidden.set(false);
            self.content.editor().bridge.borrow_mut().sync(Some(input));
            self.loaded_traits = self.content.traits();
        }
        self.focus();
    }

    fn retire(&mut self) {
        if self.content.canBecomeFirstResponder() {
            self.content.resignFirstResponder();
            let editor = self.content.editor();
            editor.bridge.borrow_mut().clear();
            editor.marked_style.borrow_mut().take();
            editor.selection_hidden.set(false);
            if self.active
                && let Some(window) = self.content.window().filter(|window| window.isKeyWindow())
            {
                window.becomeFirstResponder();
            }
        }
    }

    pub(super) fn focus(&self) {
        if self.active && self.content.canBecomeFirstResponder() && !self.content.isFirstResponder() {
            self.content.becomeFirstResponder();
        }
    }

    pub(super) fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.retire();
        }
    }

    pub(super) fn drain(&self, out: &mut Vec<WindowHostEvent>) {
        self.content.editor().bridge.borrow_mut().drain(out);
    }

    pub(super) fn is_composing(&self) -> bool {
        self.content.editor().bridge.borrow().is_composing()
    }

    pub(super) fn is_focused(&self) -> bool {
        self.content.isFirstResponder()
    }

    pub(super) fn inspect(&self) -> Value {
        let bridge = self.content.editor().bridge.borrow();
        json!({
            "allowed": bridge.session().is_some(),
            "native_focus": self.content.isFirstResponder(),
            "key_window": self.content.window().is_some_and(|window| window.isKeyWindow()),
            "has_marked": bridge.is_composing(),
            "keyboard_inset": super::scene::keyboard_inset(&self.content),
        })
    }
}

impl Drop for TextInput {
    fn drop(&mut self) {
        self.retire();
        // SAFETY: This is the observer registered by this UI-thread adapter.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(&self.observer) };
    }
}

define_class!(
    // SAFETY: The NSObject subclass is initialized on the UIKit main thread.
    // Keyboard notifications deliver the selector's NSNotification on that thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraKeyboardObserver"]
    #[ivars = Box<dyn Fn()>]
    struct KeyboardObserver;

    impl KeyboardObserver {
        #[unsafe(method(keyboardChanged:))]
        fn changed(&self, _: &NSNotification) {
            (self.ivars())();
        }
    }
);

fn to_native_rect(rect: Rect) -> NSRect {
    NSRect::new(NSPoint::new(f64::from(rect.x), f64::from(rect.y)), NSSize::new(f64::from(rect.w), f64::from(rect.h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_backspace_deletes_one_grapheme_and_preserves_clauses() {
        let rope = EditorRope::new("Aか👩‍🚀なZ");
        let clauses =
            [MarkedClause { range: 0..14, style: ClauseStyle::ActiveClause }, MarkedClause { range: 14..17, style: ClauseStyle::Clause }];
        assert_eq!(
            delete_marked_backward(&rope, 1..18, Some(15..15), &clauses),
            Some(TextEdit::Mark {
                text: "かな".into(),
                selection: Some(3..3),
                replacement: None,
                clauses: [
                    MarkedClause { range: 0..3, style: ClauseStyle::ActiveClause },
                    MarkedClause { range: 3..6, style: ClauseStyle::Clause },
                ]
                .into_iter()
                .collect(),
            })
        );
    }

    #[test]
    fn marked_backspace_clips_selection_and_cancels_an_empty_mark() {
        let rope = EditorRope::new("AかなZ");
        assert_eq!(
            delete_marked_backward(&rope, 1..7, Some(0..4), &[]),
            Some(TextEdit::Mark { text: "な".into(), selection: Some(0..0), replacement: None, clauses: SmallVec::new() })
        );
        assert_eq!(delete_marked_backward(&rope, 1..7, Some(1..1), &[]), None);
        assert_eq!(delete_marked_backward(&rope, 1..7, Some(8..8), &[]), None);
        assert_eq!(delete_marked_backward(&rope, 1..7, Some(0..8), &[]), Some(TextEdit::Cancel));
    }
}
