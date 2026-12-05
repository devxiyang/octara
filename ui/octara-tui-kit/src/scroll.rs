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
    smooth_jumps: bool,
}

pub fn scroll_box(build: &mut BuildCx<'_>, id: impl Into<Arc<str>>, sticky_bottom: bool) -> ScrollBox {
    scroll_box_with_smooth_jumps(build, id, sticky_bottom, true)
}

pub fn scroll_box_with_smooth_jumps(
    build: &mut BuildCx<'_>,
    id: impl Into<Arc<str>>,
    sticky_bottom: bool,
    smooth_jumps: bool,
) -> ScrollBox {
    let id = id.into();
    let state = ScrollBox {
        search: SearchState::with_smooth_jumps(build, id.clone(), smooth_jumps),
        id,
        viewport: build.signal(None),
        content: build.signal(None),
        offset: build.signal(Vec2::default()),
        pinned: build.signal(sticky_bottom),
        sticky_bottom,
        smooth_jumps,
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
    fn key_offset(self, key: Key, modifiers: Modifiers) -> Option<f32> {
        let page = self.rows.max(1) as f32;
        let half_page = (self.rows / 2).max(1) as f32;
        let delta = match (key, modifiers) {
            (Key::Up, m) if m.is_empty() => -1.0,
            (Key::Down, m) if m.is_empty() => 1.0,
            (Key::PageUp, m) if m.is_empty() => -page,
            (Key::PageDown, m) if m.is_empty() => page,
            (Key::Home, m) if m.is_empty() => return Some(0.0),
            (Key::Char('u'), Modifiers::CTRL) => -half_page,
            (Key::Char('d'), Modifiers::CTRL) => half_page,
            _ => return None,
        };
        Some((self.offset + delta).clamp(0.0, self.maximum))
    }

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
        let Some(port) = write.scroll_port(&self.id) else { return };
        let x = write.get(self.offset).x;
        self.search.jump.run(write, port, Vec2::new(x, f32::MAX), Some(self.id.clone()), self.smooth_jumps);
    }

    fn measure(&self, read: &mut ReadCx<'_>) -> ScrollMeasure {
        let rows = read.get(self.viewport).map_or(0.0, |layout| layout.rect.h).max(0.0);
        let total = read.get(self.content).map_or(0.0, |layout| layout.rect.h);
        let maximum = (total - rows).max(0.0);
        ScrollMeasure { rows: rows.floor() as usize, offset: read.get(self.offset).y.clamp(0.0, maximum), maximum }
    }

    fn scroll_to(&self, write: &mut WriteCx<'_>, y: f32) {
        self.search.jump.cancel(write);
        let x = write.get(self.offset).x;
        write.scroll_to_id(&self.id, Vec2::new(x, y));
    }

    pub fn view(&self, build: &mut BuildCx<'_>, content: impl IntoView) -> El {
        let navigation = self.clone();
        let semantic = self.clone();
        let search = self.search.clone();
        let mut viewport = vstack()
            .grow(1.0)
            .min_width(0)
            .min_height(0)
            .fill_height()
            .focusable()
            .selectable(true)
            .overflow_y(Overflow::Scroll)
            .semantic_key(self.id.clone())
            .semantic_role(SemanticRole::Region)
            .semantic_data(move |read| {
                let measure = semantic.measure(read);
                crate::semantic::object([
                    ("offset", measure.offset.into()),
                    ("maximum", measure.maximum.into()),
                    ("pinned", read.get(semantic.pinned).into()),
                ])
            })
            .semantic_action("find", "find(query)", move |write, args| search.find(write, args))
            .observe_geometry(self.viewport)
            .observe_scroll(self.offset)
            .on_key(move |write, event| {
                if event.key == Key::End && event.modifiers.is_empty() {
                    navigation.jump_to_bottom(write);
                } else {
                    let state = write.read(|read| navigation.measure(read));
                    let Some(offset) = state.key_offset(event.key, event.modifiers) else { return false };
                    if matches!(event.key, Key::PageUp | Key::PageDown)
                        && let Some(port) = write.scroll_port(&navigation.id)
                    {
                        let x = write.get(navigation.offset).x;
                        navigation.search.jump.run(write, port, Vec2::new(x, offset), None, navigation.smooth_jumps);
                    } else {
                        navigation.scroll_to(write, offset);
                    }
                }
                true
            })
            .child(vstack().fill_width().shrink(0.0).observe_geometry(self.content).child(content));
        if self.sticky_bottom {
            viewport = viewport.follow_tail();
        }
        vstack().fill_width().grow(1.0).min_height(0).child(self.search.bar()).child(
            hstack()
                .fill_width()
                .grow(1.0)
                .min_height(0)
                .child(self.search.bind_content(viewport))
                .child(vstack().shrink(0.0).child(scroll_bar(build, self.clone()))),
        )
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
    let dragging = build.signal(false);
    each(track, move |_, &index, thumb| {
        let press = state.clone();
        let drag = state.clone();
        text(move |read: &mut ReadCx<'_>| if read.get(thumb) { "│" } else { " " })
            .height(1)
            .width(1)
            .shrink(0.0)
            .selectable(false)
            .style_in_env(move |read, env, patch| {
                let theme = TuiTheme::read(read, env);
                patch.foreground(if read.get(dragging) { theme.secondary } else { theme.muted })
            })
            .hover(|patch| patch.foreground(ColorToken::LabelSecondary))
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
                if matches!(event.phase, DragPhase::End | DragPhase::Cancel) {
                    write.set_if_changed(dragging, false);
                    return;
                }
                if event.phase == DragPhase::Start {
                    write.set_if_changed(dragging, true);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_keys_use_whole_cell_steps_and_clamp_to_content() {
        let state = ScrollMeasure { rows: 7, offset: 10.0, maximum: 16.0 };
        let none = Modifiers::empty();
        assert_eq!(state.key_offset(Key::Up, none), Some(9.0));
        assert_eq!(state.key_offset(Key::Down, none), Some(11.0));
        assert_eq!(state.key_offset(Key::Char('u'), Modifiers::CTRL), Some(7.0));
        assert_eq!(state.key_offset(Key::Char('d'), Modifiers::CTRL), Some(13.0));
        assert_eq!(state.key_offset(Key::PageUp, none), Some(3.0));
        assert_eq!(state.key_offset(Key::PageDown, none), Some(16.0));
        assert_eq!(state.key_offset(Key::Home, none), Some(0.0));
        assert_eq!(state.key_offset(Key::Char('u'), none), None);
        assert_eq!(state.key_offset(Key::Up, Modifiers::SHIFT), None);
        let narrow = ScrollMeasure { rows: 1, ..state };
        assert_eq!(narrow.key_offset(Key::Char('d'), Modifiers::CTRL), Some(11.0));
    }
}
