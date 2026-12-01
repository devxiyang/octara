use super::FormState;
use crate::{
    action::button::{ButtonVariant, Size},
    input::test_part,
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;

/// A form showing validation errors that link to the fields needing attention.
#[must_use]
pub struct Form {
    root: Root,
    state: FormState,
    id: Option<String>,
    summary_style: StylePatch,
    content: View,
}

#[ui]
pub fn form(state: FormState) -> Form {
    Form { root: Root::default(), state, id: None, summary_style: StylePatch::default(), content: View::empty() }
}

impl Form {
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn style_summary(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.summary_style = style(self.summary_style);
        self
    }

    pub fn content(mut self, content: impl IntoView) -> Self {
        self.content = content.into_view();
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, state, id, summary_style, content } = self;
        let errors = state.errors();
        let entries = b.derive_list(move |r| r.get(errors).into_iter().enumerate().collect());
        let frame = test_part(col(), id.as_deref(), "").gap(sp(3.0));
        let summary = show(
            move |r| r.len(entries) != 0,
            move |_| {
                state.error_summary(
                    test_part(col(), id.as_deref(), "errors")
                        .gap(sp(1.0))
                        .border(1.0)
                        .border_color(ColorToken::Danger)
                        .rounded(RadiusToken::Md)
                        .p(sp(2.0))
                        .style_patch(&summary_style)
                        .child(each(entries, move |_, _, error| {
                            let caption = text(move |r: &mut ReadCx<'_>| {
                                crate::row_value(error, r, |entry| format!("{}: {}", entry.label, entry.message))
                            })
                            .min_w(0);
                            let link = button_part(row().child(caption), Size::Sm, ButtonVariant::Ghost).text_color(ColorToken::Danger);
                            state.error_link(link, error)
                        })),
                )
            },
        );
        root.apply(state.root(frame.child(summary).child(content)))
    }
}

impl_styled!(Form);

impl IntoView for Form {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
