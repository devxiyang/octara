//! Themed file drop and chooser targets.

use crate::{
    action::button::{TOUCH_TARGET, control_methods, tactile},
    theme::{
        builder::{Root, impl_styled},
        parts::button_root,
    },
};
use octara::prelude::*;
use octara_icons as icons;
use std::sync::Arc;

/// A file drop target with an application-supplied chooser action.
#[must_use]
pub struct FileDropzone {
    root: Root,
    label: Arc<str>,
    label_style: StylePatch,
}

/// Creates a file drop target. Register actions with `.on_files(...)` and `.on_choose(...)`.
#[ui]
#[track_caller]
pub fn file_dropzone(label: impl Into<Arc<str>>) -> FileDropzone {
    FileDropzone { root: Root::default(), label: label.into(), label_style: StylePatch::default() }
}

impl FileDropzone {
    control_methods!(root);

    pub fn on_files(self, receive: impl Fn(&mut WriteCx<'_>, &[DroppedFile]) + 'static) -> Self {
        self.configure(move |element| element.on_file_drop(receive))
    }

    pub fn on_choose(self, choose: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.configure(move |element| element.on_press(choose))
    }

    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.label_style = style(self.label_style);
        self
    }

    fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    #[track_caller]
    pub fn build(self) -> El {
        let element = tactile(button_root(col()))
            .label(self.label.clone())
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .w_full()
            .min_w(TOUCH_TARGET)
            .min_h(TOUCH_TARGET)
            .rounded(RadiusToken::Lg)
            .bg(ColorToken::Surface)
            .text_size(FontSizeToken::Sm)
            .text_color(ColorToken::Text)
            .when(State::HOVER, |style| style.bg(ColorToken::SurfaceHover))
            .when(State::PRESSED, |style| style.bg(ColorToken::SurfacePressed))
            .when(State::DRAG_OVER, |style| style.border_color(ColorToken::Accent).bg(ColorToken::SurfaceHover))
            .child(icon(icons::UPLOAD.into()).size(sp(5.0)).a11y_hidden())
            .child(text(self.label.as_ref()).select_none().a11y_hidden().style_patch(&self.label_style));
        self.root.apply(element)
    }
}

impl_styled!(FileDropzone);

impl IntoView for FileDropzone {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
