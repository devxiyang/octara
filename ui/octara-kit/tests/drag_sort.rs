#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::prelude::*;
use octara::{HostReply, Input, InteractionEvent, NodeId, PointerId, PointerKind, WindowRuntime};
use octara_inspect::HeadlessDriver;
use octara_kit::headless::gesture::{Draggable, Droppable, Sortable, drag_ghost};

const POINTER: PointerId = PointerId(1);

struct Fixture {
    driver: HeadlessDriver,
    window: WindowId,
}

impl Fixture {
    fn runtime(&self) -> &WindowRuntime {
        self.driver.app().runtime().window(self.window).unwrap()
    }

    fn node(&self, name: &str) -> NodeId {
        self.runtime().tree().test_ids(name)[0]
    }

    fn hit(&self, x: f32, y: f32) -> Option<NodeId> {
        self.runtime().hit_test(Point::new(x, y)).and_then(|target| target.hit.node())
    }

    fn has(&self, node: NodeId, state: State) -> bool {
        self.runtime().tree().node(node).unwrap().state.contains(state)
    }

    fn send(&mut self, event: InteractionEvent) {
        self.driver.dispatch(self.window, Input::Interaction(event)).unwrap();
    }

    fn down(&mut self, kind: PointerKind, x: f32, y: f32) {
        let pos = Point::new(x, y);
        let target = self.runtime().hit_test(pos).unwrap();
        self.send(InteractionEvent::PointerDown { id: POINTER, kind, target, pos, button: Button::Primary, mods: Modifiers::empty() });
    }

    fn moved(&mut self, x: f32, y: f32) {
        self.send(InteractionEvent::PointerMove { id: POINTER, pos: Point::new(x, y), mods: Modifiers::empty() });
    }

    fn release(&mut self, x: f32, y: f32) {
        let pos = Point::new(x, y);
        let target = self.runtime().hit_test(pos);
        self.send(InteractionEvent::PointerUp { id: POINTER, target, pos, mods: Modifiers::empty() });
    }

    fn key(&mut self, key: Key) {
        self.send(InteractionEvent::Key(KeyEvent::new(key, Modifiers::empty())));
    }

    fn focus(&mut self, node: NodeId) {
        let target = Some(self.runtime().tree().guard(node));
        self.driver.dispatch(self.window, Input::Host(HostReply::FocusChanged { target, visible: true })).unwrap();
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut WriteCx<'_>) -> T) -> T {
        self.driver.app_mut().update(f).unwrap()
    }
}

#[test]
fn pointer_transfer_owns_capture_and_provides_a_caller_ghost() {
    for kind in [PointerKind::Mouse, PointerKind::Touch] {
        let mut driver = HeadlessDriver::default();
        let (drag, visible, drops, preview_value) = driver
            .app_mut()
            .build(|build| {
                (
                    Draggable::new(build, DragPayload::new("task", 42).preview_label("Task")),
                    build.signal(true),
                    build.signal(Vec::new()),
                    build.signal(None),
                )
            })
            .unwrap();
        let window = driver
            .app_mut()
            .open_window(WindowOptions::default(), move |build| {
                let preview = drag.preview(build);
                build.watch(move |read| read.get(preview), move |write, next, _| write.set(preview_value, next.clone()));
                vstack().child((
                    show(move |read| read.get(visible), move |build| drag.attach(build, hstack().test_id("source").width(80).height(40))),
                    Droppable::new(&["task"], DropAxis::Vertical).attach(
                        hstack().test_id("drop").width(80).height(40),
                        move |write, drop| {
                            write.update(drops, |events: &mut Vec<DropEvent>| events.push(drop.clone()));
                        },
                    ),
                    drag_ghost(preview, move |_, preview| {
                        hstack()
                            .test_id("ghost")
                            .absolute()
                            .left(0)
                            .top(0)
                            .width(80)
                            .height(40)
                            .transform_3d(move |read: &mut ReadCx<'_>| {
                                let at = read.get(preview)?.pointer?.position;
                                Some(Transform3D::default().translate(at.x, at.y, 0.0))
                            })
                            .child(hstack().test_id("ghost-child").width(80).height(40).focusable())
                    }),
                ))
            })
            .unwrap();
        let mut f = Fixture { driver, window };
        let source = f.node("source");
        let receiver = f.node("drop");
        f.down(kind, 10.0, 10.0);
        f.moved(13.0, 10.0);
        assert!(!f.has(source, State::DRAGGING));
        assert!(f.update(|write| write.get(preview_value)).is_none());

        f.moved(14.0, 10.0);
        assert!(f.has(source, State::DRAGGING));
        let preview = f.update(|write| write.get(preview_value)).unwrap();
        assert_eq!(preview.source.node(), Some(source));
        assert_eq!(preview.payload.preview_label.as_deref(), Some("Task"));
        assert_eq!(preview.pointer, Some(DragPointer { kind, origin: Point::new(10.0, 10.0), position: Point::new(14.0, 10.0) }));
        let ghost = f.node("ghost");

        f.send(InteractionEvent::PointerMove { id: PointerId(2), pos: Point::new(10.0, 55.0), mods: Modifiers::empty() });
        assert!(!f.has(receiver, State::DROP_HOVER));
        assert_eq!(f.update(|write| write.get(preview_value)), Some(preview));
        f.moved(15.0, 55.0);
        assert!(f.has(receiver, State::DROP_HOVER));
        assert_eq!(f.node("ghost"), ghost);
        assert!(f.runtime().tree().is_inert(f.node("ghost-child")));
        assert_eq!(f.hit(20.0, 56.0), Some(receiver));
        f.release(20.0, 70.0);
        assert!(!f.has(source, State::DRAGGING));
        assert!(!f.has(receiver, State::DROP_HOVER));
        assert!(f.runtime().tree().test_ids("ghost").is_empty());
        assert!(f.update(|write| write.get(preview_value)).is_none());
        let drops_so_far = f.update(|write| write.get(drops));
        assert_eq!(drops_so_far.len(), 1);
        assert_eq!(drops_so_far[0].position, DropPosition::After);
        assert_eq!(*drops_so_far[0].data, 42);

        f.down(kind, 10.0, 10.0);
        f.moved(10.0, 55.0);
        f.send(InteractionEvent::PointerCancel { id: POINTER });
        f.release(10.0, 55.0);
        assert!(!f.has(source, State::DRAGGING));
        assert!(!f.has(receiver, State::DROP_HOVER));
        assert!(f.update(|write| write.get(preview_value)).is_none());

        f.down(kind, 10.0, 10.0);
        f.moved(10.0, 55.0);
        f.update(|write| write.set(visible, false));
        assert!(!f.has(receiver, State::DROP_HOVER));
        assert!(f.runtime().tree().test_ids("ghost").is_empty());
        assert!(f.update(|write| write.get(preview_value)).is_none());
        f.release(10.0, 55.0);
        assert_eq!(f.update(|write| write.get(drops)), drops_so_far);
    }
}

