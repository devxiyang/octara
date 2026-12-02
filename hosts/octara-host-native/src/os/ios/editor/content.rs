//! UIKit responder and text-input protocol registration.

use super::*;

define_class!(
    // SAFETY: UIView initialization, responder overrides and state access run on
    // the UIKit main thread.
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraView"]
    #[ivars = ViewState]
    pub(in crate::os::ios) struct ContentView;

    // SAFETY: UIView inherits NSObject's protocol methods through UIResponder.
    unsafe impl NSObjectProtocol for ContentView {}

    impl ContentView {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: NSPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            // SAFETY: UIView owns the hit-testing traversal and returns a retained object.
            let hit: Option<Retained<UIView>> = unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            hit.map(|hit| self.native_hit(point, hit))
        }

        #[unsafe(method(layoutSubviews))]
        fn layout(&self) {
            // SAFETY: Call UIView's layout before reading the resulting bounds.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.publish_geometry();
        }

        #[unsafe(method(didMoveToWindow))]
        fn moved_to_window(&self) {
            // SAFETY: Preserve UIView's window-attachment callback.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            if let Some(scene) = self.window().and_then(|window| window.windowScene()) {
                let scale = scene.screen().scale();
                if self.contentScaleFactor() != scale {
                    self.setContentScaleFactor(scale);
                }
            }
            self.publish_geometry();
        }

        #[unsafe(method(safeAreaInsetsDidChange))]
        fn safe_area_changed(&self) {
            // SAFETY: Preserve UIView's safe-area callback.
            let _: () = unsafe { msg_send![super(self), safeAreaInsetsDidChange] };
            self.refresh_viewport();
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touches(touches, event, PointerPhase::Started);
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn moved(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touches(touches, event, PointerPhase::Moved);
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touches(touches, event, PointerPhase::Ended);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn cancelled(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touches(touches, event, PointerPhase::Cancelled);
        }

        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            self.route_presses(presses, UIPressPhase::Began, |presses| {
                // SAFETY: UIKit's text system handles unconsumed keys for this responder.
                unsafe { msg_send![super(self), pressesBegan: presses, withEvent: event] }
            });
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            self.route_presses(presses, UIPressPhase::Ended, |presses| {
                // SAFETY: Forward UIKit's matching release.
                unsafe { msg_send![super(self), pressesEnded: presses, withEvent: event] }
            });
        }

        #[unsafe(method(pressesCancelled:withEvent:))]
        fn presses_cancelled(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            self.route_presses(presses, UIPressPhase::Cancelled, |presses| {
                // SAFETY: Forward UIKit's matching cancellation.
                unsafe { msg_send![super(self), pressesCancelled: presses, withEvent: event] }
            });
        }

        #[unsafe(method(isAccessibilityElement))]
        fn accessible(&self) -> bool {
            // The platform bridge supplies the semantic elements for this view.
            false
        }

        #[unsafe(method_id(accessibilityElements))]
        fn accessibility_elements(&self) -> Retained<NSArray> {
            self.ivars().accessibility_elements.borrow().clone().unwrap_or_default()
        }

        #[unsafe(method(setAccessibilityElements:))]
        fn set_accessibility_elements(&self, elements: Option<&NSArray>) {
            *self.ivars().accessibility_elements.borrow_mut() = elements.map(Message::retain);
        }

        #[unsafe(method(accessibilityElementCount))]
        fn accessibility_element_count(&self) -> isize {
            self.ivars().accessibility_elements.borrow().as_ref().map_or(0, |elements| elements.count() as isize)
        }

        #[unsafe(method_id(accessibilityElementAtIndex:))]
        fn accessibility_element(&self, index: isize) -> Option<Retained<AnyObject>> {
            self.ivars().accessibility_elements.borrow().as_ref().and_then(|elements| {
                usize::try_from(index).ok().filter(|&i| i < elements.count()).map(|i| elements.objectAtIndex(i))
            })
        }

        #[unsafe(method(indexOfAccessibilityElement:))]
        fn index_of_accessibility_element(&self, element: &AnyObject) -> isize {
            self.ivars().accessibility_elements.borrow().as_ref().and_then(|elements| {
                elements.iter().position(|entry| std::ptr::eq(&*entry, element)).map(|i| i as isize)
            }).unwrap_or(isize::MAX)
        }

        #[unsafe(method(canBecomeFirstResponder))]
        fn can_focus(&self) -> bool {
            self.editor().bridge.borrow().session().is_some()
        }

        #[unsafe(method_id(keyCommands))]
        fn key_commands(&self) -> Option<Retained<NSArray<UIKeyCommand>>> {
            self.offers_editor_keys().then(|| {
                let input = NSString::from_str("z");
                // SAFETY: The actions are implemented below with a single sender argument.
                let (undo, redo) = unsafe {
                    (
                        UIKeyCommand::keyCommandWithInput_modifierFlags_action(&input, UIKeyModifierFlags::Command, sel!(undo:), self.mtm()),
                        UIKeyCommand::keyCommandWithInput_modifierFlags_action(&input, UIKeyModifierFlags::Command | UIKeyModifierFlags::Shift, sel!(redo:), self.mtm()),
                    )
                };
                undo.setWantsPriorityOverSystemBehavior(true);
                redo.setWantsPriorityOverSystemBehavior(true);
                NSArray::from_retained_slice(&[undo, redo])
            })
        }

        #[unsafe(method(undo:))]
        fn undo_action(&self, _: Option<&AnyObject>) {
            self.route_editor_key(Key::Char('z'), Modifiers::META);
        }

        #[unsafe(method(redo:))]
        fn redo_action(&self, _: Option<&AnyObject>) {
            self.route_editor_key(Key::Char('z'), Modifiers::META | Modifiers::SHIFT);
        }

        #[unsafe(method(paste:))]
        fn paste_action(&self, _: Option<&AnyObject>) {
            self.command(EditorCommand::Paste);
        }

        #[unsafe(method(copy:))]
        fn copy_action(&self, _: Option<&AnyObject>) {
            self.command(EditorCommand::Copy);
        }

        #[unsafe(method(cut:))]
        fn cut_action(&self, _: Option<&AnyObject>) {
            self.command(EditorCommand::Cut);
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _: Option<&AnyObject>) {
            self.command(EditorCommand::SelectAll);
        }

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(&self, action: Sel, sender: Option<&AnyObject>) -> bool {
            if action == sel!(paste:) {
                self.canBecomeFirstResponder() && crate::os::ios::has_paste_items()
            } else if action == sel!(copy:) || action == sel!(cut:) {
                self.has_copyable_selection()
            } else if action == sel!(selectAll:) {
                self.document_length() > 0
            } else if action == sel!(undo:) || action == sel!(redo:) {
                self.offers_editor_keys()
            } else {
                // SAFETY: Forward validation of UIKit's other responder actions.
                let result: Bool = unsafe { msg_send![super(self), canPerformAction: action, withSender: sender] };
                result.as_bool()
            }
        }
    }

    // SAFETY: The optional trait getters use UIKit's selector signatures and
    // return the native enum or retained-object type for each trait.
    unsafe impl UITextInputTraits for ContentView {
        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            match self.traits().keyboard_type {
                KeyboardType::Default => UIKeyboardType::Default,
                KeyboardType::Email => UIKeyboardType::EmailAddress,
                KeyboardType::Number => UIKeyboardType::NumberPad,
                KeyboardType::Decimal => UIKeyboardType::DecimalPad,
                KeyboardType::Phone => UIKeyboardType::PhonePad,
                KeyboardType::Url => UIKeyboardType::URL,
                KeyboardType::Search => UIKeyboardType::WebSearch,
            }
        }

        #[unsafe(method(returnKeyType))]
        fn return_key(&self) -> UIReturnKeyType {
            match self.traits().return_key {
                ReturnKeyType::Default => UIReturnKeyType::Default,
                ReturnKeyType::Done => UIReturnKeyType::Done,
                ReturnKeyType::Go => UIReturnKeyType::Go,
                ReturnKeyType::Next => UIReturnKeyType::Next,
                ReturnKeyType::Search => UIReturnKeyType::Search,
                ReturnKeyType::Send => UIReturnKeyType::Send,
            }
        }

        #[unsafe(method(autocapitalizationType))]
        fn autocapitalize(&self) -> UITextAutocapitalizationType {
            match self.traits().autocapitalize.unwrap_or_default() {
                AutoCapitalize::Sentences => UITextAutocapitalizationType::Sentences,
                AutoCapitalize::Words => UITextAutocapitalizationType::Words,
                AutoCapitalize::Characters => UITextAutocapitalizationType::AllCharacters,
                AutoCapitalize::None => UITextAutocapitalizationType::None,
            }
        }

        #[unsafe(method(autocorrectionType))]
        fn autocorrect(&self) -> UITextAutocorrectionType {
            match self.traits().autocorrect {
                Autocorrect::Default => UITextAutocorrectionType::Default,
                Autocorrect::On => UITextAutocorrectionType::Yes,
                Autocorrect::Off => UITextAutocorrectionType::No,
            }
        }

        #[unsafe(method(isSecureTextEntry))]
        fn secure(&self) -> bool {
            self.editor().bridge.borrow().session().is_some_and(|session| session.secure)
        }

        #[unsafe(method_id(textContentType))]
        fn content_type(&self) -> Option<Retained<NSString>> {
            // SAFETY: UIKit exports these immutable content type constants.
            let native = unsafe {
                match self.traits().content_type {
                    TextContentType::None => None,
                    TextContentType::Username => Some(UITextContentTypeUsername),
                    TextContentType::Password => Some(UITextContentTypePassword),
                    TextContentType::NewPassword => Some(UITextContentTypeNewPassword),
                    TextContentType::OneTimeCode => Some(UITextContentTypeOneTimeCode),
                    TextContentType::Email => Some(UITextContentTypeEmailAddress),
                    TextContentType::Url => Some(UITextContentTypeURL),
                    TextContentType::Telephone => Some(UITextContentTypeTelephoneNumber),
                }
            };
            native.map(Message::retain)
        }
    }

    // SAFETY: All required key-input selectors match UIKit's signatures and
    // access only the main-thread editor.
    unsafe impl UIKeyInput for ContentView {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            self.document_length() != 0
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let text = text.to_string();
            if matches!(text.as_str(), "\n" | "\r") && !self.editor().bridge.borrow().is_composing() {
                self.route_editor_key(Key::Enter, Modifiers::empty());
            } else {
                self.edit(TextEdit::Insert { text, replacement: None });
            }
        }

        #[unsafe(method(deleteBackward))]
        fn backspace(&self) {
            let bridge = self.editor().bridge.borrow();
            let Some(session) = bridge.session() else { return };
            let Some(composition) = session.editor().composition() else {
                drop(bridge);
                self.command(EditorCommand::DeleteBackward);
                return;
            };
            let edit = delete_marked_backward(session.rope(), composition.marked(), session.selected_range(), composition.clauses());
            drop(bridge);
            if let Some(edit) = edit {
                self.edit(edit);
            }
        }
    }

    // SAFETY: The selector signatures match UITextInput. Native ranges and
    // positions are downcast before reading this editor's subclass ivars.
    unsafe impl UITextInput for ContentView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            let bridge = self.editor().bridge.borrow();
            bridge.session().and_then(|session| {
                let rope = session.rope();
                rope.slice(utf16_range(rope, offsets(range)?)?).map(|text| NSString::from_str(&text))
            })
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range(&self, range: &UITextRange, text: &NSString) {
            if let Some(replacement) = offsets(range).and_then(|range| self.byte_range(range)) {
                self.edit(TextEdit::Insert { text: text.to_string(), replacement: Some(replacement) });
            }
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_range(&self) -> Option<Retained<UITextRange>> {
            let editor = self.editor();
            editor.bridge.borrow().session().filter(|_| !editor.selection_hidden.get()).and_then(|session| {
                self.range(session.rope(), session.selected_range()?)
            })
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selection(&self, range: Option<&UITextRange>) {
            let Some(range) = range else {
                self.editor().selection_hidden.set(true);
                return;
            };
            let Some(range) = offsets(range).and_then(|range| self.byte_range(range)) else { return };
            self.editor().selection_hidden.set(false);
            let mut bridge = self.editor().bridge.borrow_mut();
            if bridge.session().and_then(|session| session.selected_range()).as_ref() != Some(&range)
                && bridge.select((range.start, range.end))
            {
                self.wake_editor();
            }
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_range(&self) -> Option<Retained<UITextRange>> {
            let bridge = self.editor().bridge.borrow();
            bridge.session().and_then(|session| self.range(session.rope(), session.marked_range()?))
        }

        #[unsafe(method_id(markedTextStyle))]
        fn marked_style(&self) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            self.editor().marked_style.borrow().clone()
        }

        /// # Safety
        /// A non-null style must be a live dictionary with attributed-string keys.
        #[unsafe(method(setMarkedTextStyle:))]
        unsafe fn set_marked_style(&self, style: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>) {
            *self.editor().marked_style.borrow_mut() = style.map(Message::retain);
        }

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked(&self, text: Option<&NSString>, selected: NSRange) {
            self.mark(text.map(ToString::to_string).unwrap_or_default(), selected, None);
        }

        #[unsafe(method(setAttributedMarkedText:selectedRange:))]
        fn set_attributed_marked(&self, text: Option<&NSAttributedString>, selected: NSRange) {
            self.mark(text.map(|text| text.string().to_string()).unwrap_or_default(), selected, text);
        }

        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            self.edit(TextEdit::Unmark);
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn begin_document(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), 0)
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_document(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), self.document_length())
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range(&self, from: &UITextPosition, to: &UITextPosition) -> Option<Retained<UITextRange>> {
            position(from).zip(position(to)).and_then(|(a, b)| {
                (a.max(b) <= self.document_length()).then(|| TextRange::make(self.mtm(), a.min(b)..a.max(b)))
            })
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn offset_position(&self, native: &UITextPosition, offset: isize) -> Option<Retained<UITextPosition>> {
            self.position_offset(native, offset)
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn offset_direction(&self, native: &UITextPosition, direction: UITextLayoutDirection, offset: isize) -> Option<Retained<UITextPosition>> {
            self.position_offset(native, if backward(direction) { offset.saturating_neg() } else { offset })
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare(&self, from: &UITextPosition, to: &UITextPosition) -> NSComparisonResult {
            use std::cmp::Ordering;
            match position(from).cmp(&position(to)) {
                Ordering::Less => NSComparisonResult::Ascending,
                Ordering::Equal => NSComparisonResult::Same,
                Ordering::Greater => NSComparisonResult::Descending,
            }
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn distance(&self, from: &UITextPosition, to: &UITextPosition) -> isize {
            (position(to).unwrap_or_default() as isize) - (position(from).unwrap_or_default() as isize)
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.editor().delegate.borrow().load()
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            *self.editor().delegate.borrow_mut() = delegate.map(Weak::new).unwrap_or_default();
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            // SAFETY: This view implements UITextInput and is a UIResponder.
            let tokenizer = unsafe { UITextInputStringTokenizer::initWithTextInput(self.mtm().alloc(), self) };
            ProtocolObject::from_retained(tokenizer)
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest(&self, range: &UITextRange, direction: UITextLayoutDirection) -> Option<Retained<UITextPosition>> {
            offsets(range).map(|range| Position::make(self.mtm(), if backward(direction) { range.start } else { range.end }))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extend_character(&self, native: &UITextPosition, direction: UITextLayoutDirection) -> Option<Retained<UITextRange>> {
            position(native).and_then(|offset| self.grapheme_range(offset, backward(direction)))
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn writing_direction(&self, native: &UITextPosition, direction: UITextStorageDirection) -> NSWritingDirection {
            let bridge = self.editor().bridge.borrow();
            let rtl = (|| {
                let session = bridge.session()?;
                if session.secure {
                    return None;
                }
                let rope = session.rope();
                let byte = utf16_offset(rope, position(native)?);
                let backward = direction == UITextStorageDirection::Backward;
                let edge = rope.grapheme_edge(byte, backward).or_else(|| rope.grapheme_edge(byte, !backward))?;
                session.selection_rects(byte.min(edge)..byte.max(edge)).first().map(|part| part.rtl)
            })();
            match rtl {
                Some(true) => NSWritingDirection::RightToLeft,
                Some(false) => NSWritingDirection::LeftToRight,
                None => NSWritingDirection::Natural,
            }
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_writing_direction(&self, _: NSWritingDirection, _: &UITextRange) {}

        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: &UITextRange) -> NSRect {
            offsets(range).map_or(NSRect::ZERO, |range| self.project(range))
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, native: &UITextPosition) -> NSRect {
            let Some(at) = position(native) else { return NSRect::ZERO };
            let mut rect = self.project(at..at);
            rect.size.width = 1.0;
            rect
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            offsets(range).map_or_else(NSArray::new, |range| self.project_selection(range))
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position(&self, point: NSPoint) -> Option<Retained<UITextPosition>> {
            self.text_offset_at(point).map(|offset| Position::make(self.mtm(), offset))
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_in_range(&self, point: NSPoint, range: &UITextRange) -> Option<Retained<UITextPosition>> {
            offsets(range).zip(self.text_offset_at(point))
                .and_then(|(range, offset)| {
                    let end = range.end.min(self.document_length());
                    (range.start <= end).then(|| Position::make(self.mtm(), offset.clamp(range.start, end)))
                })
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range(&self, point: NSPoint) -> Option<Retained<UITextRange>> {
            self.text_offset_at(point).and_then(|offset| self.grapheme_range(offset, false))
        }

        #[unsafe(method_id(textInputView))]
        fn input_view(&self) -> Retained<UIView> {
            Retained::into_super(self.retain())
        }
    }
);

fn backward(direction: UITextLayoutDirection) -> bool {
    matches!(direction, UITextLayoutDirection::Left | UITextLayoutDirection::Up)
}
