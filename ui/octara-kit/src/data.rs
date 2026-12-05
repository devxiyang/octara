//! Collections, layout surfaces, and structural components.

pub mod disclosure;
pub mod list;
pub mod scroll_area;
pub mod split_pane;
pub mod splitter;
pub mod tree_view;

pub use disclosure::{Disclosure, disclosure};
pub use list::{List, ListHeader, ListItem, list, list_header, list_item};
pub use scroll_area::{ScrollArea, scroll_area};
pub use split_pane::{AdaptiveCollapse, SplitPane, split_pane};
pub use splitter::{Splitter, splitter};
pub use tree_view::{TreeView, tree_view};

use crate::TOUCH_TARGET;
use octara::prelude::*;

const ROW_GROUP: &str = "kit-data-row";

fn collection_row(element: El) -> El {
    element
        .min_height(spacing_steps(7.5))
        .for_input_mode(InputMode::Touch, |style| style.min_height(TOUCH_TARGET).min_width(TOUCH_TARGET))
        .font(Font::Subheadline)
        .animation(Animation::fade(0.16))
        .for_state(State::PRESSED, |style| style.background(ColorToken::FillPressed))
        .for_state(State::SELECTED, |style| style.background(ColorToken::FillPressed))
        .focus_visible(|style| style.ring(2).ring_color(ColorToken::Focus.alpha(0.55)))
        .for_state(State::DISABLED, |style| style.opacity(0.5))
}

fn reveal_actions(group: &'static str, content: impl IntoView) -> El {
    hstack()
        .focus_group(FocusGroup::horizontal())
        .align(octara::Align::Center)
        .spacing(spacing_steps(1.0))
        .fixed()
        .animation(Animation::fade(0.12))
        .opacity(0.0)
        .pointer_events_none()
        .group_hover(group, |style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .focus_within(|style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .for_input_mode(InputMode::Touch, |style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .child(content)
}
