//! Structured terminal paste, prompt history, and keyboard profiles.

use crate::{BorderStyle, DialogState, TuiTheme, button, dialog};
use octara::prelude::*;
use octara::tui::mix_oklab;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(feature = "external-editor")]
mod external_editor;
mod keys;
mod steering;
pub use keys::EditorKeymap;
use keys::{EditorKeys, KeyAction};
pub use steering::{ComposerSteering, composer_with_steering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteAttachmentPolicy {
    pub enabled: bool,
    pub max_inline_chars: Option<usize>,
    pub max_inline_lines: Option<usize>,
    pub ignore_single_line_url: bool,
    pub image_paste: bool,
    pub file_drop: bool,
}

impl Default for PasteAttachmentPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_inline_chars: Some(120),
            max_inline_lines: Some(4),
            ignore_single_line_url: true,
            image_paste: true,
            file_drop: true,
        }
    }
}

impl PasteAttachmentPolicy {
    pub fn attaches_text(self, text: &str) -> bool {
        let candidate = text.trim();
        let url = self.ignore_single_line_url
            && !text.contains(['\r', '\n'])
            && !candidate.chars().any(char::is_whitespace)
            && candidate.split_once("://").is_some_and(|(scheme, host)| {
                !host.is_empty() && !host.starts_with('/') && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            });
        self.enabled
            && !url
            && (self.max_inline_chars.is_some_and(|max| text.chars().take(max.saturating_add(1)).count() > max)
                || self.max_inline_lines.is_some_and(|max| paste_line_count(text) > max))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ComposerAttachment {
    PastedText { id: u64, content: String, lines: usize, bytes: usize },
    Image { id: u64, png_bytes: Vec<u8>, width: u32, height: u32 },
    FilePath { path: PathBuf },
}

impl std::fmt::Debug for ComposerAttachment {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(match self {
            Self::PastedText { .. } => "PastedText(<redacted>)",
            Self::Image { .. } => "Image(<redacted>)",
            Self::FilePath { .. } => "FilePath(<redacted>)",
        })
    }
}

impl ComposerAttachment {
    pub fn label(&self) -> String {
        match self {
            Self::PastedText { id, content, lines, bytes } if *lines > 1 => {
                let _ = content;
                format!("Pasted text #{id} · {lines} lines · {:.1} KB", *bytes as f64 / 1024.0)
            }
            Self::PastedText { id, content, .. } => format!("Pasted text #{id} · {} chars", content.chars().count()),
            Self::Image { id, width, height, .. } => format!("Image #{id} · {width}×{height} PNG"),
            Self::FilePath { path } => format!("File · {}", path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()),
        }
    }

    fn preview(&self) -> String {
        match self {
            Self::PastedText { content, .. } => content.clone(),
            Self::Image { png_bytes, .. } => format!("PNG image · {} bytes", png_bytes.len()),
            Self::FilePath { path } => path.display().to_string(),
        }
    }
}

#[derive(Clone, Default)]
struct History {
    entries: VecDeque<String>,
    active: Option<usize>,
    draft: String,
}

impl History {
    fn submit(&mut self, value: &str) {
        self.active = None;
        self.draft.clear();
        if value.is_empty() || self.entries.back().is_some_and(|previous| previous == value) {
            return;
        }
        if self.entries.len() >= 100 {
            self.entries.pop_front();
        }
        self.entries.push_back(value.to_owned());
    }

