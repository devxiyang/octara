//! A shared search controller for retained terminal documents.

use crate::{TuiTheme, button, scroll_jump::ScrollJump, text_input};
use octara::prelude::*;
pub use octara_core::tree::search::SearchMatch;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone)]
pub struct SearchState {
    region: Arc<str>,
    field: Arc<str>,
    reveal_command: Arc<str>,
    open: Signal<bool>,
    return_focus: Signal<Option<Arc<str>>>,
    query: Signal<String>,
    case_sensitive: Signal<bool>,
    matches: Signal<Vec<SearchMatch>>,
    active_index: Signal<Option<usize>>,
    colors: ReadSignal<[Color; 2]>,
    pub(crate) jump: ScrollJump,
    smooth_jumps: bool,
}

impl SearchState {
    pub fn new(build: &mut BuildCx<'_>, region: impl Into<Arc<str>>) -> Self {
        Self::with_smooth_jumps(build, region, true)
    }

    pub fn with_smooth_jumps(build: &mut BuildCx<'_>, region: impl Into<Arc<str>>, smooth_jumps: bool) -> Self {
        let region = region.into();
        let env = build.env();
        let colors = build.memo(move |read| {
            let theme = TuiTheme::read(read, env);
            [theme.search_match, theme.search_active]
        });
        let state = Self {
            colors,
            jump: ScrollJump::new(build),
            smooth_jumps,
            field: format!("{region}-find-query").into(),
            reveal_command: format!("{region}-reveal-match").into(),
            region,
            open: build.signal(false),
            return_focus: build.signal(None),
            query: build.signal(String::new()),
            case_sensitive: build.signal(false),
            matches: build.signal(Vec::new()),
            active_index: build.signal(None),
        };
        let watch = state.clone();
        let (visible, query, case) = (state.open, state.query, state.case_sensitive);
        build.watch(
            move |read| (read.get(visible), read.get(query), read.get(case), read.get(colors)),
            move |write, _, _| watch.refresh(write, None),
        );
        state
    }

    pub(crate) fn automatic(build: &mut BuildCx<'_>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Self::new(build, format!("tui-document-{id}"))
    }

    pub fn query(&self) -> ReadSignal<String> {
        self.query.read_only()
    }

    pub fn matches(&self) -> ReadSignal<Vec<SearchMatch>> {
        self.matches.read_only()
    }

    pub fn active_index(&self) -> ReadSignal<Option<usize>> {
        self.active_index.read_only()
    }

    pub fn case_sensitive(&self) -> ReadSignal<bool> {
        self.case_sensitive.read_only()
    }

    pub fn open(&self, write: &mut WriteCx<'_>) {
        if write.get(self.open) {
            write.focus(&self.field);
        } else {
            let previous = write.focused_test_id();
            write.set(self.return_focus, previous);
            write.set(self.open, true);
        }
    }

    pub fn close(&self, write: &mut WriteCx<'_>) {
        write.set_if_changed(self.open, false);
        let previous = write.get(self.return_focus);
        write.focus(previous.as_deref().unwrap_or(&self.region));
    }

    pub(crate) fn find(&self, write: &mut WriteCx<'_>, args: Option<&SemanticValue>) -> bool {
        let Some(query) = args.and_then(SemanticValue::as_str) else { return false };
        self.open(write);
        write.set(self.query, query.to_owned());
        true
    }

    pub fn next(&self, write: &mut WriteCx<'_>) {
        self.refresh(write, Some(true));
    }

    pub fn previous(&self, write: &mut WriteCx<'_>) {
        self.refresh(write, Some(false));
    }

    fn refresh(&self, write: &mut WriteCx<'_>, direction: Option<bool>) {
        let matches = if write.get(self.open) {
            let query = write.get(self.query);
            let match_case = write.get(self.case_sensitive);
            write.find_text(&self.region, &query, match_case)
        } else {
            Vec::new()
        };
        let count = matches.len();
        let current = write.get(self.active_index);
        let active = if count == 0 {
            None
        } else {
            Some(match (direction, current) {
                (Some(true), Some(current)) => (current + 1) % count,
                (Some(false), Some(current)) => (current.min(count - 1) + count - 1) % count,
                (Some(false), None) => count - 1,
                _ => 0,
            })
        };
        let colors = write.get(self.colors);
        write.set_search_marks(&self.region, &matches, active, colors);
        write.set_if_changed(self.matches, matches);
        write.set_if_changed(self.active_index, active);
        if active.is_some() {
            // Watch effects see retained text but lack host geometry. Reveal from the
            // mounted command after the runtime commits the new search marks.
            write.request_command_after_commit(&self.reveal_command);
        } else {
            self.jump.cancel(write);
        }
    }

