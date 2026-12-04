use crate::{App, Input, prelude::*};
use octara_core::model::input::{ContactTarget, EditorEvent};
use octara_core::model::style::Overflow;
use octara_core::runtime::{CommitOutput, HostEngine, ProjectError, ProjectFeedback};
use octara_core::tree::{NodeId, RuntimeOp, ScrollUpdate, Tree, TreeDelta, editor::EditorSession};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

#[derive(Clone)]
pub(super) struct VirtualPlanCount(pub Arc<AtomicUsize>);

pub(super) struct VirtualPlanCountKey;
impl crate::EnvKey for VirtualPlanCountKey {
    type Value = VirtualPlanCount;
}

struct Headless;

#[test]
fn element_builder_fits_in_one_pointer() {
    assert_eq!(size_of::<El>(), size_of::<usize>());
    assert_eq!(size_of::<TextInput>(), size_of::<usize>());
}

#[test]
fn style_patch_value_traits_and_combined_writes() {
    let step = spacing_steps(2.0);
    let patch = StylePatch::default()
        .padding(step)
        .size(10)
        .inset(0)
        .expand()
        .scroll(octara::Axis::Vertical)
        .scroll(octara::Axis::Horizontal)
        .truncate();
    let expected = StylePatch::default()
        .padding(crate::Edges::left(step))
        .padding(crate::Edges::right(step))
        .padding(crate::Edges::top(step))
        .padding(crate::Edges::bottom(step))
        .width(10)
        .height(10)
        .top(0)
        .right(0)
        .bottom(0)
        .left(0)
        .grow(1.0)
        .shrink(1.0)
        .basis(0)
        .min_width(0)
        .min_height(0)
        .overflow_y(Overflow::Scroll)
        .overflow_x(Overflow::Scroll)
        .text_wrap(TextWrap::Truncate);
    assert_eq!(patch, expected);
    assert_eq!(patch.clone(), patch);
    let options = VirtualOptions::<u64, ()>::default();
    assert_eq!((options.estimated_row_height, options.prefetch_viewports, options.park_capacity), (32.0, 0.5, 12));
    assert_eq!(StylePatch::default().border(1), StylePatch::default().border_top(1).border_right(1).border_bottom(1).border_left(1));
    assert_eq!(
        StylePatch::default().border_horizontal(2).border_vertical(3),
        StylePatch::default().border_left(2).border_right(2).border_top(3).border_bottom(3)
    );
    let transform = Transform3D::default().perspective(400.0).rotate_y(20.0);
    assert_eq!(StylePatch::default().transform_3d(transform), StylePatch::default().style(StyleProp::transform_3d(Some(transform))));
}

impl HostEngine for Headless {
    fn project(&mut self, tree: &Tree, delta: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        let updates = delta
            .scroll_dirty
            .iter()
            .filter_map(|node| {
                let (_, offset) = tree.scroll(node)?.requested?;
                Some(RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Resolve { offset, clamped: false } })
            })
            .collect();
        Ok(ProjectFeedback { updates, ..Default::default() })
    }
    fn commit(&mut self, _: &mut octara::tree::Tree, _: octara::WindowViewport, _: std::time::Duration) -> CommitOutput {
        CommitOutput::default()
    }
    fn rollback(&mut self) {}
    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }
    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        Some(LayoutBox { rect: Rect::new(0.0, 0.0, 100.0, 40.0), ..Default::default() })
    }
}

#[derive(Store)]
struct Model<T> {
    title: T,
}

#[ui]
fn titled_row(model: Store<Model<String>>) -> El {
    text(model.title()).test_id("heading")
}

