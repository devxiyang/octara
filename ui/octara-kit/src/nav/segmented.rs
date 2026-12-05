//! A compact, equal-width radio group.

use super::selection::selection_indicator;
use crate::headless::{core::collection::Choice, input::radio_group::RadioGroupState};
use crate::{
    action::button::{ButtonVariant, ControlSize},
    row_value,
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;
use std::{fmt::Display as KeyDisplay, hash::Hash};

/// A radio group with a shared selection indicator.
#[must_use]
pub struct Segmented<K: 'static> {
    root: Root,
    value: Binding<Option<K>>,
    choices: ReadList<K, Choice>,
    id: Option<String>,
    label: Option<String>,
    size: ControlSize,
    motion: Animation,
    label_style: StylePatch,
    track_style: StylePatch,
    option_style: StylePatch,
    indicator_style: StylePatch,
}

pub fn segmented<K: Clone + Eq + Hash + KeyDisplay + 'static>(
    value: Binding<Option<K>>,
    choices: impl IntoReadList<K, Choice>,
) -> Segmented<K> {
    Segmented {
        root: Root::default(),
        value,
        choices: choices.into_read_list(),
        id: None,
        label: None,
        size: ControlSize::default(),
        motion: Animation::snappy_with(0.24, 0.0),
        label_style: StylePatch::default(),
        track_style: StylePatch::default(),
        option_style: StylePatch::default(),
        indicator_style: StylePatch::default(),
    }
}

impl<K: 'static> Segmented<K> {
    /// Sets a test ID for the group and a prefix for its label, indicators, and choices.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the visible and accessible group label.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Sets the animation used by the selection indicator.
    pub fn animation(mut self, motion: Animation) -> Self {
        self.motion = motion;
        self
    }

    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.label_style = style(self.label_style);
        self
    }

    pub fn style_track(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.track_style = style(self.track_style);
        self
    }

    pub fn style_option(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.option_style = style(self.option_style);
        self
    }

    pub fn style_indicator(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.indicator_style = style(self.indicator_style);
        self
    }

    pub fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }
}

impl_styled!([K: 'static] Segmented<K>);

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> IntoView for Segmented<K> {
    fn into_view(self) -> View {
        scoped(move |build| self.render(build))
    }
}

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> Segmented<K> {
    fn render(self, build: &mut BuildCx<'_>) -> El {
        let Self { root, value, choices, id, label, size, motion, label_style, track_style, option_style, indicator_style } = self;
        let state = RadioGroupState::new(build, choices, value);
        let scope = build.scope();
        let group = build_inner(label, id.as_deref(), &label_style);
        let track = hstack()
            .spacing(3)
            .padding(2)
            .corner_radius(RadiusToken::Medium)
            .background(ColorToken::Fill)
            .dark(|style| style.background(ColorToken::Canvas))
            .style_patch(&track_style);
        let track = scrub(build, track, choices, value).child(each(choices, move |_, key, choice| {
            let button = segment_button(choice, size, &option_style, id.as_ref().map(|id| format!("{id}-option-{key}")));
            let style = indicator_style.clone();
            let button = selection_indicator(button, value, key.clone(), scope, id.clone(), move || {
                hstack()
                    .shape(Shape::Concentric)
                    .background(ColorToken::Elevated)
                    .light(|style| style.shadow(Elevation::Subtle))
                    .dark(|style| style.border_top(1).border_color(ColorToken::Border))
                    .layout_animation(motion)
                    .style_patch(&style)
            });
            state.radio(button, key.clone())
        }));
        root.apply(state.group(group.child(track)))
    }
}

fn scrub<K: Clone + Eq + Hash + 'static>(
    build: &mut BuildCx<'_>,
    track: El,
    choices: ReadList<K, Choice>,
    selected: Binding<Option<K>>,
) -> El {
    let geometry = build.signal(None::<LayoutBox>);
    let initial = build.signal(None::<Option<K>>);
    track.observe_geometry(geometry).behavior_first(|behavior| {
        behavior.on(HandlerKind::Drag, move |write, event| {
            let HandlerEvent::Interaction { payload: octara::InteractionPayload::Drag(drag), local_pos, .. } = event else { return };
            match drag.phase {
                DragPhase::Start => {
                    let selected = write.get(selected);
                    write.set(initial, Some(selected));
                }
                DragPhase::Cancel => {
                    if let Some(previous) = write.get(initial) {
                        write.set_if_changed(selected, previous);
                    }
                    write.set(initial, None);
                    return;
                }
                DragPhase::Move | DragPhase::End => {}
            }
            if let (Some(at), Some(bounds)) = (*local_pos, write.get(geometry)) {
                let width = (bounds.rect.w - bounds.padding.left - bounds.padding.right).max(0.0);
                let key = write.read(|read| {
                    let count = read.len(choices);
                    if count == 0 || width <= 0.0 {
                        return None;
                    }
                    let rank = ((at.x - bounds.padding.left) / width * count as f32).floor() as usize;
                    let key = read.row(choices, rank.min(count - 1))?;
                    read.with_row(choices, &key, |choice| choice.is_some_and(|choice| !choice.disabled)).then_some(key)
                });
                if let Some(key) = key {
                    write.set_if_changed(selected, Some(key));
                }
            }
            if drag.phase == DragPhase::End {
                write.set(initial, None);
            }
        })
    })
}

fn build_inner(label: Option<String>, id: Option<&str>, style: &StylePatch) -> El {
    let mut group = vstack().spacing(spacing_steps(1.5));
    if let Some(id) = id {
        group = group.test_id(id.to_owned());
    }
    if let Some(label) = label {
        let legend = text(label.clone()).font(octara::Font::Subheadline).select_none().style_patch(style);
        let legend = if let Some(id) = id { legend.test_id(format!("{id}-label")) } else { legend };
        group = group.label(label).child(legend);
    }
    group
}

fn segment_button(choice: RowSignal<Choice>, size: ControlSize, style: &StylePatch, id: Option<String>) -> El {
    let button = button_part(
        hstack().child(
            text(bind(move |read| row_value(choice, read, |item| item.label.clone())))
                .select_none()
                .line_limit(1)
                .text_align(TextAlign::Center),
        ),
        size,
        ButtonVariant::Ghost,
    )
    .description(bind(move |read| row_value(choice, read, |item| item.description.clone())))
    .expand()
    .z_index(1)
    .foreground(ColorToken::LabelSecondary)
    .hover(|style| style.background(Color::TRANSPARENT).foreground(ColorToken::Label))
    .pressed(|style| style.background(Color::TRANSPARENT).foreground(ColorToken::LabelTertiary))
    .for_state(State::CHECKED, |style| style.background(Color::TRANSPARENT).foreground(ColorToken::Label))
    .style_patch(style);
    if let Some(id) = id { button.test_id(id) } else { button }
}
