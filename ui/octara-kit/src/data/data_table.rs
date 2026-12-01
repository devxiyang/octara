//! Styled table columns, sorting, resizing, and virtual rows.

use crate::{
    KitLocale, TOUCH_TARGET,
    action::button::{ButtonVariant, Size},
    row_value,
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;
use octara_headless::{DataTableState, data::data_table::SortDirection};
use std::{cmp::Ordering, fmt::Display as KeyDisplay, hash::Hash};

use super::{ROW_GROUP, collection_row, reveal_actions, separator};

type Comparator<C, T> = dyn Fn(&C, &T, &T) -> Ordering;
type DefaultCell<K, C, T> = fn(&mut BuildCx<'_>, &C, &K, RowSignal<T>) -> El;
type RowActions<K, T> = dyn Fn(&mut BuildCx<'_>, &K, RowSignal<T>) -> View;

/// A table with persistent headers and a keyed virtual scrollport.
#[must_use]
pub struct DataTable<K, C, T, F = DefaultCell<K, C, T>> {
    root: Root,
    table: TableParts<K, C, T>,
    render_cell: F,
}

struct TableParts<K, C, T> {
    state: DataTableState<K, C>,
    rows: ReadList<K, T>,
    options: VirtualOptions<K, T>,
    compare: Option<Box<Comparator<C, T>>>,
    row_actions: Option<Box<RowActions<K, T>>>,
    header_style: StylePatch,
    body_style: StylePatch,
    row_style: StylePatch,
    cell_style: StylePatch,
    actions_style: StylePatch,
}

/// Creates a table. Set its height or give it a bounded flex slot to size the scrollport.
pub fn data_table<K, C, T>(state: DataTableState<K, C>, rows: impl IntoReadList<K, T>) -> DataTable<K, C, T> {
    DataTable {
        root: Root::default(),
        table: TableParts {
            state,
            rows: rows.into_read_list(),
            options: VirtualOptions::default(),
            compare: None,
            row_actions: None,
            header_style: StylePatch::default(),
            body_style: StylePatch::default(),
            row_style: StylePatch::default(),
            cell_style: StylePatch::default(),
            actions_style: StylePatch::default(),
        },
        render_cell: |_, _, _, _| el(),
    }
}

impl_styled!([K, C, T, F] DataTable<K, C, T, F>);

impl<K, C, T, F> DataTable<K, C, T, F> {
    pub fn label(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.label(value);
        self
    }

    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.test_id(value);
        self
    }

    /// Enables sortable columns using a comparator for the supplied column key.
    pub fn sort_by(mut self, compare: impl Fn(&C, &T, &T) -> Ordering + 'static) -> Self {
        self.table.compare = Some(Box::new(compare));
        self
    }

    /// Supplies the cell builder used for each resident row and column.
    pub fn cell<G>(self, render: G) -> DataTable<K, C, T, G>
    where
        G: Fn(&mut BuildCx<'_>, &C, &K, RowSignal<T>) -> El + Clone + 'static,
    {
        DataTable { root: self.root, table: self.table, render_cell: render }
    }

    /// Configures virtual row measurements and residency.
    pub fn virtualized(mut self, options: VirtualOptions<K, T>) -> Self {
        self.table.options = options;
        self
    }

    /// Supplies secondary actions that reveal on hover, keyboard focus, or touch.
    pub fn row_actions<V: IntoView>(mut self, render: impl Fn(&mut BuildCx<'_>, &K, RowSignal<T>) -> V + 'static) -> Self {
        self.table.row_actions = Some(Box::new(move |build, key, row| render(build, key, row).into_view()));
        self
    }

    pub fn style_header(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.table.header_style = style(self.table.header_style);
        self
    }

    pub fn style_body(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.table.body_style = style(self.table.body_style);
        self
    }

    pub fn style_row(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.table.row_style = style(self.table.row_style);
        self
    }

    pub fn style_cell(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.table.cell_style = style(self.table.cell_style);
        self
    }

    pub fn style_actions(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.table.actions_style = style(self.table.actions_style);
        self
    }
}

impl<K, C, T, F> DataTable<K, C, T, F>
where
    K: Clone + Eq + Hash + 'static,
    C: Clone + Eq + Hash + KeyDisplay + 'static,
    T: Clone + PartialEq + 'static,
    F: Fn(&mut BuildCx<'_>, &C, &K, RowSignal<T>) -> El + Clone + 'static,
{
    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let table = self.table;
        let state = table.state;
        let sorting = table.compare.is_some();
        let sorted = match table.compare {
            Some(compare) => state.sorted_rows(build, table.rows, compare),
            None => table.rows,
        };
        let columns = state.columns();
        let locale = KitLocale::get(build);
        let headers = table_header(&table.header_style)
            .child(each(columns, move |build, column, source| column_header(build, state, column, source, locale, sorting)));
        let render_cell = self.render_cell;
        let cell_style = table.cell_style;
        let row_actions = table.row_actions;
        let row_style = table.row_style;
        let actions_style = table.actions_style;
        let render = move |build: &mut BuildCx<'_>, key: &K, value: RowSignal<T>| {
            let row_key = key.clone();
            let render = render_cell.clone();
            let cell_style = cell_style.clone();
            let cells = each(columns, move |build, column, _| {
                let cell = render(build, column, &row_key, value).px_2().tabular_nums(true);
                state.cell(column_layout(cell, state, column.clone()).style_patch(&cell_style))
            });
            table_row(cells, row_actions.as_ref().map(|actions| actions(build, key, value)), &row_style, &actions_style)
        };
        let rows = state.virtual_rows(sorted, table.options, render);
        let body = state.body(col().grow(1.0).min_h_0().overflow_y(Overflow::Scroll).style_patch(&table.body_style)).child(rows);
        self.root.apply(state.root(build_inner(headers, body)))
    }
}

fn build_inner(headers: El, body: El) -> El {
    col()
        .min_w_0()
        .min_h_0()
        .border(1.0)
        .border_color(ColorToken::Border)
        .rounded_md()
        .overflow_x(Overflow::Hidden)
        .overflow_y(Overflow::Hidden)
        .child(headers)
        .child(separator())
        .child(body)
}

fn table_header(style: &StylePatch) -> El {
    row().role(Role::Row).bg(ColorToken::Surface).border(1.0).border_color(Color::TRANSPARENT).style_patch(style)
}

fn table_row(cells: View, actions: Option<View>, row_style: &StylePatch, actions_style: &StylePatch) -> El {
    let mut item = collection_row(row()).tabular_nums(true).child(cells);
    if let Some(actions) = actions {
        item = item
            .relative()
            .group(ROW_GROUP)
            .track_interaction()
            .child(reveal_actions(ROW_GROUP, actions).absolute().end(sp(2.0)).top(0.0).bottom(0.0).style_patch(actions_style));
    }
    item.style_patch(row_style)
}

impl<K, C, T, F> IntoView for DataTable<K, C, T, F>
where
    K: Clone + Eq + Hash + 'static,
    C: Clone + Eq + Hash + KeyDisplay + 'static,
    T: Clone + PartialEq + 'static,
    F: Fn(&mut BuildCx<'_>, &C, &K, RowSignal<T>) -> El + Clone + 'static,
{
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}

fn column_header<K, C>(
    build: &mut BuildCx<'_>,
    state: DataTableState<K, C>,
    column: &C,
    source: RowSignal<octara_headless::data::data_table::Column>,
    locale: KitLocale,
    sorting: bool,
) -> El
where
    K: Clone + Eq + 'static,
    C: Clone + Eq + Hash + 'static,
{
    let (has_divider, sortable) = build.read(|read| read.with(source, |value| (value.width.is_some(), value.sortable)));
    let title =
        text(bind(move |read| row_value(source, read, |col| col.label.clone()))).min_w_0().text_size(FontSizeToken::Sm).text_weight(500);
    let content = if sortable && sorting {
        let sort = column.clone();
        state.sort_button(
            button_part(
                row().align(AlignItems::Center).gap_1().child(title).child(
                    text(bind(move |read| match state.sort_direction(read, &sort) {
                        Some(SortDirection::Ascending) => "↑",
                        Some(SortDirection::Descending) => "↓",
                        None => "",
                    }))
                    .a11y_hidden(),
                ),
                Size::Sm,
                ButtonVariant::Ghost,
            )
            .justify(JustifyContent::Start)
            .label(bind(move |read| locale.sort_column.replace("{item}", &row_value(source, read, |column| column.label.clone())))),
            column,
        )
    } else {
        title.px_2().min_h(sp(6.5))
    };
    let mut header = row().align(AlignItems::Center).child(content.grow(1.0).min_w_0());
    if has_divider {
        header = header.child(
            state.resize_handle(
                build,
                el().label(bind(move |read| {
                    locale.resize_column.replace("{item}", &row_value(source, read, |column| column.label.clone()))
                }))
                .w(sp(1.75))
                .when(When::Touch, |style| style.min_w(TOUCH_TARGET).min_h(TOUCH_TARGET))
                .h_full()
                .min_h(sp(6.5))
                .justify(JustifyContent::Center)
                .cursor(CursorStyle::ResizeLeftRight)
                .focus_visible(|style| style.bg(ColorToken::Focus.alpha(0.3)))
                .child(el().w(1.0).h_full().bg(ColorToken::Border).a11y_hidden()),
                column,
            ),
        );
    }
    state.column_header(build, column_layout(header, state, column.clone()), column)
}

fn column_layout<K, C>(element: El, state: DataTableState<K, C>, column: C) -> El
where
    K: Clone + Eq + 'static,
    C: Clone + Eq + Hash + 'static,
{
    element.min_w_0().style_with(move |read, style| {
        if let Some(width) = state.column_width(read, &column) { style.w(width).shrink_0().grow(0.0) } else { style.grow(1.0).basis(0.0) }
    })
}
