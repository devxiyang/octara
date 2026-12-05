//! A fixed-header table whose body mounts only the visible row band.

use crate::{TuiTheme, button};
use octara::prelude::*;
use octara::tui::TuiClipboardKey;
use std::{cmp::Ordering, hash::Hash, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnSize {
    Fixed(u16),
    Fill,
    Auto,
}

#[derive(Clone, Debug)]
pub struct DataColumn {
    pub label: Arc<str>,
    pub align: TextAlign,
    pub width: ColumnSize,
}

impl DataColumn {
    pub fn new(label: impl Into<Arc<str>>, width: ColumnSize) -> Self {
        Self { label: label.into(), align: TextAlign::Start, width }
    }

    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sort {
    column: Option<usize>,
    descending: bool,
}

impl Sort {
    fn toggle(self, column: usize) -> Self {
        Self { column: Some(column), descending: self.column == Some(column) && !self.descending }
    }
}

#[derive(PartialEq, Eq, Debug)]
struct SortValue {
    text: String,
    descending: bool,
}

impl PartialOrd for SortValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SortValue {
    fn cmp(&self, other: &Self) -> Ordering {
        let compare = match (self.text.parse::<i128>(), other.text.parse::<i128>()) {
            (Ok(a), Ok(b)) => a.cmp(&b).then_with(|| self.text.cmp(&other.text)),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            _ => self.text.cmp(&other.text),
        };
        self.descending.cmp(&other.descending).then(if self.descending { compare.reverse() } else { compare })
    }
}

/// Mounts a keyed table. Up/Down selects a row, Left/Right selects a cell,
/// Ctrl+C copies the row, and Alt+C copies the active cell.
pub fn data_table<K>(
    build: &mut BuildCx<'_>,
    id: impl Into<Arc<str>>,
    rows: impl IntoReadList<K, Vec<String>>,
    columns: impl Into<Arc<[DataColumn]>>,
    selection: impl Into<Binding<Option<K>>>,
) -> El
where
    K: Clone + Eq + Hash + 'static,
{
    let id = id.into();
    let columns = columns.into();
    let selection = selection.into();
    let clipboard = build.env_key::<TuiClipboardKey>();
    let sort = build.signal(Sort::default());
    let cell = build.signal(0_usize);
    let rows = rows.into_read_list();
    let sorted = rows.sort_by_with(build, sort, |row, sort| SortValue {
        text: sort.column.and_then(|index| row.get(index)).cloned().unwrap_or_default(),
        descending: sort.descending,
    });
    let widths = build.memo({
        let columns = columns.clone();
        move |read| column_widths(read, rows, &columns)
    });
    let mut header = hstack().height(1).shrink(0.0).fill_width().semantic_role(SemanticRole::Item).selectable(false);
    for (index, column) in columns.iter().enumerate() {
        let label = column.label.clone();
        header = header.child(sized(
            button(
                move |read: &mut ReadCx<'_>| {
                    let state = read.get(sort);
                    let indicator = if state.column != Some(index) {
                        ""
                    } else if state.descending {
                        " ↓"
                    } else {
                        " ↑"
                    };
                    format!("{label}{indicator}")
                },
                move |write| {
                    let current = write.get(sort);
                    write.set(sort, current.toggle(index));
                },
            )
            .semantic_role(SemanticRole::Heading)
            .on_key(move |write, event| {
                let descending = match event.key {
                    Key::Up => false,
                    Key::Down => true,
                    _ => return false,
                };
                write.set(sort, Sort { column: Some(index), descending });
                true
            }),
            widths,
            index,
        ));
    }
    let copy_id = id.clone();
    let keyboard_id = id.clone();
    let semantic_id = id.clone();
    let column_count = columns.len();
    let columns_for_keys = columns.clone();
    let body = vstack()
        .id(id.clone())
        .min_height(0)
        .grow(1.0)
        .fill_width()
        .overflow_y(Overflow::Scroll)
        .focusable()
        .on_key(move |write, event| {
            let count = write.read(|read| read.len(sorted));
            if count == 0 {
                return false;
            }
            let selected = write.get(selection);
            let rank = selected.as_ref().and_then(|key| write.read(|read| read.rank(sorted, key)));
            match (event.key, event.modifiers) {
                (Key::Up | Key::Down, mods) if mods.is_empty() => {
                    let index = match (event.key, rank) {
                        (Key::Up, Some(index)) => index.saturating_sub(1),
                        (Key::Down, Some(index)) => (index + 1).min(count - 1),
                        _ => 0,
                    };
                    if let Some(key) = write.read(|read| read.row(sorted, index)) {
                        write.reveal_row(&keyboard_id, key.clone());
                        write.set(selection, Some(key));
                    }
                }
                (Key::Left | Key::Right, mods) if mods.is_empty() => {
                    let current = write.get(cell);
                    let next = if event.key == Key::Left {
                        current.saturating_sub(1)
                    } else {
                        (current + 1).min(columns_for_keys.len().saturating_sub(1))
                    };
                    write.set(cell, next);
                }
                (Key::Char('c'), Modifiers::CTRL | Modifiers::ALT) => {
                    let Some(clipboard) = clipboard.as_ref() else { return false };
                    let Some(key) = selected else { return false };
                    let value = write.read(|read| read.with_row(sorted, &key, |row| row.cloned()));
                    let Some(value) = value else { return false };
                    let copy = if event.modifiers == Modifiers::ALT {
                        let Some(item) = value.get(write.get(cell)) else { return false };
                        item.clone()
                    } else {
                        value.join("\t")
                    };
                    clipboard.copy(&copy);
                }
                _ => return false,
            }
            true
        })
        .child(virtual_each(sorted, VirtualOptions { estimated_row_height: 1.0, ..Default::default() }, move |_, key, row| {
            let selected = key.clone();
            let mut result = hstack().height(1).fill_width().semantic_role(SemanticRole::Item).style_in_env(move |read, env, patch| {
                if read.get(selection).as_ref() == Some(&selected) { patch.background(TuiTheme::read(read, env).active) } else { patch }
            });
            for (index, column) in columns.iter().enumerate() {
                let key = key.clone();
                let port = id.clone();
                result = result.child(sized(
                    text(move |read: &mut ReadCx<'_>| read.with(row, |value| value.get(index).cloned().unwrap_or_default()))
                        .text_align(column.align)
                        .semantic_role(SemanticRole::Item)
                        .text_overflow(TextOverflow::Ellipsis)
                        .selectable(false)
                        .on_tap(move |write| {
                            write.set(selection, Some(key.clone()));
                            write.set(cell, index);
                            write.focus(&port);
                        }),
                    widths,
                    index,
                ));
            }
            result
        }))
        .test_id(copy_id);
    vstack()
        .fill()
        .min_height(0)
        .semantic_role(SemanticRole::Table)
        .semantic_key(semantic_id.clone())
        .semantic_data(move |read| {
            let order = read.get(sort);
            let selected = read.get(selection).as_ref().and_then(|key| read.rank(sorted, key));
            crate::semantic::object([
                ("rows", read.len(sorted).into()),
                ("columns", column_count.into()),
                ("selected_row", selected.map_or(SemanticValue::Null, SemanticValue::from)),
                ("sort_column", order.column.map_or(SemanticValue::Null, SemanticValue::from)),
                ("descending", order.descending.into()),
            ])
        })
        .semantic_action("sort", "sort({column, descending}) with a zero-based column", move |write, args| {
            let Some(args) = args else { return false };
            let Some(column) = args.get("column").and_then(index).filter(|&column| column < column_count) else { return false };
            let descending = args.get("descending").and_then(SemanticValue::as_bool).unwrap_or(false);
            write.set(sort, Sort { column: Some(column), descending });
            true
        })
        .semantic_action("select", "select([row]) with a zero-based row number string", move |write, args| {
            let Some([row]) = args.and_then(SemanticValue::as_array).map(Vec::as_slice) else { return false };
            let Some(row) = row.as_str().and_then(|row| row.parse::<usize>().ok()) else { return false };
            let Some(key) = write.read(|read| read.row(sorted, row)) else { return false };
            write.reveal_row(&semantic_id, key.clone());
            write.set(selection, Some(key));
            true
        })
        .child(header)
        .child(rule())
        .child(body)
}

fn index(value: &SemanticValue) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

fn rule() -> El {
    hstack().height(1).fill_width().shrink(0.0).cell_rule().semantic_role(SemanticRole::Container).selectable(false).pointer_events_none()
}

fn column_widths<K: Clone + Eq + Hash + 'static>(
    read: &mut ReadCx<'_>,
    rows: ReadList<K, Vec<String>>,
    columns: &[DataColumn],
) -> Vec<Option<f32>> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| match column.width {
            ColumnSize::Fixed(width) => Some(f32::from(width.max(1))),
            ColumnSize::Fill => None,
            ColumnSize::Auto => {
                let mut width = column.label.chars().count() + 3;
                // Bound intrinsic sampling independently of document size.
                for rank in 0..read.len(rows).min(32) {
                    if let Some(key) = read.row(rows, rank) {
                        width =
                            width.max(read.with_row(rows, &key, |row| {
                                row.and_then(|row| row.get(index)).map_or(0, |value| value.chars().count() + 1)
                            }));
                    }
                }
                Some(width.min(48) as f32)
            }
        })
        .collect()
}

fn sized(element: El, widths: ReadSignal<Vec<Option<f32>>>, index: usize) -> El {
    element.min_width(0).style_with(move |read, patch| match read.with(widths, |widths| widths[index]) {
        Some(width) => patch.width(width).shrink(0.0),
        None => patch.basis(0).grow(1.0),
    })
}
