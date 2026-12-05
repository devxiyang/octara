//! Scrollports that release tail following as soon as the user leaves the end.

use crate::{SearchState, TuiTheme};
use octara::prelude::*;
use std::sync::Arc;

#[derive(Clone)]
pub struct ScrollBox {
    id: Arc<str>,
    viewport: Signal<Option<LayoutBox>>,
    content: Signal<Option<LayoutBox>>,
    offset: Signal<Vec2>,
    search: SearchState,
    pinned: Signal<bool>,
    sticky_bottom: bool,
}

pub fn scroll_box(build: &mut BuildCx<'_>, id: impl Into<Arc<str>>, sticky_bottom: bool) -> ScrollBox {
    let id = id.into();
    let state = ScrollBox {
        search: SearchState::new(build, id.clone()),
        id,
        viewport: build.signal(None),
        content: build.signal(None),
        offset: build.signal(Vec2::default()),
        pinned: build.signal(sticky_bottom),
        sticky_bottom,
    };
    let measured = state.clone();
    let pinned = state.pinned;
    build.watch(
        move |read| {
            let measure = measured.measure(read);
            sticky_bottom && measure.offset >= measure.maximum - 0.5
        },
        move |write, &at_bottom, _| {
            write.set_if_changed(pinned, at_bottom);
        },
    );
    state
}

#[derive(Clone, Copy, Default)]
struct ScrollMeasure {
    rows: usize,
    offset: f32,
    maximum: f32,
}

impl ScrollMeasure {
    fn thumb(self) -> (usize, usize) {
        if self.rows == 0 || self.maximum == 0.0 {
            return (0, 0);
        }
        let visible = self.rows as f32;
        let size = (visible * visible / (visible + self.maximum)).round().clamp(1.0, visible) as usize;
        let start = (self.offset / self.maximum * (self.rows - size) as f32).round() as usize;
        (start, start + size)
    }
}

impl ScrollBox {
    pub fn search(&self) -> &SearchState {
        &self.search
    }

    pub fn is_pinned_bottom(&self) -> ReadSignal<bool> {
        self.pinned.read_only()
    }

    pub fn jump_to_bottom(&self, write: &mut WriteCx<'_>) {
        write.scroll_to_end(&self.id);
    }

    fn measure(&self, read: &mut ReadCx<'_>) -> ScrollMeasure {
        let rows = read.get(self.viewport).map_or(0.0, |layout| layout.rect.h).max(0.0);
        let total = read.get(self.content).map_or(0.0, |layout| layout.rect.h);
        let maximum = (total - rows).max(0.0);
        ScrollMeasure { rows: rows.floor() as usize, offset: read.get(self.offset).y.clamp(0.0, maximum), maximum }
    }

    fn scroll_to(&self, write: &mut WriteCx<'_>, y: f32) {
        let x = write.get(self.offset).x;
        write.scroll_to_id(&self.id, Vec2::new(x, y));
    }

    pub fn view(&self, build: &mut BuildCx<'_>, content: impl IntoView) -> El {
        let navigation = self.clone();
        let mut viewport = vstack()
            .grow(1.0)
            .min_width(0)
            .min_height(0)
            .fill_height()
            .focusable()
            .selectable(true)
            .overflow_y(Overflow::Scroll)
            .observe_geometry(self.viewport)
            .observe_scroll(self.offset)
            .on_key(move |write, event| {
                if !event.modifiers.is_empty() {
                    return false;
                }
                let state = write.read(|read| navigation.measure(read));
                match event.key {
                    Key::PageUp => navigation.scroll_to(write, state.offset - state.rows.max(1) as f32),
                    Key::PageDown => navigation.scroll_to(write, state.offset + state.rows.max(1) as f32),
                    Key::Home => navigation.scroll_to(write, 0.0),
                    Key::End => navigation.jump_to_bottom(write),
                    _ => return false,
                }
                true
            })
            .child(vstack().fill_width().shrink(0.0).observe_geometry(self.content).child(content));
        if self.sticky_bottom {
            viewport = viewport.follow_tail();
        }
        hstack()
            .position(Position::Relative)
            .fill_width()
            .grow(1.0)
            .min_height(0)
            .child(self.search.bind_content(viewport))
            .child(vstack().shrink(0.0).child(scroll_bar(build, self.clone())))
            .child(self.search.overlay())
    }
}

pub fn scroll_bar(build: &mut BuildCx<'_>, state: ScrollBox) -> View {
    let measure = state.clone();
    let track = build.derive_list(move |read| {
        let measure = measure.measure(read);
        let (start, end) = measure.thumb();
        let rows = if end == 0 { 0 } else { measure.rows };
        (0..rows).map(|index| (index, (start..end).contains(&index))).collect::<Vec<_>>()
    });
    let drag_base = build.signal(0.0_f32);
    each(track, move |_, &index, thumb| {
        let press = state.clone();
        let drag = state.clone();
        text(move |read: &mut ReadCx<'_>| if read.get(thumb) { "┃" } else { "│" })
            .height(1)
            .width(1)
            .shrink(0.0)
            .selectable(false)
            .style_in_env(move |read, env, patch| {
                let theme = TuiTheme::read(read, env);
                patch.foreground(if read.get(thumb) { theme.muted } else { theme.separator })
            })
            .on_tap(move |write| {
                let measure = write.read(|read| press.measure(read));
                let (start, end) = measure.thumb();
                let offset = if index < start {
                    measure.offset - measure.rows as f32
                } else if index >= end {
                    measure.offset + measure.rows as f32
                } else {
                    return;
                };
                press.scroll_to(write, offset);
            })
            .on_drag(move |write, event| {
                let measure = write.read(|read| drag.measure(read));
                let (start, end) = measure.thumb();
                if event.phase == DragPhase::Start {
                    let offset =
                        if write.get(thumb) { measure.offset } else { index as f32 / measure.rows.max(1) as f32 * measure.maximum };
                    write.set(drag_base, offset);
                }
                if matches!(event.phase, DragPhase::Start | DragPhase::Move) {
                    let travel = (measure.rows - (end - start)).max(1) as f32;
                    let offset = write.get(drag_base) + event.displacement.y / travel * measure.maximum;
                    drag.scroll_to(write, offset);
                }
            })
    })
}
