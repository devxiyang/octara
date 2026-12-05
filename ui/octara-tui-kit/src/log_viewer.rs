//! Virtualized terminal logs with filtering, tail following, and inline details.

use crate::{FilterBar, KeyValue, TuiTheme, button, filter_bar, key_value_view};
use octara::model::scroll::ScrollAnchorPolicy;
use octara::prelude::*;
use std::{hash::Hash, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "ERR",
            Self::Warn => "WRN",
            Self::Info => "INF",
            Self::Debug => "DBG",
        }
    }

    fn tint(self, theme: TuiTheme) -> Color {
        match self {
            Self::Error => theme.danger,
            Self::Warn => theme.warning,
            Self::Info => theme.secondary,
            Self::Debug => theme.muted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogDetails {
    /// JSON text as supplied by the caller, including any indentation.
    Json(Arc<str>),
    Fields(Arc<[KeyValue]>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub level: LogLevel,
    pub message: Arc<str>,
    pub details: Option<LogDetails>,
}

impl LogEntry {
    pub fn new(level: LogLevel, message: impl Into<Arc<str>>) -> Self {
        Self { level, message: message.into(), details: None }
    }

    pub fn with_details(mut self, details: LogDetails) -> Self {
        self.details = Some(details);
        self
    }
}

#[derive(PartialEq, Eq)]
struct LogFilter {
    query: String,
    level: Option<LogLevel>,
}

impl LogFilter {
    fn matches(&self, entry: &LogEntry) -> bool {
        if self.level.is_some_and(|level| entry.level != level) {
            return false;
        }
        let query = &self.query;
        if query.is_empty() {
            return true;
        }
        matches_text(&entry.message, query)
            || matches_text(entry.level.label(), query)
            || match &entry.details {
                Some(LogDetails::Json(json)) => matches_text(json, query),
                Some(LogDetails::Fields(fields)) => {
                    fields.iter().any(|field| matches_text(&field.key, query) || matches_text(&field.value, query))
                }
                None => false,
            }
    }
}

fn matches_text(text: &str, query: &str) -> bool {
    if text.is_ascii() && query.is_ascii() {
        text.as_bytes().windows(query.len()).any(|window| window.eq_ignore_ascii_case(query.as_bytes()))
    } else {
        text.to_lowercase().contains(query)
    }
}

#[derive(Clone)]
struct StreamControls {
    id: Arc<str>,
    live: Signal<bool>,
    geometry: Signal<Option<LayoutBox>>,
    filter: FilterBar,
}

impl StreamControls {
    fn toggle_live(&self, write: &mut WriteCx<'_>) {
        let live = !write.get(self.live);
        write.set(self.live, live);
        if live {
            write.scroll_to_end(&self.id);
        }
    }

    fn on_key(&self, write: &mut WriteCx<'_>, event: &KeyEvent) -> bool {
        if !event.modifiers.is_empty() {
            return false;
        }
        match event.key {
            Key::Char('/') => self.filter.focus(write),
            Key::Space | Key::Char(' ') => {
                if !event.repeat {
                    self.toggle_live(write);
                }
            }
            Key::End => write.scroll_to_end(&self.id),
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home => {
                let Some(port) = write.scroll_port(&self.id) else { return false };
                let Some((offset, max)) = write.scroll_position(port) else { return false };
                let page = write.get(self.geometry).map_or(1.0, |layout| layout.rect.h.floor().max(1.0));
                let y = match event.key {
                    Key::Up => offset.y - 1.0,
                    Key::Down => offset.y + 1.0,
                    Key::PageUp => offset.y - page,
                    Key::PageDown => offset.y + page,
                    _ => 0.0,
                };
                if y >= max.y {
                    write.scroll_to_end(&self.id);
                } else {
                    write.scroll_to(port, Vec2::new(offset.x, y.max(0.0)));
                }
            }
            _ => return false,
        }
        true
    }
}

/// Displays a keyed stream in a virtualized scrollport. Rows continue to update
/// while paused, and Space resumes tail following. Scrolling away from the end
/// releases automatic following until the user returns to the bottom or presses
/// End. Clicking a row with details, or focusing it and pressing Enter, toggles
/// its inline expansion.
pub fn log_viewer<K>(build: &mut BuildCx<'_>, id: impl Into<Arc<str>>, rows: impl IntoReadList<K, LogEntry>) -> El
where
    K: Clone + Eq + Hash + 'static,
{
    let id = id.into();
    let query = build.signal(String::new());
    let level = build.signal(None);
    let live = build.signal(true);
    let expanded = build.signal(None::<K>);
    let geometry = build.signal(None::<LayoutBox>);
    let filter = filter_bar(id.clone(), query);
    let controls = StreamControls { id: id.clone(), live, geometry, filter: filter.clone() };
    let criteria =
        build.memo(move |read| LogFilter { query: read.with(query, |query| query.trim().to_lowercase()), level: read.get(level) });
    let source = rows.into_read_list();
    let rows = source.filter_with(build, criteria, |entry, filter| filter.matches(entry));
    let navigation = controls.clone();
    let toggle = controls.clone();
    let follow_command = format!("{id}.toggle-follow");
    let port = vstack()
        .id(id.clone())
        .test_id(id.clone())
        .semantic_key(id)
        .grow(1.0)
        .fill_width()
        .min_height(0)
        .min_width(0)
        .overflow_y(Overflow::Scroll)
        .focusable()
        .observe_geometry(geometry)
        .semantic_role(SemanticRole::List)
        .label("Log entries")
        .style_with(move |read, patch| {
            let anchor = if read.get(live) {
                ScrollAnchorPolicy::FollowTail { threshold_px: 1.0 }
            } else {
                ScrollAnchorPolicy::MaintainFirstVisible
            };
            patch.style(StyleProp::ScrollAnchor(anchor))
        })
        .on_key(move |write, event| navigation.on_key(write, event))
        .on_command(follow_command, move |write| toggle.toggle_live(write));
    let toolbar = log_toolbar(level, controls.clone());
    let following = controls.clone();
    let port = port
        .semantic_data(move |read| {
            let level = read.get(level).map_or("all", LogLevel::label);
            crate::semantic::object([
                ("total", read.len(source).into()),
                ("matching", read.len(rows).into()),
                ("following", read.get(live).into()),
                ("level", level.into()),
                ("query", read.get(query).into()),
            ])
        })
        .semantic_action("filter", "filter(query)", move |write, args| {
            let Some(text) = args.and_then(SemanticValue::as_str) else { return false };
            write.set(query, text.to_owned());
            true
        })
        .semantic_action("follow", "follow(boolean)", move |write, args| {
            let Some(next) = args.and_then(SemanticValue::as_bool) else { return false };
            if write.get(live) != next {
                following.toggle_live(write);
            } else if next {
                write.scroll_to_end(&following.id);
            }
            true
        });
    vstack()
        .fill()
        .min_height(0)
        .min_width(0)
        .semantic_role(SemanticRole::Region)
        .semantic_label("Log viewer")
        .child(toolbar)
        .child(filter.view())
        .child(port.child(virtual_each(rows, VirtualOptions { estimated_row_height: 1.0, ..Default::default() }, move |_, key, row| {
            log_row(key.clone(), row, expanded, controls.clone())
        })))
}

fn log_toolbar(level: Signal<Option<LogLevel>>, controls: StreamControls) -> El {
    let live = controls.live;
    let mut toolbar = hstack().fill_width().height(1).shrink(0.0).semantic_role(SemanticRole::Region).label("Log controls").child(
        button(move |read: &mut ReadCx<'_>| if read.get(live) { "Live" } else { "Paused" }, move |write| controls.toggle_live(write))
            .label("Toggle live following")
            .selected(live)
            .shrink(0.0),
    );
    for choice in [None, Some(LogLevel::Error), Some(LogLevel::Warn), Some(LogLevel::Info), Some(LogLevel::Debug)] {
        toolbar = toolbar.child(
            button(choice.map_or("All", LogLevel::label), move |write| {
                write.set_if_changed(level, choice);
            })
            .selected(move |read: &mut ReadCx<'_>| read.get(level) == choice)
            .style_in_env(move |read, env, patch| {
                let theme = TuiTheme::read(read, env);
                patch.foreground(if read.get(level) == choice { theme.accent } else { theme.muted })
            }),
        );
    }
    toolbar
}

fn log_row<K>(key: K, row: RowSignal<LogEntry>, expanded: Signal<Option<K>>, controls: StreamControls) -> El
where
    K: Clone + Eq + 'static,
{
    let header_key = key.clone();
    let json_key = key.clone();
    let fields_key = key;
    vstack()
        .fill_width()
        .min_width(0)
        .semantic_role(SemanticRole::Item)
        .child(show(move |read| read.try_with(row, |entry| entry.details.is_none()) == Some(true), move |_| log_header(row, |_| " ")))
        .child(show(
            move |read| read.try_with(row, |entry| entry.details.is_some()) == Some(true),
            move |_| {
                let mark = header_key.clone();
                let state = header_key.clone();
                let toggle = header_key.clone();
                let navigation = controls.clone();
                log_header(row, move |read| if read.with(expanded, |current| current.as_ref() == Some(&mark)) { "▾" } else { "▸" })
                    .semantic_role(SemanticRole::Button)
                    .cursor(CursorStyle::PointingHand)
                    .selectable(false)
                    .label(move |read: &mut ReadCx<'_>| {
                        read.try_with(row, |entry| Arc::<str>::from(format!("{} {}", entry.level.label(), entry.message)))
                            .unwrap_or_default()
                    })
                    .expanded(move |read: &mut ReadCx<'_>| read.with(expanded, |current| current.as_ref() == Some(&state)))
                    .focusable()
                    .focus_visible(|patch| patch.ring(1))
                    .hover(|patch| patch.underline(true))
                    .on_tap(move |write| {
                        let open = write.with(expanded, |current| current.as_ref() == Some(&toggle));
                        write.set(expanded, (!open).then(|| toggle.clone()));
                    })
                    .on_key(move |write, event| navigation.on_key(write, event))
            },
        ))
        .child(show(
            move |read| {
                read.with(expanded, |current| current.as_ref() == Some(&json_key))
                    && read.try_with(row, |entry| matches!(entry.details, Some(LogDetails::Json(_)))) == Some(true)
            },
            move |_| {
                text(move |read: &mut ReadCx<'_>| {
                    read.try_with(row, |entry| match &entry.details {
                        Some(LogDetails::Json(json)) => json.clone(),
                        _ => Arc::default(),
                    })
                    .unwrap_or_default()
                })
                .fill_width()
                .min_width(0)
                .padding_start(2)
                .semantic_role(SemanticRole::Code)
                .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).secondary))
            },
        ))
        .child(show(
            move |read| {
                read.with(expanded, |current| current.as_ref() == Some(&fields_key))
                    && read.try_with(row, |entry| matches!(entry.details, Some(LogDetails::Fields(_)))) == Some(true)
            },
            move |build| {
                let fields = build.derive_list(move |read| {
                    read.try_with(row, |entry| match &entry.details {
                        Some(LogDetails::Fields(fields)) => fields.iter().cloned().enumerate().collect(),
                        _ => Vec::new(),
                    })
                    .unwrap_or_default()
                });
                key_value_view(build, fields).padding_start(2)
            },
        ))
}

fn log_header(row: RowSignal<LogEntry>, marker: impl FnMut(&mut ReadCx<'_>) -> &'static str + 'static) -> El {
    hstack()
        .fill_width()
        .min_width(0)
        .height(1)
        .shrink(0.0)
        .spacing(1)
        .child(text(marker).width(1).shrink(0.0).selectable(false))
        .child(
            text(move |read: &mut ReadCx<'_>| read.try_with(row, |entry| entry.level.label()).unwrap_or_default())
                .width(3)
                .shrink(0.0)
                .style_in_env(move |read, env, patch| {
                    let theme = TuiTheme::read(read, env);
                    patch.foreground(read.try_with(row, |entry| entry.level.tint(theme)).unwrap_or(theme.muted))
                }),
        )
        .child(
            text(move |read: &mut ReadCx<'_>| read.try_with(row, |entry| entry.message.clone()).unwrap_or_default())
                .min_width(0)
                .basis(0)
                .grow(1.0)
                .truncate(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_combines_severity_with_case_insensitive_message_and_payload_search() {
        let json = LogEntry::new(LogLevel::Info, "Worker started").with_details(LogDetails::Json(r#"{"state":"Ready"}"#.into()));
        let fields =
            LogEntry::new(LogLevel::Warn, "Queue stalled").with_details(LogDetails::Fields([KeyValue::new("Région", "Zürich")].into()));
        for (entry, query) in [(&json, "worker start"), (&json, "ready"), (&json, "inf"), (&fields, "région"), (&fields, "zürich")] {
            assert!(LogFilter { query: query.into(), level: Some(entry.level) }.matches(entry));
            assert!(!LogFilter { query: query.into(), level: Some(LogLevel::Debug) }.matches(entry));
        }
        assert!(!LogFilter { query: "ready".into(), level: None }.matches(&fields));
        assert!(LogFilter { query: String::new(), level: None }.matches(&fields));
    }
}
