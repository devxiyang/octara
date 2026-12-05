//! Aligned terminal metadata with copyable values.

use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::TuiClipboardKey;
use std::{fmt::Display, hash::Hash, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyValue {
    pub key: Arc<str>,
    pub value: Arc<str>,
}

impl KeyValue {
    pub fn new(key: impl Into<Arc<str>>, value: impl Into<Arc<str>>) -> Self {
        Self { key: key.into(), value: value.into() }
    }
}

/// Displays a short keyed list of metadata. Click a value or focus it and
/// press Enter or Space to copy the full value through the terminal clipboard.
pub fn key_value_view<K>(build: &mut BuildCx<'_>, rows: impl IntoReadList<K, KeyValue>) -> El
where
    K: Clone + Eq + Hash + Display + 'static,
{
    let clipboard = build.env_key::<TuiClipboardKey>();
    let rows = rows.into_read_list();
    vstack()
        .fill_width()
        .min_width(0)
        .semantic_role(SemanticRole::Table)
        .semantic_label("Metadata")
        .semantic_data(move |read| crate::semantic::object([("rows", read.len(rows).into())]))
        .child(each(rows, move |_, _, row| {
            let mut value = text(move |read: &mut ReadCx<'_>| read.try_with(row, |entry| entry.value.clone()).unwrap_or_default())
                .min_width(0)
                .basis(0)
                .grow(1.0)
                .truncate()
                .semantic_role(SemanticRole::Item)
                .selectable(false);
            if let Some(clipboard) = clipboard.clone() {
                value = value
                    .cursor(CursorStyle::PointingHand)
                    .focusable()
                    .semantic_role(SemanticRole::Button)
                    .semantic_label(move |read: &mut ReadCx<'_>| {
                        read.try_with(row, |entry| Arc::<str>::from(format!("Copy {}", entry.key))).unwrap_or_default()
                    })
                    .semantic_data(move |read| read.try_with(row, |entry| entry.value.as_ref().into()).unwrap_or(SemanticValue::Null))
                    .focus_visible(|patch| patch.ring(1))
                    .hover(|patch| patch.underline(true))
                    .on_tap(move |write| {
                        write.try_with(row, |entry| clipboard.copy(&entry.value));
                    });
            }
            hstack()
                .fill_width()
                .min_width(0)
                .height(1)
                .shrink(0.0)
                .spacing(1)
                .semantic_role(SemanticRole::Item)
                .child(
                    text(move |read: &mut ReadCx<'_>| read.try_with(row, |entry| entry.key.clone()).unwrap_or_default())
                        .width(16)
                        .max_width(fraction(0.45))
                        .shrink(0.0)
                        .truncate()
                        .semantic_role(SemanticRole::Item)
                        .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted)),
                )
                .child(value)
        }))
}
