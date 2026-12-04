use crate::headless::{core::collection::Choice, core::control::Control, input::radio_group::RadioGroupState};
use crate::{
    TOUCH_TARGET,
    input::test_part,
    row_value,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::{fmt::Display as KeyDisplay, hash::Hash};

/// A radio group with a retained list of choices and roving keyboard focus.
#[must_use]
pub struct RadioGroup<K> {
    root: Root,
    id: Option<String>,
    label: Option<String>,
    value: Control<Option<K>>,
    options: Option<ReadList<K, Choice>>,
    style_row: StylePatch,
}

#[ui]
pub fn radio_group<K: Clone + Eq + Hash + KeyDisplay + 'static>(value: impl Into<Control<Option<K>>>) -> RadioGroup<K> {
    RadioGroup { root: Root::default(), id: None, label: None, value: value.into(), options: None, style_row: StylePatch::default() }
}

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> RadioGroup<K> {
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn options(mut self, options: impl IntoReadList<K, Choice>) -> Self {
        self.options = Some(options.into_read_list());
        self
    }

    pub fn style_row(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.style_row = style(self.style_row);
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, id, label, value, options, style_row } = self;
        let options = options.unwrap_or_else(|| b.list().read_only());
        let state = RadioGroupState::new(b, options, value);
        let group = build_inner(state.group(vstack()), id.as_deref(), label);
        root.apply(group.child(each(options, move |b, key, item| row_part(b, id.as_deref(), state, key, item, &style_row))))
    }
}

fn build_inner(group: El, id: Option<&str>, label: Option<String>) -> El {
    let group = test_part(group, id, "").min_width(0).spacing(spacing_steps(1.0));
    if let Some(label) = label {
        let legend = test_part(text(label.clone()), id, "label").font(Font::Subheadline).font_weight(500).foreground(ColorToken::Label);
        group.label(label).child(legend)
    } else {
        group
    }
}

impl_styled!([K] RadioGroup<K>);

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> IntoView for RadioGroup<K> {
    fn into_view(self) -> View {
        match &self.id {
            Some(id) => scope(format!("RadioGroup[{id}]"), move |b| self.build(b)),
            None => scoped(move |b| self.build(b)),
        }
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}

fn row_part<K: Clone + Eq + Hash + KeyDisplay + 'static>(
    b: &mut BuildCx<'_>,
    id: Option<&str>,
    state: RadioGroupState<K>,
    key: &K,
    item: RowSignal<Choice>,
    style_row: &StylePatch,
) -> El {
    let value = state.value();
    let selected_key = key.clone();
    let selected = b.memo(move |r| r.with(value, |selected| selected.as_ref() == Some(&selected_key)));
    let terminal = b.env().theme;
    let mark = if b.read(|read| read.with(terminal, |theme| theme.terminal_cell_size().is_some())) {
        text(move |read: &mut ReadCx<'_>| if read.get(selected) { "(●)" } else { "( )" })
            .foreground(ColorToken::Accent)
            .shrink(0.0)
            .a11y_hidden()
    } else {
        radio_mark(selected)
    };
    let tag = format!("option-{key}");
    radio_row(test_part(state.radio(hstack(), key.clone()), id, &tag), item, mark, style_row)
}

fn radio_mark(selected: ReadSignal<bool>) -> El {
    hstack()
        .size(spacing_steps(4.0))
        .shrink(0.0)
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .corner_radius(Radius::Full)
        .border(1.0)
        .border_color(ColorToken::Border)
        .background(ColorToken::Canvas)
        .style(StyleProp::Animation(Spring::new(0.15, 0.0).into()))
        .checked(selected)
        .style_in_env(move |read, env, style| {
            if !read.get(selected) {
                return style;
            }
            let color = if read.get(env.appears_active) { ColorToken::Accent } else { ColorToken::LabelTertiary };
            style.background(color).border_color(color)
        })
        .child(
            hstack()
                .size(spacing_steps(1.5))
                .corner_radius(Radius::Full)
                .background(ColorToken::OnAccent)
                .opacity(move |r: &mut ReadCx<'_>| if r.get(selected) { 1.0_f32 } else { 0.0 }),
        )
        .a11y_hidden()
}

fn radio_row(element: El, item: RowSignal<Choice>, mark: El, style_row: &StylePatch) -> El {
    element
        .description(move |r: &mut ReadCx<'_>| row_value(item, r, |row| row.description.clone()))
        .width(fraction(1.0))
        .min_width(0.0)
        .for_input_mode(InputMode::Touch, |p| p.min_height(TOUCH_TARGET))
        .align(octara::Align::Center)
        .spacing(spacing_steps(3.0))
        .padding(octara::Edges::horizontal(spacing_steps(2.0)))
        .padding(octara::Edges::vertical(spacing_steps(1.5)))
        .corner_radius(RadiusToken::Medium)
        .border(1.0)
        .border_color(ColorValue::Color(Color::TRANSPARENT))
        .font(Font::Subheadline)
        .foreground(ColorToken::Label)
        .style(StyleProp::Animation(Spring::new(0.15, 0.0).into()))
        .for_state(State::PRESSED, |p| p.background(ColorToken::FillPressed))
        .focus_visible(|p| p.ring(2).ring_color(ColorToken::Focus.alpha(0.55)))
        .for_state(State::DISABLED, |p| p.opacity(0.5))
        .child(mark)
        .child(
            vstack()
                .grow(1.0)
                .basis(0.0)
                .min_width(0.0)
                .spacing(spacing_steps(0.5))
                .child(text(move |r: &mut ReadCx<'_>| row_value(item, r, |row| row.label.clone())).select_none())
                .child(show(
                    move |r| row_value(item, r, |row| !row.description.trim().is_empty()),
                    move |_| {
                        text(move |r: &mut ReadCx<'_>| row_value(item, r, |row| row.description.clone()))
                            .foreground(ColorToken::LabelSecondary)
                            .select_none()
                    },
                )),
        )
        .style_patch(style_row)
}
