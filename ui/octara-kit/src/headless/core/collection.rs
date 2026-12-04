//! Keyed navigation and selection shared by composite controls.

use std::hash::Hash;

use octara::prelude::*;

mod roving_focus;
pub(crate) mod search;
mod selection;
mod typeahead;

pub use roving_focus::{Navigation, RovingFocus};
pub use selection::SelectionModel;
pub use typeahead::Typeahead;

/// A simple option model for pickers and radio groups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub description: String,
    pub disabled: bool,
}

impl Choice {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), description: String::new(), disabled: false }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// Tracks a logical active key independently of the rows currently mounted.
pub struct Collection<K, T> {
    rows: ReadList<K, T>,
    enabled: ReadList<K, T>,
    labels: ReadList<K, (String, String)>,
    active: Signal<Option<K>>,
    activation: Signal<u64>,
    search: Typeahead,
}

impl<K, T> Copy for Collection<K, T> {}

impl<K, T> Clone for Collection<K, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Clone + Eq + Hash + 'static> Collection<K, Choice> {
    pub fn choices(b: &mut BuildCx<'_>, rows: impl IntoReadList<K, Choice>) -> Self {
        Self::new(b, rows, |row| &row.label, |row| row.disabled)
    }
}

impl<K: Clone + Eq + Hash + 'static, T: 'static> Collection<K, T> {
    pub fn new(
        b: &mut BuildCx<'_>,
        rows: impl IntoReadList<K, T>,
        label: impl Fn(&T) -> &str + 'static,
        disabled: impl Fn(&T) -> bool + 'static,
    ) -> Self {
        let rows = rows.into_read_list();
        let enabled = rows.filter(b, move |row| !disabled(row));
        let labels = rows.map(b, move |row| {
            let label = label(row);
            (label.to_owned(), label.trim_start().to_lowercase())
        });
        let active = b.signal(None::<K>);
        let activation = b.signal(0_u64);
        let search = Typeahead::new(b);
        b.watch(
            move |r| r.get(active).filter(|key| r.rank(enabled, key).is_none()),
            move |w, stale, _| {
                if let Some(key) = stale
                    && w.read(|r| r.get(active).as_ref() == Some(key) && r.rank(enabled, key).is_none())
                {
                    w.set_if_changed(active, None);
                }
            },
        );
        Self { rows, enabled, labels, active, activation, search }
    }

    pub(crate) fn matching(self, build: &mut BuildCx<'_>, query: Binding<String>) -> Self {
        let matched = build.memo(move |read| {
            let query = read.with(query, |query| query.to_lowercase());
            if query.is_empty() {
                return None;
            }
            Some(
                search::indexed_rows(read, self.labels)
                    .into_iter()
                    .filter_map(|(key, (_, label))| label.contains(&query).then_some(key))
                    .collect::<std::collections::HashSet<_>>(),
            )
        });
        let contains = |key: &K, matched: &Option<std::collections::HashSet<K>>| matched.as_ref().is_none_or(|keys| keys.contains(key));
        Self {
            rows: self.rows.filter_keys_with(build, matched, contains),
            enabled: self.enabled.filter_keys_with(build, matched, contains),
            labels: self.labels.filter_keys_with(build, matched, contains),
            ..self
        }
    }

    pub fn rows(self) -> ReadList<K, T> {
        self.rows
    }

    pub fn enabled(self) -> ReadList<K, T> {
        self.enabled
    }

    /// Whether the collection has no available choices.
    pub fn is_empty(self, r: &mut ReadCx<'_>) -> bool {
        r.len(self.enabled) == 0
    }

    pub fn is_enabled(self, r: &mut ReadCx<'_>, key: &K) -> bool {
        r.rank(self.enabled, key).is_some()
    }

    pub fn label(self, r: &mut ReadCx<'_>, key: &K) -> Option<String> {
        r.with_row(self.labels, key, |row| row.map(|(label, _)| label.clone()))
    }

