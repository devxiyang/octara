//! A notes workspace composed from the desktop Kit.

use super::Controls;
use octara::prelude::*;
use octara_kit::{button, icon_button, icons, list, list_header, list_item, switch, text_area, theme::parts::input_group_outline};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Note {
    Review,
    Brief,
    Assets,
}

impl Note {
    const ALL: [Self; 3] = [Self::Review, Self::Brief, Self::Assets];

    fn title(self) -> &'static str {
        match self {
            Self::Review => "Review notes",
            Self::Brief => "Project brief",
            Self::Assets => "Asset log",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Brief => "brief",
            Self::Assets => "assets",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Review => "Check the latest revisions before sharing the notes with reviewers.",
            Self::Brief => "Record the scope and open decisions for the next review.",
            Self::Assets => "Track the files that need to be reviewed or updated.",
        }
    }

    fn glyph(self) -> icons::PhosphorIcon {
        match self {
            Self::Review => icons::NOTE,
            Self::Brief => icons::FILE_TEXT,
            Self::Assets => icons::STACK,
        }
    }
}

#[derive(Clone, Copy)]
struct Workspace {
    note: Signal<Note>,
    sidebar: Signal<bool>,
    settings: Signal<bool>,
    details: Signal<bool>,
    draft: Signal<String>,
    updates: Signal<[Option<String>; 3]>,
}

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let workspace = Workspace {
        note: build.signal(Note::Review),
        sidebar: build.signal(true),
        settings: build.signal(true),
        details: build.signal(true),
        draft: build.signal("I’ll check the remaining revisions before sharing.".into()),
        updates: build.signal([Some("The revised outline is ready for review.".into()), None, None]),
    };

    vstack()
        .test_id("storybook-compositions")
        .fill_width()
        .max_width(920.0)
        .min_height(432.0)
        .background(ColorToken::Canvas)
        .corner_radius(RadiusToken::Panel)
        .overflow_x(Overflow::Hidden)
        .overflow_y(Overflow::Hidden)
        .border(hairline())
        .border_color(ColorToken::Border)
        .child(toolbar(workspace, controls))
        .child(
            hstack()
                .align(Align::Stretch)
                .grow(1.0)
                .child(show(move |read| read.get(workspace.sidebar), move |build| sidebar(build, workspace, controls)))
                .child(note_editor(workspace, controls))
                .child(show(move |read| read.get(workspace.settings), move |_| settings(workspace, controls))),
        )
}

fn toolbar(workspace: Workspace, controls: Controls) -> El {
    hstack()
        .test_id("storybook-compositions-toolbar")
        .semantic_role(SemanticRole::Region)
        .label("Workspace toolbar")
        .align(Align::Center)
        .spacing(spacing_steps(2.0))
        .padding(octara::Edges::xy(spacing_steps(3.0), spacing_steps(2.0)))
        .background(ColorToken::Surface)
        .corner_radius_top(RadiusToken::Large)
        .border_bottom(hairline())
        .border_color(ColorToken::Border)
        .child(
            icon_button(icons::SIDEBAR)
                .test_id("storybook-compositions-toggle-sidebar")
                .label("Toggle sidebar")
                .tooltip("Toggle sidebar")
                .selected(workspace.sidebar)
                .disabled(controls.disabled)
                .on_tap(move |write| {
                    write.update(workspace.sidebar, |visible| *visible = !*visible);
                    let shown = write.get(workspace.sidebar);
                    controls.report(write, if shown { "Sidebar shown" } else { "Sidebar hidden" });
                }),
        )
        .child(text("Workspace notes").font(Font::Headline).semantic_role(SemanticRole::Heading).level(2).grow(1.0).min_width(0))
        .child(
            icon_button(icons::GEAR)
                .test_id("storybook-compositions-toggle-settings")
                .label("Toggle settings")
                .tooltip("Toggle settings")
                .selected(workspace.settings)
                .disabled(controls.disabled)
                .on_tap(move |write| {
                    write.update(workspace.settings, |visible| *visible = !*visible);
                    let shown = write.get(workspace.settings);
                    controls.report(write, if shown { "Settings shown" } else { "Settings hidden" });
                }),
        )
}

