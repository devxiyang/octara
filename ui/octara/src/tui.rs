//! Terminal authoring contracts shared by hosts and component libraries.

pub use octara_core::model::terminal::*;
pub use octara_core::runtime::terminal::*;

use crate::{EnvKey, IntoView, Rich, Styled, View, text};
use std::rc::Rc;

pub struct TuiClipboardKey;

impl EnvKey for TuiClipboardKey {
    type Value = Rc<dyn ClipboardSink>;
}

pub trait ScrollbackCommitSink {
    fn commit(&self, view: View) -> bool;

    fn commit_paragraph(&self, paragraph: Rich) -> bool {
        self.commit(text(paragraph).fill_width().into())
    }

    fn begin_turn(&self, prompt: Rich) -> bool {
        self.commit_paragraph(prompt)
    }

    fn end_turn(&self) -> bool {
        false
    }
}

#[derive(Clone)]
pub struct ScrollbackCommit(Rc<dyn ScrollbackCommitSink>);

impl ScrollbackCommit {
    pub fn new(sink: impl ScrollbackCommitSink + 'static) -> Self {
        Self(Rc::new(sink))
    }

    pub fn commit(&self, view: impl IntoView) -> bool {
        self.0.commit(view.into_view())
    }

    pub fn commit_paragraph(&self, paragraph: Rich) -> bool {
        self.0.commit_paragraph(paragraph)
    }

    /// Commits a finalized prompt and begins its semantic output block.
    pub fn begin_turn(&self, prompt: Rich) -> bool {
        self.0.begin_turn(prompt)
    }

    /// Queues a semantic command end after all previously committed output.
    pub fn end_turn(&self) -> bool {
        self.0.end_turn()
    }
}

pub struct TuiScrollbackKey;

impl EnvKey for TuiScrollbackKey {
    type Value = ScrollbackCommit;
}
