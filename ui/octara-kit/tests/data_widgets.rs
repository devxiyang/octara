#![cfg(not(target_arch = "wasm32"))]

use octara::{Input, InteractionEvent, NodeId, PointerId, PointerKind, Tree, WindowRuntime, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::headless::{
    core::collection::SelectionModel,
    core::control::Control,
    data::split_pane::Pane,
    data::split_pane::SplitPaneOptions,
    data::split_pane::SplitPaneState,
    data::split_pane::SplitPaneValue,
    data::tree_view::{TreeItem, TreeViewState},
};

fn virtual_options<K: 'static, T: 'static>() -> VirtualOptions<K, T> {
    VirtualOptions { estimated_row_height: 20.0, prefetch_viewports: 0.0, ..Default::default() }
}

fn runtime(driver: &HeadlessDriver, window: WindowId) -> &WindowRuntime {
    driver.app().window(window).unwrap().runtime()
}

fn tree(driver: &HeadlessDriver, window: WindowId) -> &Tree {
    runtime(driver, window).tree()
}

fn node(driver: &HeadlessDriver, window: WindowId, test_id: &str) -> NodeId {
    let [id] = tree(driver, window).test_ids(test_id) else { panic!("expected one node with test ID {test_id}") };
    *id
}

fn key(driver: &mut HeadlessDriver, window: WindowId, key: Key, modifiers: Modifiers) {
    driver.dispatch(window, Input::Interaction(InteractionEvent::Key(KeyEvent::new(key, modifiers)))).unwrap();
}

fn focus(driver: &mut HeadlessDriver, window: WindowId, test_id: &str) {
    driver.app_mut().update_window(window, |w| w.focus(test_id)).unwrap();
    assert_eq!(tree(driver, window).focus(), Some(node(driver, window, test_id)));
}

fn window_point(driver: &HeadlessDriver, window: WindowId, node: NodeId, offset: Point) -> Point {
    let runtime = runtime(driver, window);
    std::iter::successors(Some(node), |&node| runtime.tree().physical_parent(node))
        .filter_map(|node| runtime.geometry(node))
        .fold(offset, |point, bounds| Point::new(point.x + bounds.rect.x, point.y + bounds.rect.y))
}

fn pointer_drag(driver: &mut HeadlessDriver, window: WindowId, from: Point, to: Point, cancel: bool) {
    let id = PointerId(1);
    let mods = Modifiers::empty();
    let target = runtime(driver, window).hit_test(from).expect("start hits test element");
    driver
        .dispatch(
            window,
            Input::Interaction(InteractionEvent::PointerDown {
                id,
                kind: PointerKind::Mouse,
                target,
                pos: from,
                button: Button::Primary,
                mods,
            }),
        )
        .unwrap();
    driver.dispatch(window, Input::Interaction(InteractionEvent::PointerMove { id, pos: to, mods })).unwrap();
    let end = if cancel {
        InteractionEvent::PointerCancel { id }
    } else {
        let target = runtime(driver, window).hit_test(to);
        InteractionEvent::PointerUp { id, target, pos: to, mods }
    };
    driver.dispatch(window, Input::Interaction(end)).unwrap();
}

#[test]
fn tree_projects_reactive_children_and_keeps_focus_by_key() {
    let mut driver = HeadlessDriver::default();
    let (source, expanded, selected, state) = driver
        .app_mut()
        .build(|b| {
            let source = b.list_from([
                (11, TreeItem { disabled: true, ..TreeItem::new("Duplicate").under(10) }),
                (10, TreeItem::new("Parent")),
                (12, TreeItem::new("Duplicate").under(10)),
                (20, TreeItem::new("Sibling")),
                (99, TreeItem::new("Orphan").under(100)),
            ]);
            let expanded = b.signal(Vec::new());
            let selected = b.signal(None);
            let state = TreeViewState::new(b, source, expanded, SelectionModel::Single(selected.into()));
            (source, expanded, selected, state)
        })
        .unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |_| {
            state.root(vstack().test_id("tree")).child(state.rows(|_, key, _| hstack().height(20).test_id(format!("item-{key}"))))
        })
        .unwrap();

    let root = node(&driver, window, "tree");
    let parent = node(&driver, window, "item-10");
    assert_eq!(tree(&driver, window).semantics(root).unwrap().role, Some(SemanticRole::Tree));
    assert_eq!(tree(&driver, window).semantics(root).unwrap().group_current, Some(parent));
    assert_eq!(tree(&driver, window).semantics(parent).unwrap().expanded, Some(false));
    assert!(tree(&driver, window).test_ids("item-12").is_empty());
    assert!(tree(&driver, window).test_ids("item-99").is_empty());

    key(&mut driver, window, Key::Tab, Modifiers::empty());
    key(&mut driver, window, Key::Right, Modifiers::empty());
    assert_eq!(tree(&driver, window).focus(), Some(parent));
    assert_eq!(driver.app_mut().update(|w| w.get(expanded)).unwrap(), [10]);
    assert_eq!(tree(&driver, window).semantics(parent).unwrap().expanded, Some(true));
    key(&mut driver, window, Key::Right, Modifiers::empty());
    let child = node(&driver, window, "item-12");
    assert_eq!(tree(&driver, window).focus(), Some(child));
    assert_eq!(tree(&driver, window).semantics(root).unwrap().group_current, Some(child));
    let semantics = tree(&driver, window).semantics(child).unwrap();
    assert_eq!(semantics.role, Some(SemanticRole::Item));
    assert_eq!(semantics.expanded, None);
    assert_eq!(semantics.level, Some(2));
    assert_eq!(driver.app_mut().update(|w| w.get(selected)).unwrap(), None);

    key(&mut driver, window, Key::Space, Modifiers::empty());
    assert_eq!(driver.app_mut().update(|w| w.get(selected)).unwrap(), Some(12));
    assert_eq!(tree(&driver, window).semantics(child).unwrap().selected, Some(true));

    driver
        .app_mut()
        .update(|w| {
            w.move_row(source, &12, 0);
            w.update_row(source, &12, |row| row.label = "Renamed".into());
        })
        .unwrap();
    assert_eq!(node(&driver, window, "item-12"), child);
    assert_eq!(tree(&driver, window).focus(), Some(child));
    assert_eq!(tree(&driver, window).semantics(child).unwrap().label.as_deref(), Some("Renamed"));

    key(&mut driver, window, Key::Left, Modifiers::empty());
    assert_eq!(tree(&driver, window).focus(), Some(parent));
    key(&mut driver, window, Key::Left, Modifiers::empty());
    assert!(tree(&driver, window).test_ids("item-12").is_empty());
    assert_eq!(driver.app_mut().update(|w| w.keys(state.visible_rows())).unwrap(), [10, 20]);
    driver.app_mut().update(|w| w.remove_row(source, &10)).unwrap();
    let sibling = node(&driver, window, "item-20");
    assert_eq!(tree(&driver, window).semantics(root).unwrap().group_current, Some(sibling));
}

