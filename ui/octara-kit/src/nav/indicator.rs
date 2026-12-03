//! A retained presentation layer that follows the selected tab or segment.

use octara::prelude::*;
use octara_headless::Choice;
use std::hash::Hash;

#[derive(Clone, Copy)]
pub(super) struct Indicator {
    target: Signal<Option<Rect>>,
    container: Signal<Option<LayoutBox>>,
}

impl Indicator {
    pub(super) fn new(build: &mut BuildCx<'_>) -> Self {
        Self { target: build.signal(None), container: build.signal(None) }
    }

    pub(super) fn observe_choice<K: PartialEq + 'static>(
        self,
        build: &mut BuildCx<'_>,
        choice: El,
        value: Binding<Option<K>>,
        key: K,
    ) -> El {
        let bounds = build.signal(None::<LayoutBox>);
        build.watch(
            move |read| {
                if read.with(value, |value| value.as_ref() == Some(&key)) { read.get(bounds).map(|bounds| bounds.rect) } else { None }
            },
            move |write, bounds, _| {
                if let Some(bounds) = bounds {
                    write.set_if_changed(self.target, Some(*bounds));
                }
            },
        );
        choice.observe_geometry(bounds)
    }

    pub(super) fn layer<K: Eq + Hash + Clone + 'static>(
        self,
        container: El,
        indicator: El,
        id: Option<&str>,
        value: Binding<Option<K>>,
        choices: ReadList<K, Choice>,
    ) -> El {
        let indicator = if let Some(id) = id { indicator.test_id(format!("{id}-indicator")) } else { indicator };
        container.relative().observe_geometry(self.container).child(
            indicator.absolute().z(0).a11y_hidden().pointer_events_none().style_with(move |read, style| {
                let target = read.get(self.target);
                let selected = read.get(value).is_some_and(|key| read.rank(choices, &key).is_some());
                let border = read.get(self.container).unwrap_or_default().border;
                if let Some(target) = target.filter(|_| selected) {
                    style.left(target.x - border.left).top(target.y - border.top).w(target.w).h(target.h)
                } else {
                    style.display(Display::None)
                }
            }),
        )
    }
}