#[test]
fn structure_regions_keep_sibling_order_and_keyed_identity() {
    let mut app = App::new(|_, _| Box::new(Headless));
    let (list, first, title) =
        app.build(|cx| (cx.list::<u64, String>(), cx.signal(true), cx.store(Model { title: "heading".into() }))).unwrap();
    app.update(|w| {
        w.push_row(list, 1, "one".into());
        w.push_row(list, 2, "two".into());
    })
    .unwrap();
    let built = Arc::new(AtomicUsize::new(0));
    let counter = built.clone();
    let id = app
        .open_window(WindowOptions::default(), move |_| {
            vstack()
                .test_id("parent")
                .child(show(move |r| r.get(first), |_| text("first").test_id("first")))
                .child(titled_row(title))
                .child(each(list, move |_, key, item| {
                    counter.fetch_add(1, Relaxed);
                    text(bind(move |r| r.try_get(item).unwrap_or_default())).test_id(key.to_string())
                }))
                .child(show(move |r| !r.get(first), |_| text("last").test_id("last")))
        })
        .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let original = tree.test_ids("1")[0];
    assert_eq!(tree.provenance(tree.test_ids("heading")[0]).unwrap().component.unwrap().name, "titled_row");
    app.update(|w| {
        w.set(first, false);
        w.move_row(list, &1, 1);
        w.update_row(list, &1, |value| value.push('!'));
        w.set(title.title(), "heading!".into());
    })
    .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let parent = tree.test_ids("parent")[0];
    let children: Vec<_> = tree.children(parent).iter().map(|&node| tree.provenance(node).unwrap().test_id.as_deref().unwrap()).collect();
    assert_eq!(children, ["heading", "2", "1", "last"]);
    assert_eq!(tree.test_ids("1")[0], original);
    assert_eq!(&*tree.text(original).unwrap().text, "one!");
    assert_eq!(&*tree.text(tree.test_ids("heading")[0]).unwrap().text, "heading!");
    assert_eq!(built.load(Relaxed), 2);
}

#[test]
fn each_rotates_with_one_attachment_and_keeps_the_moved_editors_ime() {
    let mut app = App::new(|_, _| Box::new(Headless));
    let list = app.build(|cx| cx.list::<usize, ()>()).unwrap();
    app.update(|w| {
        for key in 0..4 {
            w.push_row(list, key, ());
        }
    })
    .unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |_| {
            vstack()
                .test_id("parent")
                .child(each(list, |_, key, _| vstack().test_id(format!("row-{key}")).child(input().test_id(format!("editor-{key}")))))
        })
        .unwrap();
    app.update_window(id, |w| w.focus("editor-0")).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let editor = tree.test_ids("editor-0")[0];
    let active = EditorSession::active(tree).unwrap();
    let session = active.id();
    app.dispatch(
        id,
        Input::Editor(EditorEvent::Edit {
            session,
            expected_rev: active.editor().document_rev(),
            edit: octara::TextEdit::Mark {
                text: "界".into(),
                selection: Some(std::ops::Range { start: 3, end: 0 }),
                replacement: None,
                clauses: Default::default(),
            },
        }),
    )
    .unwrap();

    let tree = app.window(id).unwrap().runtime().tree();
    let parent = tree.test_ids("parent")[0];
    let rows: [_; 4] = tree.children(parent).try_into().unwrap();
    let attachment_revisions = rows.map(|row| tree.node(row).unwrap().semantics_rev);
    app.update(|w| w.move_row(list, &0, 3)).unwrap();

    let tree = app.window(id).unwrap().runtime().tree();
    assert_eq!(tree.children(parent), &[rows[1], rows[2], rows[3], rows[0]]);
    let moved = rows
        .into_iter()
        .zip(attachment_revisions)
        .filter_map(|(row, revision)| (tree.node(row).unwrap().semantics_rev != revision).then_some(row))
        .collect::<Vec<_>>();
    assert_eq!(moved, [rows[0]]);
    assert_eq!(tree.focus(), Some(editor));
    let active = EditorSession::active(tree).unwrap();
    assert_eq!(active.id(), session);
    let composition = active.editor().composition().unwrap();
    assert_eq!(composition.text(), "界");
    assert_eq!(composition.selection(), Some((3, 0)));
}

#[test]
fn virtual_rows_stay_mounted_while_focused_and_reveal_by_key() {
    let mut app = App::new(|_, _| Box::new(Headless));
    let list = app.build(|cx| cx.list::<u64, ()>()).unwrap();
    app.update(|w| {
        for key in 0..100 {
            w.push_row(list, key, ());
        }
    })
    .unwrap();
    let mut options = WindowOptions::default();
    options.viewport.size.height = 40.0;
    let id = app
        .open_window(options, move |_| {
            vstack().height(40).overflow_y(Overflow::Scroll).test_id("rows").child(virtual_each(
                list,
                VirtualOptions { estimated_row_height: 40.0, prefetch_viewports: 0.0, ..Default::default() },
                |_, key, _| hstack().focusable().height(20).test_id(format!("row-{key}")),
            ))
        })
        .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let first = tree.test_ids("row-0")[0];
    assert!(tree.test_ids("row-80").is_empty());
    app.update_window(id, |w| w.focus("row-0")).unwrap();
    app.update_window(id, |w| w.reveal_row("rows", 80_u64)).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    assert_eq!(tree.focus(), Some(first));
    assert_eq!(tree.test_ids("row-0"), &[first]);
    assert!(!tree.test_ids("row-80").is_empty());
    assert!(tree.test_ids("row-40").is_empty());
    app.update_window(id, |w| w.blur()).unwrap();
    assert!(app.window(id).unwrap().runtime().tree().test_ids("row-0").is_empty());
}

