//! Collection, feedback, and rich text examples.

use super::Controls;
use octara::prelude::*;
use octara_kit::{
    Control, ToastOptions, ToastQueue, TreeItem, button,
    headless::{SelectionModel, TreeViewState},
    icons, list, list_header, list_item, progress, spinner, toast_viewport, tree_view,
};
use octara_markdown::{MarkdownConfig, MarkdownTheme, markdown_with};

const SAMPLE: &str = r#"### Workspace update

The **review notes** are ready. Use `review.md` to record changes.

- 简体中文：已更新评审记录。
- 日本語：レビューの準備ができました。
- 한국어: 검토 준비가 완료되었습니다. ✨

> Looks good for the next round. 👍
"#;

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let toasts = ToastQueue::new(build);
    let files = file_list(build, controls);
    let folders = folder_tree(build, controls);
    let activity = activity(build, controls, toasts);

    vstack()
        .test_id("storybook-feedback")
        .relative()
        .fill_width()
        .spacing(spacing_steps(4.0))
        .child(
            hstack()
                .wrap(FlexWrap::Wrap)
                .align(Align::Stretch)
                .spacing(spacing_steps(4.0))
                .child(files.grow(1.0).basis(280.0).min_width(0))
                .child(folders.grow(1.0).basis(280.0).min_width(0)),
        )
        .child(activity)
        .child(
            panel("Markdown").child(
                markdown_with(build, SAMPLE, MarkdownConfig::default().theme(MarkdownTheme::chat()))
                    .test_id("storybook-feedback-markdown")
                    .padding(spacing_steps(1.0)),
            ),
        )
        .child(toast_viewport(toasts).test_id("storybook-feedback-toasts"))
}

fn file_list(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let selected = build.signal("review");
    let files =
        [("review", "Review notes", icons::NOTE), ("brief", "Project brief", icons::FILE_TEXT), ("assets", "Asset log", icons::STACK)];

    panel("List").child(
        list()
            .label("Recent files")
            .test_id("storybook-feedback-list")
            .header(list_header("Recent files").test_id("storybook-feedback-list-header"))
            .child(View::fragment(files.map(|(key, title, glyph)| {
                list_item(
                    hstack()
                        .align(Align::Center)
                        .spacing(spacing_steps(2.0))
                        .child(icon(glyph.into()).size(16.0).foreground(ColorToken::LabelSecondary).decorative())
                        .child(text(title)),
                )
                .test_id(format!("storybook-feedback-list-{key}"))
                .selected(bind(move |read| read.get(selected) == key))
                .on_tap(move |write| {
                    write.set(selected, key);
                    controls.report(write, title);
                })
                .build(build)
                .disabled(controls.disabled)
            }))),
    )
}

fn folder_tree(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let files = build.list_from([
        ("workspace", TreeItem::new("Workspace")),
        ("notes", TreeItem::new("Notes").under("workspace")),
        ("assets", TreeItem::new("Assets").under("workspace")),
        ("archive", TreeItem::new("Archive")),
        ("previous", TreeItem::new("Previous reviews").under("archive")),
    ]);
    let selected = build.signal(Some("notes"));
    let binding = build.binding(
        move |read| read.get(selected),
        move |write, value| {
            write.set_if_changed(selected, value);
            let label = match value {
                Some("workspace") => "Workspace",
                Some("notes") => "Notes",
                Some("assets") => "Assets",
                Some("archive") => "Archive",
                Some("previous") => "Previous reviews",
                _ => "Selection cleared",
            };
            controls.report(write, label);
        },
    );
    let tree = TreeViewState::new(build, files, Control::Uncontrolled(vec!["workspace"]), SelectionModel::Single(binding));

    panel("Tree view").child(
        tree_view(tree)
            .test_id("storybook-feedback-tree")
            .label("Workspace folders")
            .height(156.0)
            .build(build)
            .disabled(controls.disabled),
    )
}

fn activity(build: &mut BuildCx<'_>, controls: Controls, toasts: ToastQueue<String>) -> El {
    let percent = build.signal(40_u8);
    let value = build.memo(move |read| (!read.get(controls.loading)).then(|| f64::from(read.get(percent))));
    let status = text(
        move |read: &mut ReadCx<'_>| {
            if read.get(controls.loading) { "Calculating…".to_owned() } else { format!("{}%", read.get(percent)) }
        },
    )
    .monospaced_digits(true)
    .font(Font::Caption)
    .foreground(ColorToken::LabelSecondary);

    panel("Activity")
        .child(
            hstack()
                .align(Align::Center)
                .spacing(spacing_steps(4.0))
                .child(
                    vstack()
                        .grow(1.0)
                        .basis(0.0)
                        .min_width(0)
                        .child(
                            hstack()
                                .distribute(Distribute::Between)
                                .align(Align::Center)
                                .child(text("Import progress").font(Font::Subheadline))
                                .child(status),
                        )
                        .child(progress(value).max(100.0).label("Import progress").test_id("storybook-feedback-progress")),
                )
                .child(
                    hstack()
                        .spacing(spacing_steps(2.0))
                        .align(Align::Center)
                        .child(spinner().label("Waiting for preview").test_id("storybook-feedback-spinner"))
                        .child(text("Waiting for preview").font(Font::Subheadline).foreground(ColorToken::LabelSecondary)),
                ),
        )
        .child(keyed(
            move |read| read.get(controls.size) as u8,
            move |build, _| {
                let size = build.sample(controls.size);
                hstack()
                    .wrap(FlexWrap::Wrap)
                    .align(Align::Center)
                    .spacing(spacing_steps(2.0))
                    .child(
                        button(move |read: &mut ReadCx<'_>| if read.get(percent) == 100 { "Restart import" } else { "Advance progress" })
                            .test_id("storybook-feedback-advance")
                            .control_size(size)
                            .disabled(bind(move |read| read.get(controls.disabled) || read.get(controls.loading)))
                            .on_tap(move |write| {
                                let next = write.update(percent, |value| {
                                    *value = if *value == 100 { 0 } else { (*value + 20).min(100) };
                                    *value
                                });
                                controls.report(write, &format!("Import progress {next}%"));
                            }),
                    )
                    .child(
                        button("Show toast")
                            .test_id("storybook-feedback-show-toast")
                            .control_size(size)
                            .disabled(controls.disabled)
                            .on_tap(move |write| {
                                toasts.push(write, "Review notes saved.".to_owned(), ToastOptions::default());
                                controls.report(write, "Toast shown");
                            }),
                    )
            },
        ))
}

fn panel(title: &str) -> El {
    vstack()
        .spacing(spacing_steps(2.0))
        .padding(spacing_steps(4.0))
        .background(ColorToken::Surface)
        .corner_radius(RadiusToken::Large)
        .border(1.0)
        .border_color(ColorToken::Border)
        .child(text(title).font(Font::Headline).semantic_role(SemanticRole::Heading).level(2))
}
