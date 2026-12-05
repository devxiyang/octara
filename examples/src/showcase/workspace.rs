//! A release review workspace built from styled Kit widgets and an unstyled checkbox part.

use octara::prelude::*;
use octara_kit::icons::{ARROW_LEFT, ARROW_RIGHT, PACKAGE};
use octara_kit::{
    Control, TreeItem,
    headless::{SelectionModel, TreeViewState},
};
use octara_kit::{MenuState, ToastOptions, ToastQueue, button, icon_button, list, list_item, menu, text_area, toast_viewport, tree_view};

mod queue;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Releases,
    Review(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Release {
    name: &'static str,
    platform: &'static str,
    owner: &'static str,
    status: Status,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Ready,
    InReview,
    Blocked,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::InReview => "In review",
            Self::Blocked => "Blocked",
        }
    }

    fn color(self) -> ColorToken {
        match self {
            Self::Ready => ColorToken::Success,
            Self::InReview => ColorToken::Accent,
            Self::Blocked => ColorToken::Warning,
        }
    }
}

const RELEASES: [(&str, Release); 9] = {
    use Status::{Blocked, InReview, Ready};
    [
        ("studio", Release { name: "Studio 2.4", platform: "desktop", owner: "Mika", status: InReview }),
        ("reader", Release { name: "Reader 1.8", platform: "mobile", owner: "Sana", status: Ready }),
        ("portal", Release { name: "Portal 3.2", platform: "web", owner: "Jules", status: Blocked }),
        ("capture", Release { name: "Capture 1.2", platform: "desktop", owner: "Jules", status: Ready }),
        ("field-notes", Release { name: "FormRow Notes 2.0", platform: "mobile", owner: "Alex", status: InReview }),
        ("help-center", Release { name: "Help Center 1.6", platform: "web", owner: "Mika", status: Ready }),
        ("console", Release { name: "Console 2.3", platform: "desktop", owner: "Alex", status: InReview }),
        ("sync", Release { name: "Sync 1.1", platform: "mobile", owner: "Sana", status: Blocked }),
        ("billing", Release { name: "Billing 4.0", platform: "web", owner: "Jules", status: InReview }),
    ]
};

