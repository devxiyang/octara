//! A list box with group headings, row actions, and status slots.

use crate::{
    KitLocale, TOUCH_TARGET,
    theme::{
        builder::{Root, impl_styled},
        feedback::emit_haptic,
    },
};
use octara::prelude::*;

use super::{ROW_GROUP, reveal_actions};

/// A vertical list box that hosts authored, keyed, or virtual items.
#[must_use]
pub struct List {
    root: Root,
    children: Vec<View>,
    header: Option<View>,
    footer: Option<View>,
    loading: Option<Prop<bool>>,
    empty: Option<Prop<bool>>,
    loading_view: Option<View>,
    empty_view: Option<View>,
    header_style: StylePatch,
    footer_style: StylePatch,
    status_style: StylePatch,
}

/// Creates a list box with arrow-key navigation between enabled options.
pub fn list() -> List {
    List {
        root: Root::default(),
        children: Vec::new(),
        header: None,
        footer: None,
        loading: None,
        empty: None,
        loading_view: None,
        empty_view: None,
        header_style: StylePatch::default(),
        footer_style: StylePatch::default(),
        status_style: StylePatch::default(),
    }
}

impl_styled!(List);

impl List {
    pub fn label(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.label(value));
        self
    }

    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    /// Appends content directly to the list. Use a bounded scrolling list with virtual rows.
    pub fn child(mut self, content: impl IntoView) -> Self {
        self.children.push(content.into_view());
        self
    }

    pub fn header(mut self, content: impl IntoView) -> Self {
        self.header = Some(content.into_view());
        self
    }

    pub fn footer(mut self, content: impl IntoView) -> Self {
        self.footer = Some(content.into_view());
        self
    }

    /// Shows the loading slot while data is loading and keeps existing row scopes alive.
    pub fn loading(mut self, loading: impl IntoProp<bool>) -> Self {
        self.loading = Some(loading.into_prop());
        self
    }

    /// Shows the empty slot when the caller reports no items and loading has finished.
    pub fn empty(mut self, empty: impl IntoProp<bool>) -> Self {
        self.empty = Some(empty.into_prop());
        self
    }

    pub fn loading_view(mut self, content: impl IntoView) -> Self {
        self.loading_view = Some(content.into_view());
        self
    }

    pub fn empty_view(mut self, content: impl IntoView) -> Self {
        self.empty_view = Some(content.into_view());
        self
    }

    pub fn style_header(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.header_style = style(self.header_style);
        self
    }

    pub fn style_footer(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.footer_style = style(self.footer_style);
        self
    }

    pub fn style_status(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.status_style = style(self.status_style);
        self
    }

    pub fn observe_scroll(mut self, offset: Signal<Vec2>) -> Self {
        self.root = self.root.configure(move |element| element.observe_scroll(offset));
        self
    }

    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let locale = KitLocale::get(build);
        let mut list = vstack().semantic_role(SemanticRole::List).focus_group(FocusGroup::vertical()).spacing(spacing_steps(0.5));
        if let Some(header) = self.header {
            list = list.child(vstack().style_patch(&self.header_style).child(header));
        }
        list = list.children(self.children);
        let has_loading = self.loading.is_some();
        let has_empty = self.empty.is_some();
        if has_loading || has_empty {
            let mut loading = self.loading;
            let mut empty = self.empty;
            let status = build.memo(move |read| {
                if flag(&mut loading, read) {
                    Status::Loading
                } else if flag(&mut empty, read) {
                    Status::Empty
                } else {
                    Status::Ready
                }
            });
            let style = || {
                vstack()
                    .padding(spacing_steps(2.0))
                    .font(octara::Font::Subheadline)
                    .foreground(ColorToken::LabelSecondary)
                    .style_patch(&self.status_style)
            };
            if has_loading {
                let content = self.loading_view.unwrap_or_else(|| text(locale.loading).into_view());
                list = list.child(
                    style()
                        .semantic_role(SemanticRole::Status)
                        .child(content)
                        .visible_when(move |read: &mut ReadCx<'_>| read.get(status) == Status::Loading),
                );
            }
            if has_empty {
                let content = self.empty_view.unwrap_or_else(|| text(locale.no_results).into_view());
                list = list.child(style().child(content).visible_when(move |read: &mut ReadCx<'_>| read.get(status) == Status::Empty));
            }
        }
        if let Some(footer) = self.footer {
            list = list.child(vstack().style_patch(&self.footer_style).child(footer));
        }
        self.root.apply(list)
    }
}

impl IntoView for List {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Ready,
    Loading,
    Empty,
}

fn flag(prop: &mut Option<Prop<bool>>, read: &mut ReadCx<'_>) -> bool {
    match prop {
        Some(Prop::Static(value)) => *value,
        Some(Prop::Dyn(value)) => value(read),
        None => false,
    }
}

/// A focusable option in a list box.
#[must_use]
pub struct ListItem {
    root: Root,
    content: View,
    actions: Option<View>,
    actions_style: StylePatch,
    haptic: Option<HapticToken>,
}

/// Creates a list option. Add selection, activation, and context actions at the call site.
pub fn list_item(content: impl IntoView) -> ListItem {
    ListItem { root: Root::default(), content: content.into_view(), actions: None, actions_style: StylePatch::default(), haptic: None }
}

impl_styled!(ListItem);

impl ListItem {
    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    /// Adds secondary actions that reveal on hover, keyboard focus, or touch.
    pub fn actions(mut self, content: impl IntoView) -> Self {
        self.actions = Some(content.into_view());
        self
    }

    pub fn style_actions(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.actions_style = style(self.actions_style);
        self
    }

    /// Emits optional tactile feedback on activation.
    pub fn haptic(mut self, token: HapticToken) -> Self {
        self.haptic = Some(token);
        self
    }

    pub fn selected(mut self, selected: impl IntoProp<bool>) -> Self {
        let selected = selected.into_prop();
        self.root = self.root.configure(move |el| el.selected(selected));
        self
    }

    pub fn focus_preferred(mut self, preferred: impl IntoProp<bool>) -> Self {
        let preferred = preferred.into_prop();
        self.root = self.root.configure(move |el| el.focus_preferred(preferred));
        self
    }

    pub fn on_tap(mut self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.root = self.root.configure(move |el| el.on_tap(press));
        self
    }

    pub fn on_secondary_press(mut self, press: impl Fn(&mut WriteCx<'_>, Point) + 'static) -> Self {
        self.root = self.root.configure(move |el| el.on_secondary_press(press));
        self
    }

    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        let item = hstack()
            .semantic_role(SemanticRole::Item)
            .focusable()
            .align(octara::Align::Center)
            .spacing(spacing_steps(2.0))
            .min_height(spacing_steps(8.0))
            .for_input_mode(InputMode::Touch, |style| style.min_height(TOUCH_TARGET).min_width(TOUCH_TARGET))
            .padding(octara::Edges::horizontal(spacing_steps(2.0)))
            .shape(Shape::Concentric)
            .font(octara::Font::Subheadline)
            .foreground(ColorToken::Label)
            .animation(Animation::fade(0.12))
            .for_state(State::SELECTED, |style| style.background(ColorToken::FillPressed))
            .focus_visible(|style| style.ring(2).ring_color(ColorToken::Focus.alpha(0.55)))
            .disabled_style(|style| style.opacity(0.5))
            .style_in_env(|read, env, style| {
                read.with(env.theme, |theme| match theme.terminal_cell_size() {
                    Some(cell) => style.min_height(cell.height).padding(octara::Edges::xy(cell.width, 0.0)),
                    None => style,
                })
            });
        let item = match self.actions {
            Some(actions) => item
                .group(ROW_GROUP)
                .child(hstack().min_width(0).grow(1.0).child(self.content))
                .child(reveal_actions(ROW_GROUP, actions).style_patch(&self.actions_style)),
            None => item.child(self.content),
        };
        let item = match self.haptic {
            Some(token) => item.on_tap(move |write| emit_haptic(write, token)),
            None => item,
        };
        self.root.apply(item)
    }
}

impl IntoView for ListItem {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}

/// The heading of a group of list options.
#[must_use]
pub struct ListHeader {
    root: Root,
    heading: El,
}

/// Creates a group heading.
pub fn list_header(label: impl IntoText) -> ListHeader {
    ListHeader { root: Root::default(), heading: text(label) }
}

impl_styled!(ListHeader);

impl ListHeader {
    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        self.root.apply(
            self.heading
                .semantic_role(SemanticRole::Heading)
                .level(3)
                .padding(octara::Edges::horizontal(spacing_steps(2.0)))
                .padding(octara::Edges::top(spacing_steps(3.0)))
                .padding(octara::Edges::bottom(spacing_steps(1.0)))
                .font(octara::Font::Caption)
                .font_weight(500)
                .foreground(ColorToken::LabelSecondary)
                .select_none(),
        )
    }
}

impl IntoView for ListHeader {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
