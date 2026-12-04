//! Cell-native declarations consumed by terminal hosts.

use super::El;
use crate::tui::{BorderStyle, BorderTitle, CellEffectHint, CellMetadata, FrameBuffer};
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

    pub fn frame_buffer(mut self, frame: impl Into<Arc<FrameBuffer>>) -> Self {
        self.terminal_metadata().frame = Some(frame.into());
        self
    }
}
