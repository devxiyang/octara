//! UIKit abstractions for UTF-16 text positions, ranges, and selection geometry.

use super::*;

define_class!(
    // SAFETY: UITextPosition is an abstract base class for a text input's own
    // position objects. This subclass stores the UTF-16 offset on the main thread.
    #[unsafe(super(UITextPosition))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraTextPosition"]
    #[ivars = usize]
    pub(super) struct Position;

    // SAFETY: UITextPosition inherits NSObject's protocol methods.
    unsafe impl NSObjectProtocol for Position {}
);

impl Position {
    pub(super) fn make(main: MainThreadMarker, offset: usize) -> Retained<UITextPosition> {
        // SAFETY: Initialize UIKit's abstract position with a concrete UTF-16 offset.
        let position: Retained<Self> = unsafe { msg_send![super(main.alloc::<Self>().set_ivars(offset)), init] };
        Retained::into_super(position)
    }
}

pub(super) fn position(native: &UITextPosition) -> Option<usize> {
    Some(*native.downcast_ref::<Position>()?.ivars())
}

define_class!(
    // SAFETY: The range subclass implements UITextRange's start, end and isEmpty
    // queries using the UTF-16 offsets expected by the main-thread text input.
    #[unsafe(super(UITextRange))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraTextRange"]
    #[ivars = Range<usize>]
    pub(super) struct TextRange;

    // SAFETY: UITextRange inherits NSObject's protocol methods.
    unsafe impl NSObjectProtocol for TextRange {}

    impl TextRange {
        #[unsafe(method_id(start))]
        fn start_position(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), self.ivars().start)
        }

        #[unsafe(method_id(end))]
        fn end_position(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), self.ivars().end)
        }

        #[unsafe(method(isEmpty))]
        fn empty(&self) -> bool {
            self.ivars().is_empty()
        }
    }
);

impl TextRange {
    pub(super) fn make(main: MainThreadMarker, offsets: Range<usize>) -> Retained<UITextRange> {
        // SAFETY: Initialize UIKit's abstract range with a concrete UTF-16 range.
        let range: Retained<Self> = unsafe { msg_send![super(main.alloc::<Self>().set_ivars(offsets)), init] };
        Retained::into_super(range)
    }
}

pub(super) fn offsets(native: &UITextRange) -> Option<Range<usize>> {
    Some(native.downcast_ref::<TextRange>()?.ivars().clone())
}

pub(super) struct SelectionState {
    pub(super) rect: NSRect,
    pub(super) rtl: bool,
    pub(super) start: bool,
    pub(super) end: bool,
}

define_class!(
    // SAFETY: The subclass supplies UIKit's selection geometry and direction
    // queries. Its initializer and access stay on the main thread.
    #[unsafe(super(UITextSelectionRect))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraTextSelectionRect"]
    #[ivars = SelectionState]
    pub(super) struct SelectionRect;

    // SAFETY: UITextSelectionRect inherits NSObject's protocol methods.
    unsafe impl NSObjectProtocol for SelectionRect {}

    impl SelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> NSRect {
            self.ivars().rect
        }

        #[unsafe(method(writingDirection))]
        fn direction(&self) -> NSWritingDirection {
            if self.ivars().rtl { NSWritingDirection::RightToLeft } else { NSWritingDirection::LeftToRight }
        }

        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().start
        }

        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().end
        }

        #[unsafe(method(isVertical))]
        fn vertical(&self) -> bool {
            false
        }
    }
);

impl SelectionRect {
    pub(super) fn make(main: MainThreadMarker, state: SelectionState) -> Retained<UITextSelectionRect> {
        // SAFETY: Initialize the selection rectangle on UIKit's thread with view coordinates.
        let rect: Retained<Self> = unsafe { msg_send![super(main.alloc::<Self>().set_ivars(state)), init] };
        Retained::into_super(rect)
    }
}
