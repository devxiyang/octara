//! A small application assembled from the public view and state APIs.

use octara::prelude::*;
use octara_examples::window_options;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Document {
    id: &'static str,
    title: &'static str,
    brief: &'static str,
}

const DOCUMENTS: [Document; 3] = [
    Document { id: "release", title: "Release notes", brief: "Verify the upgrade steps, dependency versions, and known issues." },
    Document {
        id: "navigation",
        title: "Navigation guide",
        brief: "Make sure page entry points are clear and all primary actions are reachable by keyboard.",
    },
    Document {
        id: "handoff",
        title: "Handoff checklist",
        brief: "Make sure the maintainers, run instructions, and open issues are documented.",
    },
];
const NOTE_REQUIRED: &str = "Enter a review note.";
type Decisions = Signal<HashMap<&'static str, String>>;

fn action(label: impl IntoText, press: impl Fn(&mut WriteCx<'_>) + 'static) -> El {
    text(label)
        .semantic_role(SemanticRole::Button)
        .focusable()
        .min_height(36)
        .padding(octara::Edges::horizontal(spacing_steps(3.0)))
        .padding(octara::Edges::vertical(spacing_steps(2.0)))
        .corner_radius(RadiusToken::Medium)
        .border(1)
        .border_color(ColorToken::Border)
        .background(ColorToken::Surface)
        .for_state(State::HOVER, |p| p.background(ColorToken::FillHover))
        .for_state(State::FOCUS_VISIBLE, |p| p.border_color(ColorToken::Focus))
        .on_tap(press)
}

#[ui]
fn approval_form(cx: &mut BuildCx<'_>, id: &'static str, decisions: Decisions) -> El {
    let draft = cx.signal(String::new());
    let attempted = cx.signal(false);
    let invalid = cx.memo(move |r| r.get(attempted) && r.with(draft, |note| note.trim().is_empty()));
    let approve = move |w: &mut WriteCx<'_>| {
        let note = w.with(draft, |note| note.trim().to_owned());
        if note.is_empty() {
            w.set(attempted, true);
            return;
        }
        w.update(decisions, |saved| {
            saved.insert(id, note);
        });
    };
    vstack()
        .spacing(spacing_steps(2.0))
        .child(text("Review note").test_id("review-note-label").font_weight(600))
        .child(
            textarea()
                .test_id("review-note")
                .labelled_by("review-note-label")
                .required(true)
                .invalid(invalid)
                .description(move |r: &mut ReadCx<'_>| if r.get(invalid) { NOTE_REQUIRED.to_owned() } else { String::new() })
                .value(draft)
                .on_input(move |w, text| w.set(draft, text.to_owned()))
                .on_submit(approve)
                .rows(3, 4)
                .width(fraction(1.0))
                .padding(spacing_steps(3.0))
                .background(ColorToken::Canvas)
                .corner_radius(RadiusToken::Medium)
                .border(1)
                .border_color(ColorToken::Border)
                .for_state(State::FOCUS_VISIBLE, |p| p.border_color(ColorToken::Focus)),
        )
        .child(show(move |r| r.get(invalid), |_| text(NOTE_REQUIRED).test_id("review-note-error").semantic_role(SemanticRole::Status)))
        .child(action("Approve", approve).test_id("review-approve").align_self(AlignItems::Start))
}

#[ui]
fn review_detail(cx: &mut BuildCx<'_>, id: &'static str, decisions: Decisions) -> El {
    let Some(document) = DOCUMENTS.iter().find(|document| document.id == id) else {
        return vstack().padding(spacing_steps(4.0)).child(text("No documents in this list.").test_id("review-empty"));
    };
    let approved = cx.memo(move |r| r.with(decisions, |saved| saved.contains_key(id)));
    vstack()
        .spacing(spacing_steps(3.0))
        .padding(spacing_steps(4.0))
        .child(text(document.title).test_id("review-detail-title").font(Font::Title2).font_weight(600))
        .child(text(document.brief).foreground(ColorToken::LabelSecondary))
        .child(show(move |r| !r.get(approved), move |b| approval_form(b, id, decisions)))
        .child(show(
            move |r| r.get(approved),
            move |_| {
                vstack().spacing(spacing_steps(2.0)).child(text("Saved review note").font_weight(600)).child(
                    text(move |r: &mut ReadCx<'_>| r.with(decisions, |saved| saved.get(id).cloned().unwrap_or_default()))
                        .test_id("review-saved-note"),
                )
            },
        ))
}

#[ui]
fn view(cx: &mut BuildCx<'_>) -> El {
    let decisions = cx.signal(HashMap::new());
    let approved = cx.signal(false);
    let selection = cx.signal(None::<&'static str>);
    let visible = cx.memo(move |r| {
        let approved = r.get(approved);
        r.with(decisions, |saved| {
            DOCUMENTS.iter().copied().filter(|doc| saved.contains_key(doc.id) == approved).map(|doc| (doc.id, doc)).collect::<Vec<_>>()
        })
    });
    let active = cx.memo(move |r| {
        let selection = r.get(selection);
        r.with(visible, |rows| selection.filter(|id| rows.iter().any(|(key, _)| key == id)).or_else(|| rows.first().map(|(key, _)| *key)))
    });
    let list = vstack()
        .test_id("review-list")
        .semantic_role(SemanticRole::List)
        .label("Documents")
        .spacing(spacing_steps(2.0))
        .width(fraction(1.0))
        .at_breakpoint(Breakpoint::Medium, |p| p.width(220))
        .children(DOCUMENTS.into_iter().map(|doc| {
            let id = doc.id;
            show(
                move |r| r.with(visible, |rows| rows.iter().any(|(key, _)| *key == id)),
                move |_| {
                    vstack().semantic_role(SemanticRole::Item).child(
                        action(doc.title, move |w| w.set(selection, Some(id)))
                            .test_id(format!("review-item-{id}"))
                            .selected(move |r: &mut ReadCx<'_>| r.get(active) == Some(id))
                            .for_state(State::SELECTED, |p| p.border_color(ColorToken::Accent).font_weight(600)),
                    )
                },
            )
        }));
    vstack()
        .size(fraction(1.0))
        .padding(spacing_steps(5.0))
        .spacing(spacing_steps(4.0))
        .background(ColorToken::Canvas)
        .foreground(ColorToken::Label)
        .overflow_y(Overflow::Scroll)
        .child(text("Document review").test_id("review-heading").semantic_role(SemanticRole::Heading).font(Font::Title2).font_weight(600))
        .child(
            hstack()
                .spacing(spacing_steps(2.0))
                .child(
                    action("Pending", move |w| w.set(approved, false))
                        .test_id("review-pending")
                        .selected(move |r: &mut ReadCx<'_>| !r.get(approved)),
                )
                .child(action("Approved", move |w| w.set(approved, true)).test_id("review-approved").selected(approved))
                .child(
                    text(move |r: &mut ReadCx<'_>| {
                        r.with(decisions, |saved| format!("{} pending · {} approved", DOCUMENTS.len() - saved.len(), saved.len()))
                    })
                    .test_id("review-counts")
                    .font(Font::Subheadline)
                    .foreground(ColorToken::LabelSecondary)
                    .semantic_role(SemanticRole::Status)
                    .align_self(AlignItems::Center),
                ),
        )
        .child(
            vstack().spacing(spacing_steps(4.0)).at_breakpoint(Breakpoint::Medium, |p| p.direction(FlexDirection::Row)).child(list).child(
                vstack()
                    .grow(1.0)
                    .min_width(0)
                    .corner_radius(RadiusToken::Large)
                    .border(1)
                    .border_color(ColorToken::Border)
                    .background(ColorToken::Surface)
                    .child(keyed(move |r| r.get(active).unwrap_or(""), move |b, id| review_detail(b, id, decisions))),
            ),
        )
}

fn main() -> Result<(), octara_host_native::ShellError> {
    octara_examples_desktop::native::run(window_options("Document review", 830.0, 650.0), view)
}