fn sidebar(build: &mut BuildCx<'_>, workspace: Workspace, controls: Controls) -> El {
    vstack()
        .test_id("storybook-compositions-sidebar")
        .width(168.0)
        .shrink(0.0)
        .padding(spacing_steps(2.0))
        .background(ColorToken::Surface)
        .corner_radius_bottom(RadiusToken::Large)
        .border_right(hairline())
        .border_color(ColorToken::Border)
        .child(
            list()
                .label("Notes")
                .test_id("storybook-compositions-notes")
                .header(list_header("Notes"))
                .child(View::fragment(Note::ALL.map(|note| note_row(build, workspace, controls, note)))),
        )
}

fn note_row(build: &mut BuildCx<'_>, workspace: Workspace, controls: Controls, note: Note) -> El {
    list_item(
        hstack()
            .align(Align::Center)
            .spacing(spacing_steps(2.0))
            .child(icon(note.glyph().into()).size(16.0).foreground(ColorToken::LabelSecondary).decorative())
            .child(text(note.title()).text_overflow(TextOverflow::Ellipsis)),
    )
    .test_id(format!("storybook-compositions-note-{}", note.id()))
    .selected(bind(move |read| read.get(workspace.note) == note))
    .on_tap(move |write| {
        write.set(workspace.note, note);
        controls.report(write, note.title());
    })
    .build(build)
    .disabled(controls.disabled)
}

fn note_editor(workspace: Workspace, controls: Controls) -> El {
    vstack()
        .grow(1.0)
        .basis(0.0)
        .min_width(0)
        .padding(spacing_steps(5.0))
        .spacing(spacing_steps(4.0))
        .child(
            vstack()
                .grow(1.0)
                .spacing(spacing_steps(2.0))
                .child(
                    text(move |read: &mut ReadCx<'_>| read.get(workspace.note).title())
                        .test_id("storybook-compositions-note-title")
                        .font(Font::Title2)
                        .font_weight(650)
                        .semantic_role(SemanticRole::Heading)
                        .level(3),
                )
                .child(show(
                    move |read| read.get(workspace.details),
                    move |_| {
                        text(move |read: &mut ReadCx<'_>| read.get(workspace.note).detail()).test_id("storybook-compositions-note-details")
                    },
                ))
                .child(show(
                    move |read| {
                        let note = read.get(workspace.note);
                        read.with(workspace.updates, |updates| updates[note as usize].is_some())
                    },
                    move |_| {
                        vstack()
                            .test_id("storybook-compositions-posted-update")
                            .spacing(spacing_steps(1.0))
                            .padding(spacing_steps(3.0))
                            .corner_radius(RadiusToken::Medium)
                            .background(ColorToken::Fill)
                            .child(text("Latest update").font(Font::Caption).foreground(ColorToken::LabelSecondary))
                            .child(text(move |read: &mut ReadCx<'_>| {
                                let note = read.get(workspace.note);
                                read.with(workspace.updates, |updates| updates[note as usize].clone().unwrap_or_default())
                            }))
                    },
                )),
        )
        .child(composer(workspace, controls))
}

fn composer(workspace: Workspace, controls: Controls) -> El {
    let submit = move |write: &mut WriteCx<'_>| {
        if write.get(controls.disabled) || write.get(controls.loading) || write.get(controls.invalid) {
            return;
        }
        let draft = write.get(workspace.draft);
        let update = draft.trim();
        if update.is_empty() {
            return;
        }
        let note = write.get(workspace.note);
        write.update(workspace.updates, |updates| updates[note as usize] = Some(update.to_owned()));
        write.set(workspace.draft, String::new());
        controls.report(write, "Update posted");
    };
    let editor = text_area(workspace.draft.into())
        .plain()
        .test_id("storybook-compositions-composer-input")
        .label("Write an update")
        .placeholder("Write an update…")
        .disabled(controls.disabled)
        .rows(2, 4);

    vstack()
        .spacing(spacing_steps(1.0))
        .child(
            input_group_outline(vstack())
                .test_id("storybook-compositions-composer")
                .corner_radius(RadiusToken::Large)
                .border(hairline())
                .border_color(ColorToken::Border)
                .background(ColorToken::Elevated)
                .shadow(Elevation::Subtle)
                .style_with(move |read, style| if read.get(controls.invalid) { style.border_color(ColorToken::Danger) } else { style })
                .child(editor)
                .child(
                    hstack()
                        .align(Align::Center)
                        .distribute(Distribute::Between)
                        .spacing(spacing_steps(2.0))
                        .padding(octara::Edges::horizontal(spacing_steps(2.0)))
                        .padding(octara::Edges::bottom(spacing_steps(2.0)))
                        .child(
                            icon_button(icons::X)
                                .test_id("storybook-compositions-clear-draft")
                                .label("Clear draft")
                                .tooltip("Clear draft")
                                .disabled(bind(move |read| read.get(controls.disabled) || read.with(workspace.draft, String::is_empty)))
                                .on_tap(move |write| {
                                    write.set(workspace.draft, String::new());
                                    controls.report(write, "Draft cleared");
                                }),
                        )
                        .child(keyed(
                            move |read| read.get(controls.size) as u8,
                            move |build, _| {
                                let size = build.sample(controls.size);
                                button("Post update")
                                    .test_id("storybook-compositions-send")
                                    .trailing(icon(icons::ARROW_UP.into()).size(14.0))
                                    .primary()
                                    .control_size(size)
                                    .loading(controls.loading)
                                    .disabled(bind(move |read| {
                                        read.get(controls.disabled)
                                            || read.get(controls.invalid)
                                            || read.with(workspace.draft, |draft| draft.trim().is_empty())
                                    }))
                                    .on_tap(submit)
                            },
                        )),
                ),
        )
        .child(show(
            move |read| read.get(controls.invalid),
            |_| {
                text("Resolve the validation error before posting.")
                    .test_id("storybook-compositions-composer-error")
                    .semantic_role(SemanticRole::Status)
                    .font(Font::Caption)
                    .foreground(ColorToken::Danger)
            },
        ))
}