pub(super) fn view(b: &mut BuildCx<'_>) -> El {
    let nav = b.navigator(Route::Releases);
    let selected = b.signal(Some("studio"));
    let palette = b.signal(false);
    let toasts = ToastQueue::new(b);
    let command_state = MenuState::new(b, palette, move |r| Menu {
        name: "Release commands".to_owned(),
        items: vec![
            command("workspace.open", "Open selected review", selected_review(r, nav, selected).is_some()),
            command("workspace.back", "Return to releases", nav.can_go_back(r)),
            command("workspace.forward", "Resume review", nav.can_go_forward(r)),
        ],
    });
    b.on_chord("mod+k".parse().expect("command menu shortcut"), move |w| w.set(palette, true));

    vstack()
        .test_id("release-workspace")
        .on_command("workspace.open", move |w| open_review(w, nav, selected))
        .on_command("workspace.back", move |w| {
            nav.pop(w);
        })
        .on_command("workspace.forward", move |w| {
            nav.go(w, 1);
        })
        .size(fraction(1.0))
        .position(Position::Relative)
        .background(ColorToken::Canvas)
        .corner_radius(RadiusToken::ExtraLarge)
        .padding(spacing_steps(4.0))
        .spacing(spacing_steps(3.0))
        .child(
            hstack()
                .wrap(FlexWrap::Wrap)
                .align(octara::Align::Center)
                .distribute(octara::Distribute::Between)
                .spacing(spacing_steps(3.0))
                .child(
                    hstack()
                        .align(octara::Align::Center)
                        .spacing(spacing_steps(3.0))
                        .child(
                            hstack()
                                .size(44.0)
                                .corner_radius(RadiusToken::Large)
                                .background(ColorToken::Accent)
                                .align(octara::Align::Center)
                                .distribute(octara::Distribute::Center)
                                .child(icon(PACKAGE.into()).size(24.0).foreground(ColorToken::OnAccent).decorative()),
                        )
                        .child(
                            vstack()
                                .child(
                                    text("Release desk").semantic_role(SemanticRole::Heading).level(1).font(Font::Title2).font_weight(650),
                                )
                                .child(text("Build reviews and sign-off").font(Font::Subheadline).foreground(ColorToken::LabelSecondary)),
                        ),
                )
                .child(
                    hstack()
                        .align(octara::Align::Center)
                        .spacing(spacing_steps(1.0))
                        .child(
                            icon_button(ARROW_LEFT)
                                .label("Back")
                                .test_id("workspace-back")
                                .disabled(move |r: &mut ReadCx<'_>| !nav.can_go_back(r))
                                .on_tap(move |w| {
                                    nav.pop(w);
                                }),
                        )
                        .child(
                            icon_button(ARROW_RIGHT)
                                .label("Forward")
                                .test_id("workspace-forward")
                                .disabled(move |r: &mut ReadCx<'_>| !nav.can_go_forward(r))
                                .on_tap(move |w| {
                                    nav.go(w, 1);
                                }),
                        )
                        .child(
                            menu(command_state)
                                .test_id("workspace-commands-menu")
                                .trigger(button("Commands").test_id("workspace-commands").build())
                                .build(b),
                        ),
                ),
        )
        .child(vstack().grow(1.0).min_height(0).overflow_y(Overflow::Scroll).child(route_stack(
            nav,
            RouteMount::KeepAlive,
            move |b, route| match *route {
                Route::Releases => releases(b, nav, selected, toasts),
                Route::Review(key) => review(b, key, toasts),
            },
        )))
        .child(toast_viewport(toasts).test_id("workspace-toasts"))
}

fn command(id: &str, label: &str, enabled: bool) -> MenuItem {
    MenuItem::Action { id: id.to_owned(), label: label.to_owned(), enabled, checked: None, shortcut: None }
}

fn selected_review(r: &mut ReadCx<'_>, nav: Navigator<Route>, selected: Signal<Option<&'static str>>) -> Option<Route> {
    match nav.current(r) {
        Route::Releases => r.get(selected).map(Route::Review),
        Route::Review(_) => None,
    }
}

fn open_review(w: &mut WriteCx<'_>, nav: Navigator<Route>, selected: Signal<Option<&'static str>>) {
    if let Some(route) = w.read(|r| selected_review(r, nav, selected)) {
        nav.push(w, route);
    }
}

fn releases(b: &mut BuildCx<'_>, nav: Navigator<Route>, selected: Signal<Option<&'static str>>, toasts: ToastQueue<String>) -> El {
    let category = b.signal(Some("all"));
    let sorted = b.signal(false);
    let filtered = b.derive_list(move |r| {
        let mut releases: Vec<_> = filter_releases(r.get(category)).collect();
        if r.get(sorted) {
            releases.sort_by_key(|(_, release)| release.name);
        }
        releases
    });
    let category_selection = b.binding(
        move |r| r.get(category),
        move |w, next| {
            w.set(category, next);
            let current = w.get(selected);
            if !filter_releases(next).any(|(key, _)| Some(key) == current) {
                w.set(selected, filter_releases(next).next().map(|(key, _)| key));
            }
        },
    );
    let platforms = b.list_from([
        ("all", TreeItem::new("All releases")),
        ("native", TreeItem::new("Native").under("all")),
        ("desktop", TreeItem::new("Desktop").under("native")),
        ("mobile", TreeItem::new("Mobile").under("native")),
        ("web", TreeItem::new("Web").under("all")),
    ]);
    let tree = TreeViewState::new(b, platforms, Control::Uncontrolled(vec!["all", "native"]), SelectionModel::Single(category_selection));
    let releases = list()
        .header(button("Sort by release").test_id("workspace-sort").ghost().on_tap(move |write| {
            write.update(sorted, |sorted| *sorted = !*sorted);
        }))
        .child(each(filtered, move |build, key, item| {
            let key = *key;
            list_item(
                hstack()
                    .spacing(12)
                    .child(
                        text(move |r: &mut ReadCx<'_>| r.try_with(item, |release| release.name).unwrap_or_default())
                            .grow(1.0)
                            .font_weight(600),
                    )
                    .child(
                        text(move |r: &mut ReadCx<'_>| r.try_with(item, |release| release.owner).unwrap_or_default())
                            .foreground(ColorToken::LabelSecondary),
                    )
                    .child(
                        text(move |r: &mut ReadCx<'_>| r.try_with(item, |release| release.status.label()).unwrap_or_default()).style_with(
                            move |r, style| {
                                style.foreground(r.try_with(item, |release| release.status.color()).unwrap_or(ColorToken::LabelSecondary))
                            },
                        ),
                    ),
            )
            .test_id(format!("release-{key}"))
            .selected(bind(move |r| r.get(selected) == Some(key)))
            .on_tap(move |w| w.set(selected, Some(key)))
            .build(build)
        }));
    let title = move |r: &mut ReadCx<'_>| match r.get(category) {
        Some("native") => "Native releases",
        Some("desktop") => "Desktop releases",
        Some("mobile") => "Mobile releases",
        Some("web") => "Web releases",
        _ => "All releases",
    };

    vstack()
        .spacing(spacing_steps(3.0))
        .child(
            vstack()
                .spacing(spacing_steps(3.0))
                .at_breakpoint(Breakpoint::Medium, |p| p.direction(FlexDirection::Row))
                .child(
                    panel()
                        .padding(spacing_steps(3.0))
                        .spacing(spacing_steps(2.0))
                        .at_breakpoint(Breakpoint::Medium, |p| p.width(168.0).shrink(0.0))
                        .child(subheading("Platforms"))
                        .child(tree_view(tree).virtualized(VirtualOptions::default()).height(192.0).label("Release platforms")),
                )
                .child(
                    panel()
                        .padding(spacing_steps(3.0))
                        .spacing(spacing_steps(2.0))
                        .grow(1.0)
                        .min_width(0.0)
                        .child(
                            hstack()
                                .align(octara::Align::Center)
                                .distribute(octara::Distribute::Between)
                                .wrap(FlexWrap::Wrap)
                                .spacing(spacing_steps(2.0))
                                .child(subheading(title).test_id("workspace-filter"))
                                .child(
                                    button("Open review")
                                        .primary()
                                        .test_id("workspace-review")
                                        .on_tap(move |w| open_review(w, nav, selected)),
                                ),
                        )
                        .child(releases.test_id("workspace-releases").label("Releases").height(208.0)),
                ),
        )
        .child(queue::view(b, toasts))
}

fn filter_releases(category: Option<&'static str>) -> impl Iterator<Item = (&'static str, Release)> {
    RELEASES.into_iter().filter(move |(_, release)| match category {
        Some("native") => release.platform != "web",
        Some("all") | None => true,
        Some(platform) => release.platform == platform,
    })
}

fn review(b: &mut BuildCx<'_>, key: &'static str, toasts: ToastQueue<String>) -> El {
    let release = RELEASES.into_iter().find_map(|(id, release)| (id == key).then_some(release)).expect("reviewed release");
    let draft = b.signal(String::new());
    let saved = b.signal(String::new());
    panel()
        .test_id("release-review")
        .padding(spacing_steps(4.0))
        .spacing(spacing_steps(3.0))
        .child(
            hstack()
                .align(octara::Align::Center)
                .distribute(octara::Distribute::Between)
                .spacing(spacing_steps(2.0))
                .child(
                    text(release.name)
                        .test_id("review-release-name")
                        .semantic_role(SemanticRole::Heading)
                        .level(2)
                        .font(Font::Title2)
                        .font_weight(650),
                )
                .child(text(release.status.label()).foreground(release.status.color()).font(Font::Caption)),
        )
        .child(text(format!("Owner · {}", release.owner)).font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
        .child(subheading("Review note").id("review-draft-label"))
        .child(
            text_area(draft.into())
                .test_id("review-draft")
                .placeholder("Findings, blockers, or sign-off…")
                .configure_editor(|editor| editor.labelled_by("review-draft-label"))
                .min_height(112.0),
        )
        .child(
            button("Save note")
                .primary()
                .test_id("review-save-note")
                .disabled(move |r: &mut ReadCx<'_>| r.get(draft).trim() == r.get(saved))
                .on_tap(move |w| {
                    let value = w.get(draft).trim().to_owned();
                    w.set(saved, value);
                    toasts.push(w, format!("Saved note for {}", release.name), ToastOptions::default());
                })
                .build()
                .align_self(AlignItems::Start),
        )
}

fn panel() -> El {
    vstack().background(ColorToken::Surface).corner_radius(RadiusToken::Large).border(1).border_color(ColorToken::Border)
}

fn subheading(title: impl IntoText) -> El {
    text(title).semantic_role(SemanticRole::Heading).level(2).font_weight(600)
}
