//! A standalone horizontal resize handle for independently arranged panes.

use crate::headless::data::splitter::SplitterState;
use crate::{
    KitLocale, TOUCH_TARGET,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// A horizontal resize handle driven by the application's width binding.
#[must_use]
pub struct Splitter {
    root: Root,
    width: Binding<f32>,
}

/// Creates a horizontal handle. The width binding owns bounds and may normalize or reject changes.
pub fn splitter(width: Binding<f32>) -> Splitter {
    Splitter { root: Root::default(), width }
}

impl_styled!(Splitter);

impl Splitter {
    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let handle = hstack()
            .label(KitLocale::get(build).resize)
            .width(spacing_steps(1.75))
            .for_input_mode(InputMode::Touch, |style| style.min_width(TOUCH_TARGET).min_height(TOUCH_TARGET))
            .fill_height()
            .fixed()
            .distribute(octara::Distribute::Center)
            .cursor(CursorStyle::ResizeLeftRight)
            .focus_visible(|style| style.background(ColorToken::Focus.alpha(0.3)))
            .child(hstack().width(1.0).fill_height().background(ColorToken::Border).a11y_hidden());
        self.root.apply(SplitterState::new(build, self.width).handle(delayed_highlight(build, handle)))
    }
}

pub(super) fn delayed_highlight(build: &mut BuildCx<'_>, handle: El) -> El {
    let owner = build.scope();
    let hover = build.signal(None::<TaskId>);
    let shown = build.signal(false);
    handle
        .animation(Animation::fade(0.12))
        .style_with(move |read, style| if read.get(shown) { style.background(ColorToken::FillHover) } else { style })
        .on_hover(move |write, entering| {
            if let Some(task) = write.get(hover) {
                write.cancel_task(task);
            }
            let next = entering.then(|| {
                write.spawn_in(owner, "divider highlight", move |task| async move {
                    task.sleep(std::time::Duration::from_millis(80)).await;
                    task.write(|write| {
                        write.set(shown, true);
                        write.set(hover, None);
                    });
                })
            });
            write.set(hover, next);
            if !entering {
                write.set_if_changed(shown, false);
            }
        })
}

impl IntoView for Splitter {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}