    fn reveal(&self, write: &mut WriteCx<'_>) {
        let Some(index) = write.get(self.active_index) else { return };
        let matched = write.with(self.matches, |matches| matches.get(index).cloned());
        if let Some((port, target)) = matched.and_then(|target| write.search_match_scroll_target(&target)) {
            self.jump.run(write, port, target, None, self.smooth_jumps);
        }
    }

    pub fn bind_content(&self, content: El) -> El {
        let state = self.clone();
        let reveal = self.clone();
        content
            .id(self.region.clone())
            .test_id(self.region.clone())
            .focusable()
            .on_command(self.reveal_command.clone(), move |write| reveal.reveal(write))
            .on_key(move |write, event| {
                match (event.key, event.modifiers) {
                    (Key::Char('f'), Modifiers::CTRL) => state.open(write),
                    (Key::Char('/'), mods) if mods.is_empty() => state.open(write),
                    (Key::Char('n'), mods) if mods.is_empty() && write.get(state.open) => state.next(write),
                    (Key::Char('N'), mods) if (mods - Modifiers::SHIFT).is_empty() && write.get(state.open) => state.previous(write),
                    (Key::Escape, mods) if mods.is_empty() && write.get(state.open) => state.close(write),
                    _ => return false,
                }
                true
            })
    }

    pub fn overlay(&self) -> View {
        self.controls(true)
    }

    pub(crate) fn bar(&self) -> El {
        vstack().fill_width().shrink(0.0).align(Align::End).padding_end(1).child(self.controls(false))
    }

    fn controls(&self, floating: bool) -> View {
        let state = self.clone();
        let visible = state.open;
        show(
            move |read| read.get(visible),
            move |build| {
                let geometry = build.signal(None::<LayoutBox>);
                let name = state.field.clone();
                build.watch(
                    move |read| read.get(geometry).is_some(),
                    move |write, &ready, _| {
                        if ready {
                            write.focus(&name);
                        }
                    },
                );
                let keyboard = state.clone();
                let dismiss = state.clone();
                let (matches, index, case) = (state.matches, state.active_index, state.case_sensitive);
                let controls = hstack();
                let controls = if floating { controls.position(Position::Absolute).top(0).right(1) } else { controls };
                controls
                    .width(38)
                    .max_width(fraction(0.96))
                    .height(1)
                    .z_index(30)
                    .spacing(1)
                    .selectable(false)
                    .style_in_env(|read, env, patch| patch.background(TuiTheme::read(read, env).elevated))
                    .child(
                        text_input(state.query)
                            .placeholder("Find")
                            .test_id(state.field.clone())
                            .observe_geometry(geometry)
                            .height(1)
                            .grow(1.0)
                            .min_width(4)
                            .on_key(move |write, event| match (event.key, event.modifiers) {
                                (Key::Escape, _) => {
                                    keyboard.close(write);
                                    true
                                }
                                (Key::Enter, mods) if mods.is_empty() => {
                                    keyboard.next(write);
                                    true
                                }
                                (Key::Enter, Modifiers::SHIFT) => {
                                    keyboard.previous(write);
                                    true
                                }
                                (Key::Tab, mods) if mods.is_empty() => {
                                    write.focus(&keyboard.region);
                                    true
                                }
                                _ => false,
                            }),
                    )
                    .child(
                        text(move |read: &mut ReadCx<'_>| {
                            format!("{}/{}", read.get(index).map_or(0, |i| i + 1), read.with(matches, Vec::len))
                        })
                        .shrink(0.0),
                    )
                    .child(
                        button("Aa", move |write| {
                            let mode = !write.get(case);
                            write.set(case, mode);
                        })
                        .label("Toggle match case"),
                    )
                    .child(button("×", move |write| dismiss.close(write)).label("Close find"))
            },
        )
    }

    pub fn view(&self, content: El) -> El {
        vstack().fill_width().min_height(0).child(self.bar()).child(self.bind_content(content))
    }
}
