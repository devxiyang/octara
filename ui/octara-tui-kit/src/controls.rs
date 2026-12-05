//! Keyboard-first terminal controls built on Octara authoring primitives.

use crate::{BorderStyle, TuiTheme, panel};
use octara::prelude::*;
use octara_kit::headless::{CheckboxState, PopoverState, RovingFocus, SelectionModel, SwitchState, TreeViewState};
use std::{fmt::Display, hash::Hash, sync::Arc};

pub use octara_kit::headless::TreeItem;

pub fn button(label: impl IntoText, action: impl Fn(&mut WriteCx<'_>) + 'static) -> El {
    button_surface(action).child(text(label))
}

pub(crate) fn button_surface(action: impl Fn(&mut WriteCx<'_>) + 'static) -> El {
    hstack()
        .min_height(1)
        .padding(Edges::horizontal(Length::Px(1.0)))
        .focusable()
        .selectable(false)
        .semantic_role(SemanticRole::Button)
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.elevated).foreground(theme.primary).ring_color(theme.focus_ring)
        })
        .hover(|patch| patch.underline(true))
        .focus_visible(|patch| patch.ring(1))
        .on_tap(action)
}

pub fn text_input(value: impl Into<Binding<String>>) -> TextInput {
    editor_chrome(terminal_editor(input().bind_value(value)))
}

pub fn text_area(value: impl Into<Binding<String>>) -> TextInput {
    editor_chrome(bare_text_area(value))
}

pub(crate) fn bare_text_area(value: impl Into<Binding<String>>) -> TextInput {
    terminal_editor(textarea().bind_value(value))
}

fn terminal_editor(editor: TextInput) -> TextInput {
    editor.cell_caret(octara::tui::TuiCaret::Bar).cursor(CursorStyle::IBeam).fill_width()
}

fn editor_chrome(editor: TextInput) -> TextInput {
    editor
        .padding(Edges::horizontal(Length::Px(1.0)))
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.elevated).foreground(theme.primary).ring_color(theme.focus_ring)
        })
        .focus_visible(|patch| patch.ring(1))
}

pub fn checkbox(value: impl Into<Binding<bool>>, label: impl IntoText) -> El {
    let value = value.into();
    binary_control(value, label, CheckboxState::controlled(value).checkbox(toggle_surface()))
}

pub fn switch(value: impl Into<Binding<bool>>, label: impl IntoText) -> El {
    let value = value.into();
    binary_control(value, label, SwitchState::controlled(value).switch(toggle_surface()))
}

fn toggle_surface() -> El {
    hstack().width(4).height(1).shrink(0.0).focus_visible(|patch| patch.ring(1))
}

fn binary_control(value: Binding<bool>, label: impl IntoText, toggle: El) -> El {
    hstack()
        .height(1)
        .spacing(1)
        .selectable(false)
        .on_tap(move |write| {
            let next = !write.get(value);
            write.set(value, next);
        })
        .child(toggle)
        .child(text(label))
}

pub fn tabs<T: AsRef<str>>(active: impl Into<Binding<usize>>, choices: &[T]) -> El {
    let active = active.into();
    let mut row = hstack().semantic_role(SemanticRole::TabList).height(1).shrink(0.0).spacing(1).selectable(false);
    for (index, label) in choices.iter().enumerate() {
        row = row.child(
            button_surface(move |write| write.set(active, index))
                .child(
                    text(move |read: &mut ReadCx<'_>| if read.get(active) == index { "▏" } else { " " })
                        .width(1)
                        .shrink(0.0)
                        .selectable(false)
                        .decorative(),
                )
                .child(text(label.as_ref().to_owned()))
                .semantic_role(SemanticRole::Tab)
                .selected(move |read: &mut ReadCx<'_>| read.get(active) == index)
                .style_in_env(move |read, env, patch| {
                    let theme = TuiTheme::read(read, env);
                    patch.foreground(if read.get(active) == index { theme.accent } else { theme.secondary })
                }),
        );
    }
    RovingFocus::horizontal().wrap().activate_on_navigation().group(row)
}

pub fn select(build: &mut BuildCx<'_>, selection: impl Into<Binding<usize>>, choices: impl Into<Arc<[String]>>) -> El {
    let selection = selection.into();
    let choices = choices.into();
    let labels = choices.clone();
    let open = PopoverState::new(build, false);
    let trigger = open
        .button(button(move |read: &mut ReadCx<'_>| labels.get(read.get(selection)).cloned().unwrap_or_else(|| "Select".into()), |_| {}));
    open.overlay(trigger, Placement::BELOW.gap(0.0).viewport_inset(1.0), None, move |_| {
        let mut options = panel(BorderStyle::Rounded, None).width(24).semantic_role(SemanticRole::List);
        for (index, label) in choices.iter().enumerate() {
            options = options.child(
                button(label.clone(), move |write| {
                    write.set(selection, index);
                    open.set_open(write, false);
                })
                .semantic_role(SemanticRole::Item),
            );
        }
        open.panel(RovingFocus::vertical().wrap().group(options))
    })
}

pub fn list<K, T>(
    rows: impl IntoReadList<K, T>,
    selection: SelectionModel<K>,
    mut label: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static,
) -> El
where
    K: Clone + Eq + Hash + 'static,
    T: 'static,
{
    RovingFocus::vertical().group(vstack().semantic_role(SemanticRole::List).fill().min_height(0).overflow_y(Overflow::Scroll).child(
        virtual_each(rows, VirtualOptions { estimated_row_height: 1.0, ..VirtualOptions::default() }, move |build, key, row| {
            let select = key.clone();
            let current = key.clone();
            label(build, key, row)
                .semantic_role(SemanticRole::Item)
                .height(1)
                .fill_width()
                .focusable()
                .selectable(false)
                .style_in_env(move |read, env, patch| {
                    let theme = TuiTheme::read(read, env);
                    if selection.contains(read, &current) { patch.background(theme.selection).underline(true) } else { patch }
                })
                .focus_visible(|patch| patch.ring(1))
                .on_tap(move |write| selection.select(write, select.clone()))
        }),
    ))
}

pub fn tree_view<K>(state: TreeViewState<K>) -> El
where
    K: Clone + Eq + Hash + Display + 'static,
{
    state.root(vstack().fill().min_height(0).overflow_y(Overflow::Scroll).child(state.virtual_rows(
        VirtualOptions { estimated_row_height: 1.0, ..VirtualOptions::default() },
        move |_, _, row| {
            text(move |read: &mut ReadCx<'_>| {
                read.with(row, |row| {
                    let icon = if !row.has_children {
                        " "
                    } else if row.expanded {
                        "▾"
                    } else {
                        "▸"
                    };
                    format!("{}{icon} {}", " ".repeat(row.depth.min(20) * 2), row.item.label)
                })
            })
            .height(1)
            .fill_width()
            .selectable(false)
            .focus_visible(|patch| patch.ring(1))
        },
    )))
}