#[test]
fn data_prefetch_precedes_offscreen_mounts_by_a_display_frame() {
    let mut app = App::new(|_, _| Box::new(Headless));
    let rows = app.build(|build| build.list_from((0_u64..32).map(|key| (key, ())))).unwrap();
    let keys = Arc::new(Mutex::new(Vec::new()));
    let offered = keys.clone();
    let window = app
        .open_window(WindowOptions::default(), move |_| {
            vstack().height(40).scroll(octara::Axis::Vertical).child(virtual_each(
                rows,
                VirtualOptions {
                    estimated_row_height: 40.0,
                    prefetch_viewports: 1.0,
                    mount_budget: Some(MountBudget::Items(3)),
                    ..Default::default()
                }
                .on_prefetch(move |_, hint| offered.lock().unwrap().extend_from_slice(&hint.keys)),
                |_, key, _| hstack().height(40).test_id(format!("offscreen-{key}")),
            ))
        })
        .unwrap();
    assert!(keys.lock().unwrap().contains(&2));
    let tree = app.window(window).unwrap().runtime().tree();
    assert!(!tree.test_ids("offscreen-0").is_empty());
    assert!(tree.test_ids("offscreen-2").is_empty());
    let tick = app.runtime().frame_interval();
    app.advance_to(tick).unwrap();
    assert!(!app.window(window).unwrap().runtime().tree().test_ids("offscreen-2").is_empty());
}

#[test]
fn steady_virtual_scroll_skips_planning_for_nine_in_ten_frames() {
    use std::time::Duration;

    let mut app = App::new(|_, _| Box::new(Headless));
    let rows = app.build(|b| b.list_from((0..1_000).map(|key| (key, ())))).unwrap();
    let plans = VirtualPlanCount(Arc::new(AtomicUsize::new(0)));
    let id = app
        .open_window(WindowOptions::default(), {
            let plans = plans.clone();
            move |b| {
                b.provide_env::<VirtualPlanCountKey>(plans);
                vstack().height(40).scroll(octara::Axis::Vertical).test_id("steady-port").child(virtual_each(
                    rows,
                    VirtualOptions { estimated_row_height: 40.0, mount_budget: Some(MountBudget::Items(16)), ..Default::default() },
                    |_, _, _| hstack().height(40),
                ))
            }
        })
        .unwrap();
    let port = app.window(id).unwrap().runtime().tree().test_ids("steady-port")[0];
    let interval = Duration::from_nanos(1_000_000_000 / 120);
    app.runtime_mut().set_frame_interval(interval);
    let total = 600;
    let mut skipped = 0;
    let before = plans.0.load(Relaxed);
    for frame in 1..=total {
        let previous = plans.0.load(Relaxed);
        app.advance_to(interval * frame).unwrap();
        app.update_window(id, |w| w.scroll_to(port, Vec2::new(0.0, frame as f32))).unwrap();
        skipped += u32::from(plans.0.load(Relaxed) == previous);
    }
    let calls = plans.0.load(Relaxed) - before;
    assert!(calls > 0, "the scroll must cross deadbands");
    assert!(skipped * 10 >= total * 9, "{skipped}/{total} frames skipped planning ({calls} calls)");
    eprintln!("{skipped}/{total} steady virtual scroll frames skipped planning ({calls} calls)");
}

#[test]
fn retiring_nested_region_keeps_a_surviving_sibling_placement() {
    let mut app = App::new(|_, _| Box::new(Headless));
    let switch = app.build(|cx| cx.signal(false)).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |cx| {
            let outer = cx.memo(move |r| !r.get(switch));
            vstack()
                .child(show(move |r| r.get(outer), move |_| show(move |r| r.get(switch), |_| text("retiring").test_id("retiring"))))
                .child(show(move |r| r.get(switch), |_| text("alive").test_id("alive")))
        })
        .unwrap();
    app.update(|w| w.set(switch, true)).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    assert!(tree.test_ids("retiring").is_empty());
    assert_eq!(tree.test_ids("alive").len(), 1);
}
