use crate::headless::{SelectionModel, core::collection::Choice, core::collection::Collection, input::select_search::SelectSearch};
use crate::{
    KitLocale,
    action::button::{ButtonVariant, ControlSize},
    input::test_part,
    overlay::popover::PopupOptions,
    theme::parts::{button_part, option_list, option_row, popup_surface},
};
use octara::prelude::*;
use std::{fmt::Display, hash::Hash};

type RenderRow<K, T> = Box<dyn FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El>;
type RowFactory<K, T> = Box<dyn Fn() -> RenderRow<K, T>>;
type Trigger = Box<dyn FnOnce(ReadSignal<String>) -> El>;

pub(super) struct PickerParts<K, T> {
    pub id: Option<String>,
    pub label: Option<String>,
    pub popup: PopupOptions,
    pub panel_style: StylePatch,
    pub row_style: StylePatch,
    pub virtualized: Option<VirtualOptions<K, T>>,
    pub trigger: Option<Trigger>,
    pub caption_choices: Option<ReadList<K, Choice>>,
    render: Option<RowFactory<K, T>>,
}

impl<K, T> Default for PickerParts<K, T> {
    fn default() -> Self {
        Self {
            id: None,
            label: None,
            popup: PopupOptions::default(),
            panel_style: StylePatch::default(),
            row_style: StylePatch::default(),
            virtualized: None,
            trigger: None,
            caption_choices: None,
            render: None,
        }
    }
}

impl<K: Clone + Eq + Hash + 'static, T: 'static> PickerParts<K, T> {
    pub fn set_render(&mut self, render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + Clone + 'static) {
        self.render = Some(Box::new(move || Box::new(render.clone())));
    }

