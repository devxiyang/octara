//! Built-in component labels, inherited through Octara context.

use octara::prelude::BuildCx;

/// The strings used by Kit when the application does not supply its own label.
///
/// Provide a locale with `build.provide_env::<KitLocaleKey>(KitLocale::zh_cn())`. Override individual labels
/// using struct update syntax, for example `KitLocale { close: "Done", ..KitLocale::en() }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KitLocale {
    pub copy: &'static str,
    pub copied: &'static str,
    pub search: &'static str,
    pub close: &'static str,
    pub loading: &'static str,
    pub clear_search: &'static str,
    pub dismiss_notification: &'static str,
    /// `"{item}"` is replaced with the picker label.
    pub search_item: &'static str,
    pub no_results: &'static str,
    pub show_password: &'static str,
    pub hide_password: &'static str,
    pub value: &'static str,
    pub progress: &'static str,
    pub resize: &'static str,
    pub collapse_primary: &'static str,
    pub expand_primary: &'static str,
    pub collapse_secondary: &'static str,
    pub expand_secondary: &'static str,
    pub note: &'static str,
    pub tip: &'static str,
    pub important: &'static str,
    pub warning: &'static str,
    pub caution: &'static str,
}

impl KitLocale {
    /// The English default.
    pub const fn en() -> Self {
        Self {
            copy: "Copy",
            copied: "Copied",
            search: "Search",
            close: "Close",
            loading: "Loading",
            clear_search: "Clear search",
            dismiss_notification: "Dismiss notification",
            search_item: "Search {item}",
            no_results: "No results",
            show_password: "Show password",
            hide_password: "Hide password",
            value: "Value",
            progress: "Progress",
            resize: "Resize",
            collapse_primary: "Collapse first pane",
            expand_primary: "Expand first pane",
            collapse_secondary: "Collapse second pane",
            expand_secondary: "Expand second pane",
            note: "Note",
            tip: "Tip",
            important: "Important",
            warning: "Warning",
            caution: "Caution",
        }
    }

    /// Simplified Chinese labels for Mainland China.
    pub const fn zh_cn() -> Self {
        Self {
            copy: "复制",
            copied: "已复制",
            search: "搜索",
            close: "关闭",
            loading: "正在加载",
            clear_search: "清除搜索",
            dismiss_notification: "关闭通知",
            search_item: "搜索{item}",
            no_results: "无搜索结果",
            show_password: "显示密码",
            hide_password: "隐藏密码",
            value: "值",
            progress: "进度",
            resize: "调整大小",
            collapse_primary: "折叠第一个窗格",
            expand_primary: "展开第一个窗格",
            collapse_secondary: "折叠第二个窗格",
            expand_secondary: "展开第二个窗格",
            note: "备注",
            tip: "提示",
            important: "重要",
            warning: "警告",
            caution: "注意",
        }
    }

    /// Reads the nearest provided locale, falling back to English.
    pub fn get(build: &BuildCx<'_>) -> Self {
        build.env_key::<KitLocaleKey>().unwrap_or_default()
    }

    /// Formats the search label for a named picker.
    pub fn search_label(&self, item: &str) -> String {
        self.search_item.replace("{item}", item)
    }
}

impl Default for KitLocale {
    fn default() -> Self {
        Self::en()
    }
}

pub struct KitLocaleKey;
impl octara::EnvKey for KitLocaleKey {
    type Value = KitLocale;
}
