//! Caller-authored root styles and attributes shared by Kit builders.

use octara::{
    prelude::{El, Prop, StylePatch, StyleProp, Styled},
    view::ElementContent,
};
use std::sync::Arc;

type Configure<C> = Box<dyn FnOnce(El<C>) -> El<C>>;

pub(crate) struct Root<C = ElementContent> {
    style: StylePatch,
    configure: Option<Configure<C>>,
}

impl<C> Default for Root<C> {
    fn default() -> Self {
        Self { style: StylePatch::default(), configure: None }
    }
}

impl<C: 'static> Root<C> {
    pub(crate) fn configure(mut self, configure: impl FnOnce(El<C>) -> El<C> + 'static) -> Self {
        self.configure = Some(match self.configure {
            Some(previous) => Box::new(move |el| configure(previous(el))),
            None => Box::new(configure),
        });
        self
    }

    pub(crate) fn take_style(&mut self) -> StylePatch {
        std::mem::take(&mut self.style)
    }

    pub(crate) fn apply(self, element: El<C>) -> El<C> {
        let element = element.style_patch(&self.style);
        match self.configure {
            Some(configure) => configure(element),
            None => element,
        }
    }
}

impl Root {
    pub(crate) fn label(self, label: Prop<Arc<str>>) -> Self {
        self.configure(move |element| element.label(label))
    }

    pub(crate) fn test_id(self, id: Prop<Arc<str>>) -> Self {
        self.configure(move |element| element.test_id(id))
    }

    pub(crate) fn disabled(self, disabled: Prop<bool>) -> Self {
        self.configure(move |element| element.disabled(disabled))
    }

    pub(crate) fn autofocus(self) -> Self {
        self.configure(El::autofocus)
    }
}

impl<C> Styled for Root<C> {
    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.style = self.style.push_styles(properties);
        self
    }
}

macro_rules! impl_styled {
    ([$($bounds:tt)+] $builder:ty) => {
        impl<$($bounds)+> octara::prelude::Styled for $builder {
            fn push_styles(mut self, properties: &[octara::prelude::StyleProp]) -> Self {
                self.root = octara::prelude::Styled::push_styles(self.root, properties);
                self
            }
        }
    };
    ($builder:ty) => {
        impl octara::prelude::Styled for $builder {
            fn push_styles(mut self, properties: &[octara::prelude::StyleProp]) -> Self {
                self.root = octara::prelude::Styled::push_styles(self.root, properties);
                self
            }
        }
    };
}

pub(crate) use impl_styled;