    pub fn active(self, r: &mut ReadCx<'_>) -> Option<K> {
        r.get(self.active).filter(|key| self.is_enabled(r, key))
    }

    pub fn set_active(self, w: &mut WriteCx<'_>, key: Option<K>) -> Option<K> {
        let key = key.filter(|key| w.read(|r| self.is_enabled(r, key)));
        w.set_if_changed(self.active, key.clone());
        if key.is_some() {
            // An explicit jump can reveal the same logical key after manual scrolling.
            w.update(self.activation, |revision| *revision = revision.wrapping_add(1));
        }
        key
    }

    /// Moves the active key by one, wrapping at either end, or jumps to an endpoint.
    pub fn navigate(self, w: &mut WriteCx<'_>, movement: Navigation) -> Option<K> {
        self.navigate_when(w, movement, |_, _| true)
    }

    /// Navigates through the enabled keys that also pass a caller's interaction check.
    pub fn navigate_when(self, w: &mut WriteCx<'_>, movement: Navigation, eligible: impl Fn(&WriteCx<'_>, &K) -> bool) -> Option<K> {
        self.reset_typeahead(w);
        let current = w.get(self.active);
        let next = RovingFocus::vertical().wrap().target_when(w, self.enabled, current.as_ref(), movement, eligible);
        self.set_active(w, next)
    }

    /// Activates an enabled preferred key, or navigates from an unset active key.
    pub fn activate(self, w: &mut WriteCx<'_>, preferred: Option<K>, fallback: Navigation) -> Option<K> {
        self.activate_when(w, preferred, fallback, |_, _| true)
    }

    /// Applies a caller's interaction check to both the preferred key and fallback.
    pub fn activate_when(
        self,
        w: &mut WriteCx<'_>,
        preferred: Option<K>,
        fallback: Navigation,
        eligible: impl Fn(&WriteCx<'_>, &K) -> bool,
    ) -> Option<K> {
        self.reset_typeahead(w);
        let preferred = preferred.filter(|key| eligible(w, key));
        self.set_active(w, preferred).or_else(|| self.navigate_when(w, fallback, eligible))
    }

    /// Extends a case-insensitive prefix within 500 ms. A repeated initial cycles through matches.
    pub fn typeahead(self, w: &mut WriteCx<'_>, character: char) -> Option<K> {
        self.typeahead_when(w, character, |_, _| true)
    }

    /// Searches enabled rows that also pass a caller's interaction check.
    pub fn typeahead_when(self, w: &mut WriteCx<'_>, character: char, eligible: impl Fn(&WriteCx<'_>, &K) -> bool) -> Option<K> {
        let active = w.get(self.active);
        self.search
            .search_prefix(w, character, self.enabled, active.as_ref(), |w, key, prefix, pattern| {
                w.with_row(self.labels, key, |row| {
                    row.is_some_and(|(_, label)| pattern.map_or_else(|| label.starts_with(prefix), |pattern| pattern.matches_prefix(label)))
                }) && eligible(w, key)
            })
            .and_then(|key| self.set_active(w, Some(key)))
    }

    pub fn reset_typeahead(self, w: &mut WriteCx<'_>) {
        self.search.reset(w);
    }

    /// Reveals the active key in a virtual list after its container is ready to scroll.
    ///
    /// Attach `geometry` to the element that directly contains `virtual_each`.
    pub fn observe_virtual(self, b: &mut BuildCx<'_>, container: impl Into<String>, geometry: Signal<Option<LayoutBox>>) {
        let container = container.into();
        b.watch(
            move |r| {
                let active = r.get(geometry).is_some().then(|| self.active(r)).flatten();
                (active, r.get(self.activation), r.list_topology_cursor(self.rows))
            },
            move |w, (active, _, _), _| {
                if let Some(active) = active {
                    w.reveal_row(&container, active.clone());
                }
            },
        );
    }
}