fn settings(workspace: Workspace, controls: Controls) -> El {
    vstack()
        .test_id("storybook-compositions-settings")
        .width(196.0)
        .shrink(0.0)
        .padding(spacing_steps(3.0))
        .spacing(spacing_steps(3.0))
        .background(ColorToken::Surface)
        .corner_radius_bottom(RadiusToken::Large)
        .border_left(hairline())
        .border_color(ColorToken::Border)
        .child(text("Settings").font(Font::Headline).semantic_role(SemanticRole::Heading).level(3))
        .child(
            hstack().align(Align::Center).spacing(spacing_steps(2.0)).child(text("Note details").font(Font::Subheadline).grow(1.0)).child(
                switch(workspace.details.into())
                    .test_id("storybook-compositions-settings-details")
                    .label("Show note details")
                    .disabled(controls.disabled)
                    .on_toggle(move |write| {
                        let shown = write.get(workspace.details);
                        controls.report(write, if shown { "Note details shown" } else { "Note details hidden" });
                    }),
            ),
        )
        .child(divider())
        .child(
            hstack().align(Align::Center).spacing(spacing_steps(2.0)).child(text("Sidebar").font(Font::Subheadline).grow(1.0)).child(
                switch(workspace.sidebar.into())
                    .test_id("storybook-compositions-settings-sidebar")
                    .label("Show sidebar")
                    .disabled(controls.disabled)
                    .on_toggle(move |write| {
                        let shown = write.get(workspace.sidebar);
                        controls.report(write, if shown { "Sidebar shown" } else { "Sidebar hidden" });
                    }),
            ),
        )
}