    fn step(&mut self, upward: bool, value: &str) -> Option<String> {
        let len = self.entries.len();
        match (upward, self.active) {
            (true, None) if len > 0 => {
                self.draft = value.to_owned();
                self.active = Some(len - 1);
            }
            (true, Some(index)) => self.active = Some(index.saturating_sub(1)),
            (false, Some(index)) if index + 1 < len => self.active = Some(index + 1),
            (false, Some(_)) => {
                self.active = None;
                return Some(std::mem::take(&mut self.draft));
            }
            _ => return None,
        }
        self.active.and_then(|index| self.entries.get(index).cloned())
    }
}

/// Appearance and input bounds of a composer.
pub struct ComposerOptions {
    pub min_rows: u16,
    pub max_rows: u16,
    pub show_metadata: bool,
    /// Drives the stop hint. The caller handles stopping its own work.
    pub streaming: Option<ReadSignal<bool>>,
    /// Extra content displayed beside the retained keyboard mode.
    pub status: Option<View>,
}

impl Default for ComposerOptions {
    fn default() -> Self {
        Self { min_rows: 1, max_rows: 6, show_metadata: true, streaming: None, status: None }
    }
}

/// Mounts a complete composer around a shared draft, history, and attachment state.
/// Configure the input to add submission, completion, or application-specific shortcuts.
pub fn composer(
    build: &mut BuildCx<'_>,
    state: Composer,
    options: ComposerOptions,
    configure: impl FnOnce(&mut BuildCx<'_>, TextInput) -> TextInput,
) -> El {
    mount_composer(build, state, options, None, configure)
}

fn mount_composer(
    build: &mut BuildCx<'_>,
    state: Composer,
    options: ComposerOptions,
    steering: Option<ComposerSteering>,
    configure: impl FnOnce(&mut BuildCx<'_>, TextInput) -> TextInput,
) -> El {
    let input =
        textarea().bind_value(state.value).cursor(CursorStyle::IBeam).rows(options.min_rows, options.max_rows).fill_width().min_width(0);
    let field = configure(build, input);
    #[cfg(feature = "external-editor")]
    let field = external_editor::shortcut(build, field, state.value);
    let running = steering.as_ref().map(ComposerSteering::running);
    let field = match steering {
        Some(steering) => steering.editor(build, state, field),
        None => field,
    };
    state.view_with_options(build, state.editor(field), options, running)
}

/// Owns attachments and editing state in the caller's build scope.
#[derive(Clone, Copy)]
pub struct Composer {
    value: Binding<String>,
    policy: PasteAttachmentPolicy,
    attachments: Signal<Vec<Arc<ComposerAttachment>>>,
    history: Signal<History>,
    next: Signal<u64>,
    keymap: Signal<EditorKeymap>,
    keys: Signal<EditorKeys>,
}

impl Composer {
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Binding<String>>, policy: PasteAttachmentPolicy) -> Self {
        Self {
            value: value.into(),
            policy,
            attachments: build.signal(Vec::new()),
            history: build.signal(History::default()),
            next: build.signal(1),
            keymap: build.signal(EditorKeymap::Standard),
            keys: build.signal(EditorKeys::default()),
        }
    }

    pub fn set_keymap(self, write: &mut WriteCx<'_>, keymap: EditorKeymap) {
        write.set_if_changed(self.keymap, keymap);
        write.set_if_changed(self.keys, EditorKeys::default());
    }

    pub fn keymap(self) -> ReadSignal<EditorKeymap> {
        self.keymap.read_only()
    }

    pub fn attachments(self) -> ReadSignal<Vec<Arc<ComposerAttachment>>> {
        self.attachments.read_only()
    }

    pub fn take_submission(self, write: &mut WriteCx<'_>) -> (String, Vec<ComposerAttachment>) {
        let value = write.get(self.value);
        write.mutate(self.history, |history| {
            history.submit(&value);
            true
        });
        let attachments = write.get(self.attachments).into_iter().map(Arc::unwrap_or_clone).collect();
        write.set(self.attachments, Vec::new());
        write.set(self.value, String::new());
        (value, attachments)
    }

    fn has_submission(self, read: &mut ReadCx<'_>) -> bool {
        read.with(self.value, |text| !text.trim().is_empty()) || read.with(self.attachments, |items| !items.is_empty())
    }

    pub fn editor(self, field: TextInput) -> TextInput {
        use octara::tui::TuiCaret;
        field
            .cell_caret_with(move |read| {
                if read.get(self.keymap) == EditorKeymap::Vim && !read.get(self.keys).insert() { TuiCaret::Block } else { TuiCaret::Bar }
            })
            .on_key(move |write, key| self.handle_key(write, key))
            .on_paste(move |write, event| self.paste(write, &event.items))
            .on_file_drop(move |write, files| {
                if self.policy.enabled && self.policy.file_drop {
                    for file in files {
                        if let DroppedFile::Path(path) = file {
                            self.push(write, ComposerAttachment::FilePath { path: path.clone() });
                        }
                    }
                }
            })
    }

    pub fn view(self, build: &mut BuildCx<'_>, field: TextInput) -> El {
        self.view_with_options(build, field, ComposerOptions::default(), None)
    }

    fn view_with_options(
        self,
        build: &mut BuildCx<'_>,
        field: TextInput,
        options: ComposerOptions,
        running: Option<ReadSignal<bool>>,
    ) -> El {
        let focused = build.signal(false);
        let streaming = running.or(options.streaming);
        let field = field
            .on_focus(move |write| {
                write.set_if_changed(focused, true);
            })
            .on_blur(move |write| {
                write.set_if_changed(focused, false);
            });
        let preview = build.signal(None::<Arc<ComposerAttachment>>);
        let state = DialogState::new(build, false);
        let rows = build.derive_list(move |read| read.get(self.attachments).into_iter().enumerate().collect::<Vec<_>>());
        let strip = hstack()
            .fill_width()
            .wrap(octara::FlexWrap::Wrap)
            .spacing(1)
            .selectable(false)
            .style_with(move |read, patch| {
                let has_attachments = read.with(self.attachments, |items| !items.is_empty());
                patch.padding(Edges::bottom(Length::Px(if has_attachments { 1.0 } else { 0.0 })))
            })
            .child(each(rows, move |_, &index, row| {
                hstack()
                    .style_in_env(pill_surface)
                    .child(
                        button(
                            move |read: &mut ReadCx<'_>| read.get(row).label(),
                            move |write| {
                                let item = write.get(row);
                                write.set(preview, Some(item));
                                state.set_open(write, true);
                            },
                        )
                        .style_in_env(pill_surface),
                    )
                    .child(button("×", move |write| self.remove(write, index)).label("Remove attachment").style_in_env(pill_surface))
            }));
        let metadata =
            options.show_metadata.then(|| self.metadata(build, running.or(options.streaming), running.is_some(), options.status));
        let shell = vstack()
            .semantic_label("Composer")
            .semantic_role(SemanticRole::Region)
            .semantic_data(move |read| {
                crate::semantic::object([
                    ("attachments", read.with(self.attachments, Vec::len).into()),
                    ("streaming", streaming.is_some_and(|signal| read.get(signal)).into()),
                ])
            })
            .semantic_action("clear", "clear()", move |write, _| {
                write.set(self.value, String::new());
                write.set(self.attachments, Vec::new());
                true
            })
            .fill_width()
            .min_width(0)
            .cell_border(BorderStyle::Rounded)
            .border(1)
            .style_in_env(move |read, env, patch| {
                let theme = TuiTheme::read(read, env);
                let border = if read.get(focused) && read.get(env.appears_active) {
                    mix_oklab(theme.separator, theme.focus_ring, 0.30)
                } else {
                    theme.separator
                };
                patch
                    .padding(Edges::horizontal(crate::chrome::horizontal_padding(read)))
                    .background(theme.surface)
                    .foreground(theme.primary)
                    .border_color(border)
            })
            .child(strip)
            .child(field)
            .child(metadata);
        let margins = [Some(Length::Px(1.0)), Some(Length::Px(1.0)), None, Some(Length::Px(1.0))];
        let root = vstack().fill_width().min_width(0).shrink(0.0).padding(Edges::from(margins)).child(shell);
        dialog(state, root, "Attachment preview", move |_| {
            vstack().max_height(14).overflow_y(Overflow::Scroll).child(
                text(move |read: &mut ReadCx<'_>| read.get(preview).map_or_else(String::new, |item| item.preview())).selectable(true),
            )
        })
    }

    fn metadata(self, build: &mut BuildCx<'_>, streaming: Option<ReadSignal<bool>>, steering: bool, status: Option<View>) -> El {
        let hint = build.memo(move |read| {
            if streaming.is_some_and(|streaming| read.get(streaming)) {
                if steering { SubmissionHint::Steer } else { SubmissionHint::Stop }
            } else if self.has_submission(read) {
                SubmissionHint::Send
            } else {
                SubmissionHint::Empty
            }
        });
        let has_custom_status = status.is_some();
        hstack()
            .height(1)
            .min_width(0)
            .fill_width()
            .spacing(1)
            .selectable(false)
            .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted))
            .child(
                hstack()
                    .grow(1.0)
                    .min_width(0)
                    .spacing(1)
                    .child(
                        text(move |read: &mut ReadCx<'_>| match read.get(self.keymap) {
                            EditorKeymap::Emacs => "Emacs",
                            EditorKeymap::Vim if read.get(self.keys).insert() => "Vim Insert",
                            EditorKeymap::Vim => "Vim Normal",
                            EditorKeymap::Standard if !has_custom_status => "Shift+Enter newline",
                            EditorKeymap::Standard => "",
                        })
                        .min_width(0)
                        .text_overflow(TextOverflow::Ellipsis),
                    )
                    .child(status),
            )
            .child(
                text(move |read: &mut ReadCx<'_>| match read.get(hint) {
                    SubmissionHint::Empty => " Enter ↵ ",
                    SubmissionHint::Send => " Send ↵ ",
                    SubmissionHint::Steer => " Steer ↵ · Esc Stop ",
                    SubmissionHint::Stop => " Stop ⎋ ",
                })
                .shrink(0.0)
                .style_in_env(move |read, env, patch| {
                    let theme = TuiTheme::read(read, env);
                    match read.get(hint) {
                        SubmissionHint::Empty => patch.foreground(theme.muted),
                        SubmissionHint::Send | SubmissionHint::Steer => {
                            patch.background(theme.accent_surface).foreground(theme.accent_foreground)
                        }
                        SubmissionHint::Stop => patch.background(mix_oklab(theme.surface, theme.warning, 0.17)).foreground(theme.warning),
                    }
                }),
            )
    }

    fn paste(self, write: &mut WriteCx<'_>, items: &[ClipboardItem]) -> bool {
        if !self.policy.enabled {
            return false;
        }
        let mut attached = false;
        for item in items {
            match item {
                ClipboardItem::Text(text) if self.policy.file_drop && terminal_file_path(text).is_some() => {
                    self.push(write, ComposerAttachment::FilePath { path: terminal_file_path(text).unwrap() });
                }
                ClipboardItem::Text(content) if self.policy.attaches_text(content) => {
                    let id = self.next_id(write);
                    self.push(
                        write,
                        ComposerAttachment::PastedText {
                            id,
                            content: content.clone(),
                            lines: paste_line_count(content),
                            bytes: content.len(),
                        },
                    );
                }
                ClipboardItem::Image { media_type, bytes } if self.policy.image_paste && media_type == "image/png" => {
                    let Some((width, height)) = png_size(bytes) else { continue };
                    let id = self.next_id(write);
                    self.push(write, ComposerAttachment::Image { id, png_bytes: bytes.clone(), width, height });
                }
                ClipboardItem::Files(paths) if self.policy.file_drop && !paths.is_empty() => {
                    for path in paths {
                        self.push(write, ComposerAttachment::FilePath { path: path.clone() });
                    }
                }
                _ => continue,
            }
            attached = true;
        }
        attached
    }

    fn next_id(self, write: &mut WriteCx<'_>) -> u64 {
        let id = write.get(self.next);
        write.set(self.next, id.saturating_add(1));
        id
    }

    fn push(self, write: &mut WriteCx<'_>, item: ComposerAttachment) {
        write.mutate(self.attachments, |items| {
            items.push(Arc::new(item));
            true
        });
    }

    fn remove(self, write: &mut WriteCx<'_>, index: usize) {
        write.mutate(self.attachments, |items| {
            if index >= items.len() {
                return false;
            }
            items.remove(index);
            true
        });
    }

    fn handle_key(self, write: &mut WriteCx<'_>, key: &KeyEvent) -> bool {
        if key.key == Key::Backspace && key.modifiers.is_empty() && write.with(self.value, String::is_empty) {
            let len = write.with(self.attachments, Vec::len);
            if len > 0 {
                self.remove(write, len - 1);
                return true;
            }
        }
        let Some(editor) = write.focused_editor() else { return false };
        let keymap = write.get(self.keymap);
        let mut state = write.get(self.keys);
        let action = state.action(keymap, key);
        write.set_if_changed(self.keys, state);
        match action {
            KeyAction::Command(command) => write.editor_command(editor, command),
            KeyAction::DeleteLine => {
                let value = write.get(self.value);
                let cursor = editor.selection.1.min(value.len());
                let start = value[..cursor].rfind('\n').map_or(0, |index| index + 1);
                let end = value[cursor..].find('\n').map_or(value.len(), |index| cursor + index + 1);
                let start = if end == value.len() && !value.ends_with('\n') && start > 0 { start - 1 } else { start };
                write.replace_editor_text(editor, start..end, "")
            }
            KeyAction::OpenLine => {
                let value = write.get(self.value);
                let cursor = editor.selection.1.min(value.len());
                let end = value[cursor..].find('\n').map_or(value.len(), |index| cursor + index);
                write.replace_editor_text(editor, end..end, "\n")
            }
            KeyAction::Consume => true,
            KeyAction::Pass => self.history_key(write, editor, key),
        }
    }

    fn history_key(self, write: &mut WriteCx<'_>, editor: octara_core::tree::editor::EditorState, key: &KeyEvent) -> bool {
        if !key.modifiers.is_empty() || !matches!(key.key, Key::Up | Key::Down) {
            return false;
        }
        let value = write.get(self.value);
        let cursor = editor.selection.1.min(value.len());
        let upward = key.key == Key::Up;
        let at_boundary = if upward { !value[..cursor].contains('\n') } else { !value[cursor..].contains('\n') };
        if !at_boundary {
            return false;
        }
        let mut history = write.get(self.history);
        let Some(replacement) = history.step(upward, &value) else { return false };
        if write.replace_editor_text(editor, 0..value.len(), replacement) {
            write.set(self.history, history);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubmissionHint {
    Empty,
    Send,
    Steer,
    Stop,
}

fn pill_surface(read: &mut ReadCx<'_>, env: Env, patch: StylePatch) -> StylePatch {
    let theme = TuiTheme::read(read, env);
    patch.background(theme.accent_surface).foreground(theme.accent_foreground)
}

fn paste_line_count(text: &str) -> usize {
    let mut previous = 0;
    let mut count = 1;
    for byte in text.bytes() {
        count += usize::from(byte == b'\r' || byte == b'\n' && previous != b'\r');
        previous = byte;
    }
    count
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..16)? != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

fn terminal_file_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    if text.contains(['\n', '\r', '\0']) {
        return None;
    }
    let candidate = text.strip_prefix("file://").unwrap_or(text);
    let candidate = candidate.strip_prefix('\'').and_then(|path| path.strip_suffix('\'')).unwrap_or(candidate);
    let path = PathBuf::from(candidate);
    (path.is_absolute() && path.is_file()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_policy_counts_unicode_and_lines_independently() {
        let policy = PasteAttachmentPolicy::default();
        assert!(!policy.attaches_text(&"界".repeat(120)));
        assert!(policy.attaches_text(&"界".repeat(121)));
        assert!(policy.attaches_text("1\n2\n3\n4\n5"));
        assert!(policy.attaches_text("1\r2\r3\r4\r5"));
        assert_eq!(paste_line_count("1\r\n2\r3\n4\r5"), 5);
        assert!(!policy.attaches_text(&format!(" https://example.org/{} ", "x".repeat(150))));
        assert!(!PasteAttachmentPolicy { enabled: false, ..policy }.attaches_text(&"x".repeat(200)));
    }

    #[test]
    fn history_restores_the_unsent_draft() {
        let mut history = History::default();
        history.submit("one");
        history.submit("two");
        assert_eq!(history.step(true, "draft").as_deref(), Some("two"));
        assert_eq!(history.step(true, "two").as_deref(), Some("one"));
        assert_eq!(history.step(false, "one").as_deref(), Some("two"));
        assert_eq!(history.step(false, "two").as_deref(), Some("draft"));
    }
}