    pub fn render(&self, collection: Collection<K, T>, selection: SelectionModel<K>) -> RenderRow<K, T> {
        match &self.render {
            Some(render) => render(),
            None => Box::new(move |_, key, _| {
                let key = key.clone();
                let label_key = key.clone();
                hstack()
                    .align(Align::Center)
                    .spacing(8)
                    .child(option_caption(move |r| collection.label(r, &label_key).unwrap_or_default()).grow(1.0))
                    .child(
                        icon(crate::icons::CHECK.into())
                            .size(12)
                            .decorative()
                            .opacity(move |read: &mut ReadCx<'_>| if selection.contains(read, &key) { 1.0_f32 } else { 0.0_f32 }),
                    )
            }),
        }
    }

    pub fn trigger(&mut self, b: &mut BuildCx<'_>, label: &str, collection: Collection<K, T>, selection: SelectionModel<K>) -> El {
        let fallback = label.to_owned();
        let choices = self.caption_choices;
        let caption = b.memo(move |r| {
            let labels = selection
                .keys(r)
                .into_iter()
                .filter_map(|key| match choices {
                    Some(rows) => r.with_row(rows, &key, |choice| choice.map(|choice| choice.label.clone())),
                    None => collection.label(r, &key),
                })
                .collect::<Vec<_>>();
            if labels.is_empty() { fallback.clone() } else { labels.join(", ") }
        });
        let trigger = match self.trigger.take() {
            Some(trigger) => trigger(caption),
            None => button_part(
                hstack().spacing(spacing_steps(2.0)).child(option_caption(move |r| r.get(caption)).grow(1.0)).child(
                    icon(crate::icons::CARET_UP_DOWN.into()).size(spacing_steps(3.0)).foreground(ColorToken::LabelSecondary).decorative(),
                ),
                ControlSize::Regular,
                ButtonVariant::Secondary,
            ),
        };
        test_part(trigger, self.id.as_deref(), "").label(label.to_owned()).semantic_value(caption).min_width(0)
    }

    pub fn panel(&self, trigger_width: Option<ReadSignal<Option<f32>>>) -> El {
        let panel = test_part(popup_surface(vstack()), self.id.as_deref(), "popover");
        self.popup.surface(panel, trigger_width).style_patch(&self.panel_style)
    }
}

pub(super) fn picker_list(id: Option<&str>, label: &str) -> El {
    // Keyboard navigation must mount the new active row in the current cycle.
    option_list(test_part(vstack(), id, "list").label(label.to_owned())).animation(Animation::none())
}

pub(crate) fn search_options<K: Clone + Eq + Hash + Display + 'static, T: 'static>(
    b: &mut BuildCx<'_>,
    id: Option<&str>,
    label: &str,
    state: SelectSearch<K, T>,
    virtualized: Option<VirtualOptions<K, T>>,
    style_row: &StylePatch,
    render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static,
) -> El {
    let collection = state.collection();
    let list = picker_list(id, label);
    let render = styled_options(id, collection, style_row, render);
    let list = match virtualized {
        Some(options) => state.virtual_options(b, list, options, render),
        None => state.options(list, render),
    };
    let id = id.map(str::to_owned);
    let no_results = KitLocale::get(b).no_results;
    vstack().shrink(1.0).min_height(0).child(list).child(show(
        move |r| r.len(collection.rows()) == 0,
        move |_| {
            test_part(text(no_results), id.as_deref(), "empty")
                .min_width(0)
                .padding(octara::Edges::horizontal(spacing_steps(3.0)))
                .padding(octara::Edges::vertical(spacing_steps(2.0)))
                .font(Font::Subheadline)
                .foreground(ColorToken::LabelSecondary)
        },
    ))
}

fn option_caption(caption: impl FnMut(&mut ReadCx<'_>) -> String + 'static) -> El {
    text(caption).min_width(0).monospaced_digits(true).text_overflow(TextOverflow::Ellipsis)
}

/// Renders the label of a Headless choice as an option row.
pub fn choice_row<K: Eq + Hash + 'static>(_: &mut BuildCx<'_>, _: &K, choice: RowSignal<Choice>) -> El {
    option_caption(move |r| r.try_with(choice, |choice| choice.label.clone()).unwrap_or_default())
}

pub(super) fn styled_options<K: Clone + Eq + Hash + Display + 'static, T: 'static>(
    id: Option<&str>,
    collection: Collection<K, T>,
    style_row: &StylePatch,
    mut render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static,
) -> impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static {
    let id = id.map(str::to_owned);
    let style_row = style_row.clone();
    move |b, key, row| {
        let option = render(b, key, row);
        let option = if let Some(id) = &id { option.test_id(format!("{id}-option-{key}")) } else { option };
        let key = key.clone();
        option_row(option)
            .style_with(move |r, p| if collection.active(r).as_ref() == Some(&key) { p.background(ColorToken::FillPressed) } else { p })
            .style_patch(&style_row)
    }
}

macro_rules! picker_methods {
    () => {
        pub fn test_id(mut self, id: impl Into<String>) -> Self {
            self.parts.id = Some(id.into());
            self
        }

        pub fn label(mut self, label: impl Into<String>) -> Self {
            self.parts.label = Some(label.into());
            self
        }

        /// Supplies unfiltered choices for the trigger's selected caption.
        /// The controller's collection continues to determine which options are displayed.
        pub fn options(mut self, choices: impl IntoReadList<K, Choice>) -> Self {
            self.parts.caption_choices = Some(choices.into_read_list());
            self
        }

        pub fn virtualized(mut self, options: VirtualOptions<K, T>) -> Self {
            self.parts.virtualized = Some(options);
            self
        }

        pub fn render(mut self, render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + Clone + 'static) -> Self {
            self.parts.set_render(render);
            self
        }

        pub fn popup(mut self, popup: PopupOptions) -> Self {
            self.parts.popup = popup;
            self
        }

        /// Sets the motion of the popup surface.
        pub fn animation(self, motion: Animation) -> Self {
            self.style_panel(|style| style.animation(motion))
        }

        pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.panel_style = style(self.parts.panel_style);
            self
        }

        pub fn style_row(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.row_style = style(self.parts.row_style);
            self
        }
    };
}

pub(super) use picker_methods;