#[test]
fn sortable_keeps_row_identity_and_focus_through_keyboard_and_pointer_reorders() {
    let mut driver = HeadlessDriver::default();
    let (rows, sortable, preview_value) = driver
        .app_mut()
        .build(|build| {
            let rows = build.list_from([("one", 1), ("two", 2), ("three", 3)]);
            (rows, Sortable::new(build, rows, DropAxis::Vertical), build.signal(None))
        })
        .unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let preview = sortable.preview(build);
            build.watch(move |read| read.get(preview), move |write, next, _| write.set(preview_value, next.clone()));
            vstack().child(each(rows, move |build, name, _| sortable.item(build, hstack().test_id(*name).width(80).height(40), name)))
        })
        .unwrap();
    let mut f = Fixture { driver, window };

    let one = f.node("one");
    let two = f.node("two");
    let three = f.node("three");
    f.focus(one);
    f.key(Key::Space);
    f.key(Key::Down);
    assert!(f.has(one, State::DRAGGING));
    assert!(f.has(two, State::DROP_HOVER));
    let preview = f.update(|write| write.get(preview_value)).unwrap();
    assert_eq!(preview.key, "one");
    assert_eq!(preview.drag.pointer, None);
    f.key(Key::Escape);
    assert!(!f.has(one, State::DRAGGING));
    assert!(!f.has(two, State::DROP_HOVER));
    assert_eq!(f.hit(10.0, 10.0), Some(one));

    f.key(Key::Enter);
    f.key(Key::Down);
    f.key(Key::Down);
    f.key(Key::Enter);
    assert_eq!(f.runtime().tree().focus(), Some(one));
    assert_eq!(f.update(|write| write.keys(rows)), ["two", "three", "one"]);
    assert_eq!(f.update(|write| write.get_row(rows, &"one")), Some(1));
    assert_eq!([f.node("one"), f.node("two"), f.node("three")], [one, two, three]);
    assert_ne!(f.runtime().tree().visual(one).layout_animation, Animation::None);
    assert!(f.driver.app().runtime().next_deadline().is_some());
    assert_eq!(f.hit(10.0, 10.0), Some(one));
    f.driver.advance_to(Duration::from_secs(1)).unwrap();
    assert_eq!(f.hit(10.0, 10.0), Some(two));
    assert_eq!(f.hit(10.0, 90.0), Some(one));

    f.down(PointerKind::Mouse, 10.0, 95.0);
    f.moved(10.0, 5.0);
    assert!(f.has(two, State::DROP_HOVER));
    f.release(10.0, 5.0);
    f.driver.advance_to(Duration::from_secs(2)).unwrap();
    assert_eq!(f.update(|write| write.keys(rows)), ["one", "two", "three"]);
    assert_eq!(f.hit(10.0, 10.0), Some(one));
    assert_eq!(f.hit(10.0, 50.0), Some(two));
    assert_eq!(f.hit(10.0, 90.0), Some(three));
}
