//! A virtual tree with indentation and branch disclosure controls.

use crate::headless::{TreeViewState, data::tree_view::TreeRow};
use crate::{
    TOUCH_TARGET, row_value,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::hash::Hash;

use super::{ROW_GROUP, collection_row, reveal_actions};

type RowRender<K> = dyn FnMut(&mut BuildCx<'_>, &K, RowSignal<TreeRow<K>>) -> El;
type RowActions<K> = dyn FnMut(&mut BuildCx<'_>, &K, RowSignal<TreeRow<K>>) -> View;

/// A tree backed by the headless controller's keyed visible rows.
#[must_use]
pub struct TreeView<K> {
    root: Root,
    state: TreeViewState<K>,
    options: VirtualOptions<K, TreeRow<K>>,
    render: Option<Box<RowRender<K>>>,
    actions: Option<Box<RowActions<K>>>,
    row_style: StylePatch,
    actions_style: StylePatch,
}

/// Creates a tree. Set its height or give it a bounded flex slot to size the scrollport.
pub fn tree_view<K>(state: TreeViewState<K>) -> TreeView<K> {
    TreeView {
        root: Root::default(),
        state,
        options: VirtualOptions::default(),
        render: None,
        actions: None,
        row_style: StylePatch::default(),
        actions_style: StylePatch::default(),
    }
}

impl_styled!([K] TreeView<K>);

impl<K> TreeView<K> {
    pub fn label(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.label(value);
        self
    }

    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.test_id(value);
        self
    }

    /// Configures virtual row measurements and residency.
    pub fn virtualized(mut self, options: VirtualOptions<K, TreeRow<K>>) -> Self {
        self.options = options;
        self
    }

    /// Replaces the default indented label and disclosure control.
    pub fn row(mut self, render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<TreeRow<K>>) -> El + 'static) -> Self {
        self.render = Some(Box::new(render));
        self
    }

    /// Supplies secondary actions that reveal on hover, keyboard focus, or touch.
    pub fn row_actions<V: IntoView>(mut self, mut render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<TreeRow<K>>) -> V + 'static) -> Self {
        self.actions = Some(Box::new(move |build, key, row| render(build, key, row).into_view()));
        self
    }

    pub fn style_row(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.row_style = style(self.row_style);
        self
    }

    pub fn style_actions(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.actions_style = style(self.actions_style);
        self
    }
}

impl<K: Clone + Eq + Hash + 'static> TreeView<K> {
    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        let Self { root, state, options, mut render, mut actions, row_style, actions_style } = self;
        let rows = state.virtual_rows(options, move |build, key, value| {
            let content = match &mut render {
                Some(render) => render(build, key, value),
                None => branch_row(state, key, value),
            };
            let mut item = collection_row(content).rounded_concentric().motion_smooth().flip_mode(FlipMode::Clip);
            if let Some(actions) = &mut actions {
                item = item.relative().group(ROW_GROUP).track_interaction().child(
                    reveal_actions(ROW_GROUP, actions(build, key, value))
                        .absolute()
                        .end(sp(2.0))
                        .top(0.0)
                        .bottom(0.0)
                        .style_patch(&actions_style),
                );
            }
            item.style_patch(&row_style)
        });
        root.apply(state.root(col().scroll_y().min_w_0().min_h_0().motion_smooth().flip_mode(FlipMode::Clip)).child(rows))
    }
}

impl<K: Clone + Eq + Hash + 'static> IntoView for TreeView<K> {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}

fn branch_row<K: Clone + Eq + Hash + 'static>(state: TreeViewState<K>, key: &K, item: RowSignal<TreeRow<K>>) -> El {
    let key = key.clone();
    let toggle = keyed(
        move |read| match row_value(item, read, |row| (row.has_children, row.expanded)) {
            (false, _) => "leaf",
            (true, true) => "expanded",
            (true, false) => "collapsed",
        },
        move |_, branch| {
            if *branch == "leaf" {
                return spacer().grow(0.0).w(sp(6.5)).when(When::Touch, |style| style.min_w(TOUCH_TARGET)).a11y_hidden();
            }
            let glyph = if *branch == "expanded" { crate::icons::CARET_DOWN } else { crate::icons::CARET_RIGHT };
            let key = key.clone();
            el().size(sp(6.5))
                .when(When::Touch, |style| style.min_w(TOUCH_TARGET).min_h(TOUCH_TARGET))
                .align(AlignItems::Center)
                .justify(JustifyContent::Center)
                .rounded_sm()
                .hover(|style| style.bg(ColorToken::SurfaceHover))
                .a11y_hidden()
                .preserve_focus_on_press()
                .child(icon(glyph.into()).size(sp(3.0)))
                .on_press(move |write| {
                    let expanded = write.try_with(item, |row| row.expanded).unwrap_or_default();
                    state.set_expanded(write, &key, !expanded);
                })
        },
    );
    row()
        .align(AlignItems::Center)
        .gap_1()
        .style_with(move |read, style| style.ps(sp(2.0 + 4.0 * row_value(item, read, |row| row.depth) as f32)))
        .child(toggle)
        .child(text(bind(move |read| row_value(item, read, |row| row.item.label.clone()))).min_w_0())
}
