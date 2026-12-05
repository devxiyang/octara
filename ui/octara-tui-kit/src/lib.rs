//! Cell-native controls and developer tools for Octara terminal applications.

mod approval_bar;
mod chrome;
mod code;
mod composer;
mod controls;
mod data_table;
mod developer;
mod diff;
mod filter_bar;
mod key_value_view;
mod log_viewer;
mod overlay;
mod scroll;
mod scroll_jump;
mod search;
mod semantic;
mod sparkline;
mod split;
mod theme;
#[cfg(feature = "theme-files")]
mod theme_file;
mod thinking_block;

#[cfg(feature = "markdown")]
mod markdown;
#[cfg(all(feature = "syntax-highlight", not(target_arch = "wasm32")))]
mod syntax;

pub use approval_bar::{ApprovalDecision, approval_bar};
pub use chrome::{KeybindAction, keybind_bar, keybind_bar_actions, panel, status_bar};
pub use code::{CodeOptions, PlainHighlighter, code_view};
pub use composer::{
    Composer, ComposerAttachment, ComposerOptions, ComposerSteering, EditorKeymap, PasteAttachmentPolicy, composer, composer_with_steering,
};
pub use controls::{TreeItem, button, checkbox, list, select, switch, tabs, text_area, text_input, tree_view};
pub use data_table::{ColumnSize, DataColumn, data_table};
pub use developer::{ToolStatus, tool_card};
pub use diff::{DiffLayout, DiffOptions, DiffSource, diff_view};
pub use filter_bar::{FilterBar, filter_bar};
pub use key_value_view::{KeyValue, key_value_view};
pub use log_viewer::{LogDetails, LogEntry, LogLevel, log_viewer};
pub use overlay::{Command, command_palette, confirm_dialog, console_overlay, dialog, progress, spinner, toast};
pub use scroll::{ScrollBox, scroll_bar, scroll_box, scroll_box_with_smooth_jumps};
pub use search::{SearchMatch, SearchState};
pub use sparkline::{SparklineOptions, metric_tile, sparkline};
pub use split::{SplitPaneOptions, split_pane, split_pane_with};
pub use theme::{SyntaxPalette, ThemeSeed, ThemeSurfaceMode, TuiIcon, TuiTheme, TuiThemeKey};
#[cfg(feature = "theme-files")]
pub use theme_file::ThemeLoadError;
pub use thinking_block::{ThinkingSummary, thinking_block};

pub use octara::tui::{BorderStyle, BorderTitle, FrameBuffer, FrameCell, IconProfile, TitleAlignment};
pub use octara_kit::headless::{DialogState, SelectionModel, ToastOptions, ToastQueue, TreeViewState};

#[cfg(feature = "markdown")]
pub use markdown::{completion_menu, markdown_view, terminal_markdown_renderer};
#[cfg(all(feature = "syntax-highlight", not(target_arch = "wasm32")))]
pub use syntax::TreeSitterHighlighter;

#[cfg(all(feature = "pty", any(unix, windows)))]
mod terminal_pane;
#[cfg(all(feature = "pty", any(unix, windows)))]
pub use terminal_pane::{TerminalPaneOptions, terminal_pane, terminal_pane_with_status};
