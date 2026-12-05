use octara::Styled;
use octara::tui::ScrollbackCommitSink;
use octara::{IntoView, Rich, View, text};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

enum Entry {
    View(View),
    Paragraph(Rich, bool),
    EndTurn,
}

#[derive(Clone, Default)]
pub struct ScrollbackSink(Rc<RefCell<VecDeque<Entry>>>);

impl ScrollbackSink {
    /// Queues a snapshot for the next frame. Capture current values in the
    /// submitted view so it can mount in an independent history layout.
    /// Returns false when 512 snapshots are already waiting.
    pub fn commit(&self, view: impl IntoView) -> bool {
        self.push(Entry::View(view.into_view()))
    }

    /// Queues already parsed paragraph runs for terminal history.
    /// Inline attachments use the standard offscreen view path.
    pub fn commit_paragraph(&self, paragraph: Rich) -> bool {
        if paragraph.attachments().is_empty() {
            self.push(Entry::Paragraph(paragraph, false))
        } else {
            self.commit(text(paragraph).fill_width())
        }
    }

    fn push(&self, entry: Entry) -> bool {
        let mut queue = self.0.borrow_mut();
        if queue.len() >= 512 {
            return false;
        }
        queue.push_back(entry);
        true
    }

    pub(crate) fn take_views(&self, limit: usize, views: &mut Vec<View>) {
        let mut queue = self.0.borrow_mut();
        for _ in 0..limit {
            if !matches!(queue.front(), Some(Entry::View(_))) {
                break;
            }
            let Some(Entry::View(view)) = queue.pop_front() else { unreachable!() };
            views.push(view);
        }
    }

    pub(crate) fn paragraph_pending(&self) -> bool {
        matches!(self.0.borrow().front(), Some(Entry::Paragraph(..) | Entry::EndTurn))
    }

    pub(crate) fn take_paragraph(&self) -> Option<(Rich, bool)> {
        let mut queue = self.0.borrow_mut();
        if !matches!(queue.front(), Some(Entry::Paragraph(..))) {
            return None;
        }
        let Some(Entry::Paragraph(paragraph, prompt)) = queue.pop_front() else { unreachable!() };
        Some((paragraph, prompt))
    }

    pub(crate) fn take_turn_end(&self) -> bool {
        let mut queue = self.0.borrow_mut();
        if matches!(queue.front(), Some(Entry::EndTurn)) {
            queue.pop_front();
            true
        } else {
            false
        }
    }

    pub(crate) fn pending(&self) -> bool {
        !self.0.borrow().is_empty()
    }
}

impl ScrollbackCommitSink for ScrollbackSink {
    fn commit(&self, view: View) -> bool {
        self.push(Entry::View(view))
    }

    fn commit_paragraph(&self, paragraph: Rich) -> bool {
        ScrollbackSink::commit_paragraph(self, paragraph)
    }

    fn begin_turn(&self, prompt: Rich) -> bool {
        self.push(Entry::Paragraph(prompt, true))
    }

    fn end_turn(&self) -> bool {
        self.push(Entry::EndTurn)
    }
}
