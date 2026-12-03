//! Grouped commands and fuzzy filtering for a palette presented inside a dialog.

use octara::prelude::*;

use crate::headless::{Collection, ComboboxState, SelectionModel, core::collection::search::indexed_rows};

mod search;

use search::{PaletteIndex, QueryScratch};

/// An action shown in the palette. Its list key identifies the dispatched command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub label: String,
    pub description: String,
    pub group: String,
    pub keywords: String,
    pub shortcut: String,
    pub disabled: bool,
}

impl Command {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            description: String::new(),
            group: String::new(),
            keywords: String::new(),
            shortcut: String::new(),
            disabled: false,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = group.into();
        self
    }

    pub fn keywords(mut self, keywords: impl Into<String>) -> Self {
        self.keywords = keywords.into();
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = shortcut.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// A matching action with the group heading to display, if this is the first match in that group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandMatch {
    pub command: Command,
    pub heading: Option<String>,
}

/// Fuzzy command search and selection within a surrounding dialog.
#[derive(Clone, Copy)]
pub struct CommandPaletteState(ComboboxState<String, CommandMatch>);

impl CommandPaletteState {
    /// Place the input and options together inside the dialog and autofocus the input.
    pub fn new(
        b: &mut BuildCx<'_>,
        commands: impl IntoReadList<String, Command>,
        on_choose: impl Fn(&mut WriteCx<'_>, String) + 'static,
    ) -> Self {
        let query = b.signal(String::new());
        let commands = commands.into_read_list();
        let index = b.memo_with(PaletteIndex::new(Vec::new()), move |r, index| {
            *index = PaletteIndex::new(indexed_rows(r, commands));
            true
        });
        let mut scratch = QueryScratch::default();
        let matches = b.derive_list(move |r| {
            let query = r.get(query).to_lowercase();
            r.with(index, |index| index.matches(&query, &mut scratch))
        });
        let collection = Collection::new(b, matches, |row| &row.command.label, |row| row.command.disabled);
        let available = b.signal(true);
        let selected = b.binding(
            |_| None,
            move |w, key| {
                if let Some(key) = key {
                    on_choose(w, key);
                }
            },
        );
        let picker =
            ComboboxState::with_collection(b, collection, SelectionModel::Single(selected), query, available.into()).within_layer();
        b.watch(|_| true, move |w, _, _| picker.open(w));
        Self(picker)
    }

    pub fn input(self, element: TextInput) -> TextInput {
        self.0.input(element)
    }

    /// The shared picker used to bind the palette's result list and options.
    pub fn picker(self) -> ComboboxState<String, CommandMatch> {
        self.0
    }
}
