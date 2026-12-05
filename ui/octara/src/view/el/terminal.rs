//! Cell-native declarations consumed by terminal hosts.

use super::El;
use crate::tui::{BorderStyle, BorderTitle, CellEffectHint, CellMetadata, CellUnderline, FrameBuffer, TuiCaret};
use std::sync::Arc;

impl<C> El<C> {
    fn terminal_metadata(&mut self) -> &mut CellMetadata {
        self.props.rare_mut().terminal.get_or_insert_with(Box::default)
    }

    pub fn cell_border(mut self, border: BorderStyle) -> Self {
        self.terminal_metadata().border = Some(border);
        self
    }

    pub fn border_title(mut self, title: BorderTitle) -> Self {
        self.terminal_metadata().title = Some(title);
        self
    }

    pub fn cell_effect(mut self, effect: CellEffectHint) -> Self {
        self.terminal_metadata().effect = Some(effect);
        self
    }

    pub fn cell_shadow(mut self) -> Self {
        self.terminal_metadata().shadow = true;
        self
    }

    pub fn cell_underline(mut self, underline: CellUnderline) -> Self {
        self.terminal_metadata().underline = Some(underline);
        self
    }

    pub fn cell_caret(mut self, caret: TuiCaret) -> Self {
        self.terminal_metadata().caret = Some(caret);
        self
    }

    pub fn cell_caret_with(mut self, caret: impl FnMut(&mut octara_core::runtime::ReadCx<'_>) -> TuiCaret + 'static) -> Self {
        self.terminal_metadata();
        self.props.rare_mut().terminal_caret = Some(Box::new(caret));
        self
    }

    pub fn frame_buffer(mut self, frame: impl Into<Arc<FrameBuffer>>) -> Self {
        self.terminal_metadata().frame = Some(frame.into());
        self
    }
    /// Updates a cell canvas from a reactive computation.
    pub fn frame_buffer_with(mut self, frame: impl FnMut(&mut octara_core::runtime::ReadCx<'_>) -> Arc<FrameBuffer> + 'static) -> Self {
        self.terminal_metadata();
        self.props.rare_mut().terminal_frame = Some(Box::new(frame));
        self
    }
}
