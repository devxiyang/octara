//! A one-line filter with a shortcut scoped to its content.

use crate::text_input;
use octara::prelude::*;
use std::sync::Arc;

#[derive(Clone)]
pub struct FilterBar {
    content: Arc<str>,
    field: Arc<str>,
    query: Binding<String>,
}

/// Creates a filter bound to caller-owned text. Use [`FilterBar::bind_content`]
/// to give the filtered content a `/` shortcut.
pub fn filter_bar(content_id: impl Into<Arc<str>>, query: impl Into<Binding<String>>) -> FilterBar {
    let content = content_id.into();
    FilterBar { field: format!("{content}-filter").into(), content, query: query.into() }
}

impl FilterBar {
    pub fn view(&self) -> TextInput {
        let content = self.content.clone();
        let query = self.query;
        text_input(self.query)
            .test_id(self.field.clone())
            .height(1)
            .shrink(0.0)
            .min_width(0)
            .semantic_key(self.field.clone())
            .semantic_role(SemanticRole::Input)
            .semantic_label("Filter")
            .semantic_action("clear", "clear()", move |write, _| {
                write.set(query, String::new());
                true
            })
            .placeholder("Filter (/)")
            .on_key(move |write, event| {
                if event.modifiers.is_empty() && matches!(event.key, Key::Escape | Key::Enter) {
                    write.focus(&content);
                    return true;
                }
                false
            })
    }

    pub fn focus(&self, write: &mut WriteCx<'_>) {
        write.focus(&self.field);
    }

    /// Names the content and binds unmodified `/` when that element has focus.
    pub fn bind_content(&self, content: El) -> El {
        let filter = self.clone();
        content.id(self.content.clone()).test_id(self.content.clone()).focusable().on_key(move |write, event| {
            if event.key == Key::Char('/') && event.modifiers.is_empty() {
                filter.focus(write);
                return true;
            }
            false
        })
    }
}
