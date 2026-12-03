//! A compact, equal-width radio group.

use super::indicator::Indicator;
use crate::headless::{Choice, RadioGroupState};
use crate::{
    action::button::{ButtonVariant, Size},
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
    size: Size,
    motion: MotionToken,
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
        size: Size::default(),
        motion: MotionToken::Tactile,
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

    pub fn control_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    pub fn sm(self) -> Self {
        self.control_size(Size::Sm)
    }

    pub fn md(self) -> Self {
        self.control_size(Size::Md)
    }

    pub fn lg(self) -> Self {
        self.control_size(Size::Lg)
    }

    /// Sets the motion token used by the selection indicator.
    pub fn motion(mut self, motion: MotionToken) -> Self {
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
        let indicator = Indicator::new(build);
        let group = build_inner(label, id.as_deref(), &label_style);
        let (track, highlight) = segment_track(motion, &track_style, &indicator_style);
        let track = indicator.layer(track, highlight, id.as_deref(), value, choices).child(each(choices, move |build, key, choice| {
            let button = segment_button(choice, size, &option_style, id.as_ref().map(|id| format!("{id}-option-{key}")));
            state.radio(indicator.observe_choice(build, button, value, key.clone()), key.clone())
        }));
        root.apply(state.group(group.child(track)))
    }
}

fn build_inner(label: Option<String>, id: Option<&str>, style: &StylePatch) -> El {
    let mut group = col().gap(sp(1.5));
    if let Some(id) = id {
        group = group.test_id(id.to_owned());
    }
    if let Some(label) = label {
        let legend = text(label.clone()).text_sm().select_none().style_patch(style);
        let legend = if let Some(id) = id { legend.test_id(format!("{id}-label")) } else { legend };
        group = group.label(label).child(legend);
    }
    group
}

fn segment_track(motion: MotionToken, style: &StylePatch, indicator_style: &StylePatch) -> (El, El) {
    let track = row().gap_1().p_1().rounded_md().bg_surface().border(1).border_color(ColorToken::Border).style_patch(style);
    let highlight = el()
        .bg_background()
        .dark(|s| s.bg_surface_elevated())
        .rounded_md()
        .shadow_sm()
        .motion(motion)
        .flip_mode(FlipMode::Scale)
        .style_patch(indicator_style);
    (track, highlight)
}

fn segment_button(choice: RowSignal<Choice>, size: Size, style: &StylePatch, id: Option<String>) -> El {
    let button = button_part(
        text(bind(move |read| row_value(choice, read, |item| item.label.clone()))).select_none().text_align(TextAlign::Center),
        size,
        ButtonVariant::Ghost,
    )
    .description(bind(move |read| row_value(choice, read, |item| item.description.clone())))
    .grow(1.0)
    .shrink(0.0)
    .z(1)
    .when(State::CHECKED, |style| style.bg(Color::TRANSPARENT))
    .style_patch(style);
    if let Some(id) = id { button.test_id(id) } else { button }
}
