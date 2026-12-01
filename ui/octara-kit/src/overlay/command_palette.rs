//! Themed command search and grouped action rows.

use crate::{
    KitLocale,
    input::choices::combobox_options,
    theme::{
        builder::{Root, impl_styled},
        parts::editor_style,
    },
};
use octara::prelude::*;
pub use octara_headless::overlay::command_palette::Command;
use octara_headless::{CommandPaletteState as HeadlessState, Control, DialogState};

use super::dialog::{Dialog, ModalParts};

/// A modal command search backed by a reactive collection of actions.
#[derive(Clone, Copy)]
pub struct CommandPaletteState {
    dialog: DialogState,
    palette: HeadlessState,
}

impl CommandPaletteState {
    pub fn new(
        build: &mut BuildCx<'_>,
        open: impl Into<Control<bool>>,
        commands: impl IntoReadList<String, Command>,
        on_choose: impl Fn(&mut WriteCx<'_>, String) + 'static,
    ) -> Self {
        let dialog = DialogState::new(build, open);
        let palette = HeadlessState::new(build, commands, move |write, key| {
            dialog.set_open(write, false);
            on_choose(write, key);
        });
        let picker = palette.picker();
        build.watch(
            move |read| dialog.is_open(read),
            move |write, &open, _| {
                if open {
                    picker.open(write);
                } else {
                    picker.close(write);
                    write.set_if_changed(picker.query(), String::new());
                }
            },
        );
        Self { dialog, palette }
    }

    pub fn is_open(self, read: &mut ReadCx<'_>) -> bool {
        self.dialog.is_open(read)
    }

    pub fn set_open(self, write: &mut WriteCx<'_>, open: bool) {
        self.dialog.set_open(write, open);
    }
}

/// Builder for a searchable modal command palette.
pub struct CommandPalette {
    root: Root,
    state: CommandPaletteState,
    adaptive: bool,
    parts: ModalParts,
    input: StylePatch,
    row: StylePatch,
}

pub fn command_palette(state: CommandPaletteState) -> CommandPalette {
    CommandPalette {
        root: Root::default(),
        state,
        adaptive: false,
        parts: ModalParts::new("command-palette", "Commands"),
        input: StylePatch::default(),
        row: StylePatch::default(),
    }
}

impl_styled!(CommandPalette);

impl CommandPalette {
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.parts.id = id.into();
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.parts.title = title.into();
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.parts.description = description.into();
        self
    }

    pub fn adaptive_sheet(mut self, enabled: bool) -> Self {
        self.adaptive = enabled;
        self
    }

    pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.parts.panel = style(self.parts.panel);
        self
    }

    pub fn style_backdrop(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.parts.backdrop = style(self.parts.backdrop);
        self
    }

    pub fn style_input(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.input = style(self.input);
        self
    }

    pub fn style_row(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.row = style(self.row);
        self
    }

    pub fn build(mut self) -> El {
        let id = self.parts.id.clone();
        let state = self.state.palette;
        let input_style = self.input;
        let row = self.row;
        self.parts.content = Some(Box::new(move |build| palette_content(build, state, &id, &input_style, &row).into_view()));
        Dialog::with_parts(self.state.dialog, self.root, self.parts, self.adaptive).build()
    }
}

impl IntoView for CommandPalette {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

fn palette_content(build: &mut BuildCx<'_>, state: HeadlessState, id: &str, input_style: &StylePatch, row_style: &StylePatch) -> El {
    let locale = KitLocale::get(build);
    col()
        .gap_2()
        .child(
            state.input(
                editor_style(input())
                    .style_patch(input_style)
                    .test_id(format!("{id}-search"))
                    .label(locale.search_commands)
                    .placeholder(locale.search_commands)
                    .autofocus(),
            ),
        )
        .child(combobox_options(build, Some(id), locale.commands, state.picker(), None, row_style, |_, _, matched| {
            let heading = show(
                move |read| read.try_with(matched, |row| row.heading.is_some()).unwrap_or(false),
                move |_| {
                    text(move |read: &mut ReadCx<'_>| crate::row_value(matched, read, |row| row.heading.clone().unwrap_or_default()))
                        .text_size(FontSizeToken::Xs)
                        .text_color(ColorToken::TextMuted)
                        .a11y_hidden()
                },
            );
            let shortcut = show(
                move |read| read.try_with(matched, |row| !row.command.shortcut.is_empty()).unwrap_or(false),
                move |_| {
                    text(move |read: &mut ReadCx<'_>| crate::row_value(matched, read, |row| row.command.shortcut.clone()))
                        .shrink_0()
                        .text_size(FontSizeToken::Xs)
                        .text_color(ColorToken::TextMuted)
                        .tabular_nums(true)
                        .select_none()
                        .a11y_hidden()
                },
            );
            col()
                .w_full()
                .min_w(0)
                .gap_1()
                .description(move |read: &mut ReadCx<'_>| {
                    crate::row_value(matched, read, |row| match (row.command.group.is_empty(), row.command.description.is_empty()) {
                        (true, _) => row.command.description.clone(),
                        (_, true) => row.command.group.clone(),
                        (false, false) => format!("{}. {}", row.command.group, row.command.description),
                    })
                })
                .child(heading)
                .child(
                    row()
                        .w_full()
                        .min_w(0)
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .child(
                            text(move |read: &mut ReadCx<'_>| crate::row_value(matched, read, |row| row.command.label.clone()))
                                .min_w(0)
                                .grow(1.0)
                                .text_overflow(TextOverflow::Ellipsis),
                        )
                        .child(shortcut),
                )
        }))
}
