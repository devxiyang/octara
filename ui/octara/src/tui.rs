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
}

pub struct TuiScrollbackKey;

impl EnvKey for TuiScrollbackKey {
    type Value = ScrollbackCommit;
}