#[test]
fn virtual_tree_moves_real_focus_to_missing_rows_and_toggles_multi_selection() {
    let mut driver = HeadlessDriver::default();
    let (state, selected) = driver
        .app_mut()
        .build(|b| {
            let items = b.list_from((0..100).map(|key| (key, TreeItem::new(format!("Item {key:03}")))));
            let selected = b.signal(Vec::new());
            let state = TreeViewState::new(b, items, Control::Uncontrolled(Vec::new()), SelectionModel::Multiple(selected.into()));
            (state, selected)
        })
        .unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |_| {
            state
                .root(vstack().height(60).overflow_y(Overflow::Scroll))
                .child(state.virtual_rows(virtual_options(), |_, key, _| hstack().height(20).test_id(format!("item-{key}"))))
        })
        .unwrap();

    assert!(tree(&driver, window).test_ids("item-99").is_empty());
    key(&mut driver, window, Key::Tab, Modifiers::empty());
    assert_eq!(tree(&driver, window).focus(), Some(node(&driver, window, "item-0")));
    key(&mut driver, window, Key::Space, Modifiers::empty());
    key(&mut driver, window, Key::End, Modifiers::empty());
    assert_eq!(tree(&driver, window).focus(), Some(node(&driver, window, "item-99")));
    assert!(tree(&driver, window).test_ids("item-45").is_empty());
    key(&mut driver, window, Key::Enter, Modifiers::empty());
    assert_eq!(driver.app_mut().update(|w| w.get(selected)).unwrap(), [0, 99]);
    key(&mut driver, window, Key::Home, Modifiers::empty());
    assert_eq!(tree(&driver, window).focus(), Some(node(&driver, window, "item-0")));
    key(&mut driver, window, Key::Space, Modifiers::empty());
    assert_eq!(driver.app_mut().update(|w| w.get(selected)).unwrap(), [99]);
}

#[test]
fn vertical_split_drag_cancel_and_collapse_preserve_the_primary_extent() {
    let mut driver = HeadlessDriver::default();
    let state = driver
        .app_mut()
        .build(|b| {
            SplitPaneState::new(
                b,
                Control::Uncontrolled(SplitPaneValue::new(100.0)),
                SplitPaneOptions { axis: Orientation::Vertical, min_primary: 60.0, min_secondary: 60.0, max_primary: 300.0 },
            )
        })
        .unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |_| {
            state
                .root(vstack().size(300.0))
                .child(state.pane(hstack().shrink(0.0).style_with(move |r, s| s.height(state.primary_size(r))), Pane::Primary))
                .child(state.divider(hstack().width(fraction(1.0)).height(20.0).test_id("divider")))
                .child(state.pane(hstack().grow(1.0).test_id("secondary"), Pane::Secondary))
        })
        .unwrap();
    let divider = node(&driver, window, "divider");
    assert_eq!(tree(&driver, window).semantics(divider).unwrap().orientation, Some(Orientation::Horizontal));
    let from = window_point(&driver, window, divider, Point::new(5.0, 5.0));
    let to = Point::new(from.x + 5.0, from.y + 24.0);
    let read = |driver: &mut HeadlessDriver| driver.app_mut().update(|w| w.get(state.value())).unwrap();
    pointer_drag(&mut driver, window, from, to, true);
    assert_eq!(read(&mut driver), SplitPaneValue::new(100.0));
    pointer_drag(&mut driver, window, from, to, false);
    assert_eq!(read(&mut driver), SplitPaneValue::new(124.0));
    focus(&mut driver, window, "divider");
    key(&mut driver, window, Key::Down, Modifiers::SHIFT);
    assert_eq!(read(&mut driver), SplitPaneValue::new(164.0));
    key(&mut driver, window, Key::Enter, Modifiers::SHIFT);
    assert_eq!(read(&mut driver).collapsed, Some(Pane::Secondary));
    let secondary = node(&driver, window, "secondary");
    assert!(!tree(&driver, window).is_shown(secondary));
    key(&mut driver, window, Key::Enter, Modifiers::SHIFT);
    assert_eq!(read(&mut driver), SplitPaneValue::new(164.0));
    assert!(tree(&driver, window).is_shown(secondary));
    let click = window_point(&driver, window, divider, Point::new(5.0, 5.0));
    for _ in 0..2 {
        pointer_drag(&mut driver, window, click, click, false);
    }
    assert_eq!(read(&mut driver), SplitPaneValue::new(100.0));
}
