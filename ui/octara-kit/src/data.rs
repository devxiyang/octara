//! Collections, layout surfaces, and structural components.

pub mod card;
pub mod data_table;
pub mod disclosure;
pub mod empty_state;
pub mod kbd;
pub mod list;
pub mod scroll_area;
pub mod separator;
pub mod split_pane;
pub mod splitter;
pub mod tree_view;

pub use card::{Card, card};
pub use data_table::{DataTable, data_table};
pub use disclosure::{Disclosure, disclosure};
pub use empty_state::{EmptyState, empty_state};
pub use kbd::{Kbd, kbd};
pub use list::{List, ListHeader, ListItem, list, list_header, list_item};
pub use scroll_area::{ScrollArea, scroll_area};
pub use separator::{Separator, separator};
pub use split_pane::{SplitPane, split_pane};
pub use splitter::{Splitter, splitter};
pub use tree_view::{TreeView, tree_view};

use crate::TOUCH_TARGET;
use octara::prelude::*;

const ROW_GROUP: &str = "kit-data-row";

fn collection_row(element: El) -> El {
    element
        .min_h(sp(7.5))
        .when(When::Touch, |style| style.min_h(TOUCH_TARGET).min_w(TOUCH_TARGET))
        .text_size(FontSizeToken::Sm)
        .border(1.0)
        .border_color(Color::TRANSPARENT)
        .motion_color()
        .when(State::HOVER, |style| style.bg(ColorToken::SurfaceHover))
        .when(State::SELECTED, |style| style.bg(ColorToken::SurfacePressed))
        .when(State::FOCUS_VISIBLE, |style| style.border_color(ColorToken::Focus))
        .when(State::DISABLED, |style| style.opacity(0.5))
}

fn reveal_actions(group: &'static str, content: impl IntoView) -> El {
    row()
        .focus_group(FocusGroup::horizontal())
        .align(AlignItems::Center)
        .gap_1()
        .shrink_0()
        .motion_color()
        .opacity(0.0)
        .pointer_events_none()
        .group_hover(group, |style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .focus_within(|style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .when(When::Touch, |style| style.opacity(1.0).style(StyleProp::PointerEvents(true)))
        .child(content)
}
