#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::{
    ContactTarget, CycleReceipt, HostReply, Input, InteractionEvent, NodeId, PointerId, PointerKind, TargetGuard, Tree, WindowRuntime,
    prelude::*,
};
use octara_inspect::{AgentAction, AgentCommand, AgentRequest, HeadlessDriver, protocol::Delivery};
use octara_kit::headless::{
    core::close::close_button,
    core::collection::Choice,
    core::control::Control,
    overlay::dialog::DialogState,
    overlay::menu::{ContextMenuState, MenuSection, MenuState},
    overlay::popover::{PopoverGroup, PopoverState},
    overlay::sheet::SheetEdge,
    overlay::sheet::SheetState,
};

struct Mounted {
    driver: HeadlessDriver,
    id: WindowId,
}

impl Mounted {
    fn new<V: IntoView>(mut driver: HeadlessDriver, view: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Self {
        let viewport =
            WindowViewport { size: Size::new(340.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
        let id = driver.app_mut().open_window(WindowOptions { viewport, ..Default::default() }, view).unwrap();
        Self { driver, id }
    }

    fn window(&self) -> &WindowRuntime {
        self.driver.app().runtime().window(self.id).unwrap()
    }

    fn tree(&self) -> &Tree {
        self.window().tree()
    }

    fn node(&self, name: &str) -> NodeId {
        let [node] = self.tree().test_ids(name) else { panic!("expected one node named {name}") };
        *node
    }

    fn guard(&self, name: &str) -> TargetGuard {
        self.tree().guard(self.node(name))
    }

    fn focus_is(&self, name: &str) {
        assert_eq!(self.tree().focus(), Some(self.node(name)), "expected focus on {name}");
    }

    fn send(&mut self, input: Input) -> CycleReceipt {
        self.driver.dispatch(self.id, input).unwrap()
    }

    fn activate(&mut self, name: &str) {
        let target = self.guard(name);
        assert!(self.send(Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate })).handled);
    }

    fn focus(&mut self, name: &str) {
        let target = Some(self.guard(name));
        assert!(self.send(Input::Host(HostReply::FocusChanged { target, visible: true })).handled);
    }

    fn context_menu(&mut self, name: &str) {
        let target = self.guard(name);
        assert!(self.send(Input::Host(HostReply::ContextMenuRequested { target })).handled);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        assert!(self.send(Input::Interaction(InteractionEvent::Key(KeyEvent::new(key, modifiers)))).handled);
    }

    fn click(&mut self, pos: Point, button: Button) {
        let target = self.window().hit_test(pos).expect("hit target");
        let id = PointerId(1);
        let down = InteractionEvent::PointerDown { id, kind: PointerKind::Mouse, target, pos, button, mods: Modifiers::empty() };
        assert!(self.send(Input::Interaction(down)).delivered);
        let up = InteractionEvent::PointerUp { id, target: self.window().hit_test(pos), pos, mods: Modifiers::empty() };
        assert!(self.send(Input::Interaction(up)).delivered);
    }

    fn rect(&self, name: &str) -> Rect {
        self.window().geometry(self.node(name)).unwrap().rect
    }
}

#[test]
fn bottom_sheet_hands_drag_position_and_velocity_to_the_compositor() {
    let mut driver = HeadlessDriver::default();
    let open = driver.app_mut().build(|build| build.signal(true)).unwrap();
    let mut mounted = Mounted::new(driver, move |build| {
        let sheet = SheetState::new(build, open, SheetEdge::Bottom, 120.0);
        sheet.root(hstack(), move |_| {
            vstack()
                .position(Position::Absolute)
                .inset(0)
                .size(fraction(1.0))
                .child(sheet.backdrop(hstack().position(Position::Absolute).inset(0).size(fraction(1.0)).test_id("scrim")))
                .child(
                    sheet.panel(
                        vstack()
                            .position(Position::Absolute)
                            .bottom(0)
                            .left(0)
                            .width(200)
                            .height(120)
                            .test_id("sheet")
                            .background(rgb(0x113355))
                            .child(sheet.drag_handle(hstack().width(200).height(30).test_id("handle")))
                            .child(text("Action").focusable().autofocus().test_id("action")),
                    ),
                )
        })
    });
    mounted.focus_is("action");
    let id = PointerId(11);
    let mods = Modifiers::empty();
    let start = point(30.0, 130.0);
    let target = mounted.window().hit_test(start).unwrap();
    assert_eq!(target.hit.node(), Some(mounted.node("handle")));
    mounted.send(Input::Interaction(InteractionEvent::PointerDown {
        id,
        kind: PointerKind::Touch,
        target,
        pos: start,
        button: Button::Primary,
        mods,
    }));
    mounted.driver.advance_to(Duration::from_millis(12)).unwrap();
    let pos = point(30.0, 154.0);
    mounted.send(Input::Interaction(InteractionEvent::PointerMove { id, pos, mods }));
    let panel = mounted.node("sheet");
    let track = mounted.tree().visual(mounted.node("sheet")).translation.unwrap();
    assert_eq!(track.offset(0.012), Vec2::new(0.0, 24.0));
    assert_eq!(mounted.window().hit_test(start).unwrap().hit.node(), Some(mounted.node("scrim")));
    assert_eq!(mounted.window().hit_test(pos).unwrap().hit.node(), Some(mounted.node("handle")));
    mounted.driver.advance_to(Duration::from_millis(15)).unwrap();
    mounted.send(Input::Interaction(InteractionEvent::PointerUp { id, target: mounted.window().hit_test(pos), pos, mods }));
    assert!(!mounted.driver.app_mut().update(|write| write.get(open)).unwrap());
    assert!(mounted.tree().pending_exit(panel).is_some());
    assert!(mounted.tree().test_ids("sheet").is_empty());
    let y_at = |mounted: &mut Mounted| {
        mounted
            .driver
            .with_sampled_frame(mounted.id, |sample| {
                sample.observe().unwrap().draws_for(panel).next().expect("retiring sheet stays painted").transform[5]
            })
            .unwrap()
    };
    assert_eq!(y_at(&mut mounted), 144.0);
    mounted.driver.advance_to(Duration::from_millis(40)).unwrap();
    assert!(y_at(&mut mounted) > 144.0);
    mounted.driver.advance_to(Duration::from_secs(1)).unwrap();
    assert!(mounted.tree().test_ids("sheet").is_empty());
}

#[test]
fn drawer_rebounds_cancels_exit_on_reopen_and_restores_focus() {
    let mut driver = HeadlessDriver::default();
    let open = driver.app_mut().build(|build| build.signal(false)).unwrap();
    let mut mounted = Mounted::new(driver, move |build| {
        let drawer = SheetState::new(build, open, SheetEdge::Leading, 160.0).dismiss_on_outside_press(false);
        drawer.root(
            text("Open")
                .width(100)
                .height(30)
                .test_id("open-drawer")
                .focusable()
                .semantic_role(SemanticRole::Button)
                .on_tap(move |write| drawer.set_open(write, true)),
            move |_| {
                vstack()
                    .position(Position::Absolute)
                    .inset(0)
                    .size(fraction(1.0))
                    .child(drawer.backdrop(hstack().position(Position::Absolute).inset(0).size(fraction(1.0))))
                    .child(
                        drawer.panel(
                            vstack()
                                .width(160)
                                .height(240)
                                .test_id("drawer")
                                .background(rgb(0x113355))
                                .child(drawer.drag_handle(hstack().width(160).height(32).test_id("handle")))
                                .child(text("First").focusable().autofocus().test_id("first"))
                                .child(text("Last").focusable().test_id("last")),
                        ),
                    )
            },
        )
    });
    mounted.focus("open-drawer");
    mounted.activate("open-drawer");
    mounted.focus_is("first");
    mounted.key(Key::Tab, Modifiers::SHIFT);
    mounted.focus_is("last");
    mounted.key(Key::Tab, Modifiers::empty());
    mounted.focus_is("first");
    mounted.driver.advance_to(Duration::from_millis(800)).unwrap();
    let id = PointerId(12);
    let mods = Modifiers::empty();
    let start = point(100.0, 14.0);
    let target = mounted.window().hit_test(start).unwrap();
    mounted.send(Input::Interaction(InteractionEvent::PointerDown {
        id,
        kind: PointerKind::Mouse,
        target,
        pos: start,
        button: Button::Primary,
        mods,
    }));
    mounted.driver.advance_to(Duration::from_millis(850)).unwrap();
    let pos = point(82.0, 14.0);
    mounted.send(Input::Interaction(InteractionEvent::PointerMove { id, pos, mods }));
    let track = mounted.tree().visual(mounted.node("drawer")).translation.unwrap();
    assert_eq!(track.offset(0.85), Vec2::new(-18.0, 0.0));
    mounted.send(Input::Interaction(InteractionEvent::PointerCancel { id }));
    let track = mounted.tree().visual(mounted.node("drawer")).translation.unwrap();
    assert_eq!(track.offset(0.85), Vec2::new(-18.0, 0.0));
    assert_eq!(track.distance.target(), 0.0);
    mounted.driver.advance_to(Duration::from_secs(1)).unwrap();
    mounted.click(point(300.0, 150.0), Button::Primary);
    assert!(mounted.driver.app_mut().update(|write| write.get(open)).unwrap());

    let old_drawer = mounted.node("drawer");
    mounted.key(Key::Escape, mods);
    assert!(mounted.tree().pending_exit(old_drawer).is_some());
    mounted.focus_is("open-drawer");
    mounted.driver.advance_to(Duration::from_millis(1060)).unwrap();
    mounted.driver.app_mut().update(|write| write.set(open, true)).unwrap();
    mounted.driver.advance_to(Duration::from_secs(2)).unwrap();
    assert_ne!(mounted.node("drawer"), old_drawer);
    assert!(mounted.tree().node(old_drawer).is_none());
    mounted.key(Key::Escape, mods);
    mounted.driver.advance_to(Duration::from_secs(3)).unwrap();
    assert!(mounted.tree().test_ids("drawer").is_empty());
    mounted.focus_is("open-drawer");
}

#[test]
fn nested_popover_escape_outside_press_and_logical_scope() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |build| {
        let dialog = DialogState::new(build, Control::Uncontrolled(false));
        dialog.root(
            text("Open dialog")
                .test_id("opener")
                .semantic_role(SemanticRole::Button)
                .focusable()
                .on_tap(move |write| dialog.set_open(write, true)),
            move |build| {
                let group = PopoverGroup::new();
                let popover = PopoverState::new(build, Control::Uncontrolled(false))
                    .in_group(group)
                    .focus_trap(FocusTrapFeatures::INITIAL_FOCUS | FocusTrapFeatures::RESTORE_FOCUS | FocusTrapFeatures::FOCUS_LOCK);
                let sibling = PopoverState::new(build, Control::Uncontrolled(false)).in_group(group);
                let trigger = popover.button(text("Open popover").width(100).height(32).test_id("trigger").autofocus());
                dialog.panel(
                    vstack()
                        .test_id("dialog")
                        .position(Position::Absolute)
                        .left(20)
                        .top(20)
                        .width(130)
                        .child(dialog.title(text("Dialog title").test_id("title")))
                        .child(dialog.description(text("Dialog description").test_id("description")))
                        .child(popover.overlay(trigger, Placement::RIGHT, None, move |_build| {
                            popover.panel(
                                vstack()
                                    .width(100)
                                    .test_id("popover")
                                    .child(text("Inside").height(32).test_id("inside").focusable().autofocus())
                                    .child(text("Portal owner").height(32).overlay_part(
                                        Placement::RIGHT,
                                        |_| true,
                                        |_| close_button(text("Nested portal").width(80).height(30).test_id("nested")),
                                    )),
                            )
                        }))
                        .child(sibling.button(text("Sibling trigger").width(100).height(32).test_id("sibling")))
                        .child(text("Other control").width(100).height(32).test_id("external").focusable().on_tap(|_| {})),
                )
            },
        )
    });
    mounted.focus("opener");
    mounted.activate("opener");
    mounted.focus_is("trigger");
    assert_eq!(mounted.tree().front_modal(), Some(mounted.node("dialog")));
    assert_eq!(mounted.tree().overlay(mounted.node("dialog")).unwrap().mount.unwrap().owner, mounted.node("opener"));

    mounted.activate("trigger");
    mounted.focus_is("inside");
    let panel = mounted.node("popover");
    assert_eq!(mounted.tree().overlay(panel).unwrap().mount.unwrap().owner, mounted.node("trigger"));
    assert!(mounted.tree().is_in_interaction_scope(mounted.node("nested"), panel));
    assert!(mounted.tree().is_in_interaction_scope(mounted.node("sibling"), panel));
    mounted.focus("nested");
    mounted.focus_is("nested");
    mounted.focus("sibling");
    assert!(mounted.tree().is_shown(panel));
    mounted.focus_is("sibling");

    mounted.focus("inside");
    mounted.key(Key::Escape, Modifiers::empty());
    assert!(mounted.tree().test_ids("popover").is_empty());
    assert_eq!(mounted.tree().front_modal(), Some(mounted.node("dialog")));
    mounted.focus_is("trigger");

    mounted.activate("trigger");
    mounted.focus_is("inside");
    let external = mounted.rect("external");
    let panel = mounted.rect("dialog");
    let pos = point(panel.x + external.x + 10.0, panel.y + external.y + 10.0);
    assert_eq!(mounted.window().hit_test(pos).unwrap().hit.node(), Some(mounted.node("external")));
    mounted.click(pos, Button::Primary);
    assert!(mounted.tree().test_ids("popover").is_empty());
    assert_eq!(mounted.tree().front_modal(), Some(mounted.node("dialog")));
    mounted.focus_is("external");

    mounted.focus("trigger");
    mounted.activate("trigger");
    mounted.focus("nested");
    mounted.activate("nested");
    assert!(mounted.tree().test_ids("popover").is_empty());
    mounted.focus_is("trigger");

    mounted.key(Key::Escape, Modifiers::empty());
    assert!(mounted.tree().test_ids("dialog").is_empty());
    mounted.focus_is("opener");
}

#[test]
fn reopening_an_exiting_popover_rejects_old_input_targets_and_completion() {
    let mut driver = HeadlessDriver::default();
    let (open, presses) = driver.app_mut().build(|build| (build.signal(false), build.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |build| {
        let popover = PopoverState::new(build, open).focus_trap(FocusTrapFeatures::INITIAL_FOCUS | FocusTrapFeatures::RESTORE_FOCUS);
        popover.overlay(popover.button(text("Open").width(100).height(30).test_id("opener")), Placement::BELOW, None, move |_| {
            popover.panel(
                vstack()
                    .width(120)
                    .test_id("panel")
                    .style(StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                        Transition::fade().insert,
                        TransitionPhase::new(Animation::EaseInOut(0.5), 1.0, TransitionOffset::None),
                    ))))
                    .background(rgb(0x123456))
                    .child(text("Action").height(30).test_id("action").focusable().on_tap(move |write| write.update(presses, |n| *n += 1))),
            )
        })
    });
    mounted.focus("opener");
    mounted.activate("opener");
    mounted.focus_is("action");
    let old = mounted.guard("action");
    let old_panel = mounted.node("panel");
    mounted.driver.advance_to(Duration::from_millis(200)).unwrap();
    mounted.driver.app_mut().update(|write| write.set(open, false)).unwrap();
    let ticket = mounted.tree().pending_exit(old_panel).expect("panel is still fading");
    assert!(mounted.tree().node(old.node().unwrap()).is_some());
    mounted.focus_is("opener");

    let stale = mounted.driver.execute(AgentRequest::new(
        Some(mounted.id),
        AgentCommand::Act { target: old, action: AgentAction::Semantic { action: SemanticAction::Activate } },
    ));
    assert_eq!(stale.code.as_deref(), Some("STALE_TARGET"));
    assert_eq!(stale.delivery, Delivery::Refused);
    let down = InteractionEvent::PointerDown {
        id: PointerId(1),
        kind: PointerKind::Mouse,
        target: ContactTarget { hit: old, action: Some(old) },
        pos: point(20.0, 50.0),
        button: Button::Primary,
        mods: Modifiers::empty(),
    };
    assert!(!mounted.send(Input::Interaction(down)).delivered);

    mounted.driver.app_mut().update(|write| write.set(open, true)).unwrap();
    let replacement = mounted.guard("action");
    assert_ne!(old, replacement);
    assert!(!mounted.send(Input::Host(HostReply::ExitFinished(ticket))).delivered);
    mounted.driver.advance_to(Duration::from_secs(1)).unwrap();
    mounted.focus_is("action");
    assert_eq!(mounted.guard("action"), replacement);
    assert!(mounted.tree().node(old_panel).is_none());
    mounted.activate("action");
    assert_eq!(mounted.driver.app_mut().update(|write| write.get(presses)).unwrap(), 1);
}

#[test]
fn context_menu_uses_pointer_position_and_keyboard_owner_geometry() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |build| {
        let rows = build.list_from([("customize", Choice::new("Customize"))]);
        let menu = MenuState::new(build, Control::Uncontrolled(false), rows);
        let context = ContextMenuState::new(build, menu);
        context.trigger(text("Canvas").width(200).height(90).test_id("source"), Placement::BELOW.gap(0.0), None, move |_| {
            let action = menu.item(text("Customize").height(30).test_id("action"), &"customize");
            menu.items(vstack().width(100).test_id("menu").child(action))
        })
    });
    mounted.focus("source");
    let cursor = point(105.0, 40.0);
    mounted.click(cursor, Button::Secondary);
    mounted.focus_is("action");
    let pointer_panel = mounted.rect("menu");
    assert_eq!((pointer_panel.x, pointer_panel.y), (cursor.x, cursor.y));
    let cursor = point(140.0, 20.0);
    mounted.click(cursor, Button::Secondary);
    let moved_panel = mounted.rect("menu");
    assert_eq!((moved_panel.x, moved_panel.y), (cursor.x, cursor.y));
    mounted.key(Key::Escape, Modifiers::empty());
    mounted.focus_is("source");

    for (key, modifiers) in [(Key::F(10), Modifiers::SHIFT), (Key::Menu, Modifiers::empty())] {
        mounted.key(key, modifiers);
        mounted.focus_is("action");
        assert_eq!(mounted.rect("menu").y, mounted.rect("source").bottom());
        mounted.key(Key::Escape, Modifiers::empty());
        mounted.focus_is("source");
    }
    mounted.context_menu("source");
    mounted.focus_is("action");
    assert_eq!(mounted.rect("menu").y, mounted.rect("source").bottom());
}

#[test]
fn menu_keyboard_navigation_and_submenu_restore_focus() {
    let mut driver = HeadlessDriver::default();
    let checked = driver.app_mut().build(|build| build.signal(Checked::Mixed)).unwrap();
    let mut mounted = Mounted::new(driver, move |build| {
        let rows = build.list_from([
            ("check", Choice::new("Check")),
            ("disabled", Choice::new("Disabled").disabled(true)),
            ("mounted-disabled", Choice::new("More disabled")),
            ("more", Choice::new("More")),
            ("radio", Choice::new("Radio")),
            ("last-disabled", Choice::new("Last disabled")),
        ]);
        let menu = MenuState::new(build, Control::Uncontrolled(false), rows);
        menu.overlay(menu.button(text("Menu").width(100).height(30).test_id("button")), Placement::BELOW, None, move |build| {
            let nested = build.list_from([("action", Choice::new("Action"))]);
            let child = MenuState::new(build, Control::Uncontrolled(false), nested);
            let section = MenuSection::new();
            let selected = build.signal(None);
            menu.items(
                vstack().width(120).test_id("menu").child(
                    menu.section(
                        vstack()
                            .child(menu.heading(text("Choices"), section))
                            .child(menu.checkbox_item(text("Check").height(25).test_id("check"), &"check", checked))
                            .child(menu.item(text("Disabled").height(25).test_id("disabled"), &"disabled"))
                            .child(menu.item(text("More Disabled").height(25).disabled(true), &"mounted-disabled"))
                            .child(menu.separator(hstack().height(1)))
                            .child(menu.submenu(text("More").height(25).test_id("more"), &"more", child, |_, child| {
                                let action = child.item(text("Action").height(25).test_id("action"), &"action");
                                child.items(vstack().width(100).test_id("submenu").child(action))
                            }))
                            .child(menu.radio_item(text("Radio").height(25).test_id("radio"), &"radio", selected))
                            .child(menu.item(text("Last Disabled").height(25).disabled(true), &"last-disabled")),
                        section,
                    ),
                ),
            )
        })
    });
    mounted.focus("button");
    mounted.key(Key::Up, Modifiers::empty());
    mounted.focus_is("radio");
    mounted.key(Key::Home, Modifiers::empty());
    mounted.focus_is("check");
    mounted.key(Key::Down, Modifiers::empty());
    mounted.focus_is("more");
    mounted.key(Key::Right, Modifiers::empty());
    mounted.focus_is("action");
    mounted.key(Key::Left, Modifiers::empty());
    mounted.focus_is("more");
    assert!(mounted.tree().test_ids("submenu").is_empty());
    mounted.key(Key::Enter, Modifiers::empty());
    mounted.focus_is("action");
    mounted.key(Key::Enter, Modifiers::empty());
    mounted.focus_is("button");
    assert!(mounted.tree().test_ids("menu").is_empty());

    mounted.key(Key::Down, Modifiers::empty());
    mounted.focus_is("check");
    mounted.key(Key::Char('m'), Modifiers::empty());
    mounted.focus_is("more");
    mounted.key(Key::Home, Modifiers::empty());
    mounted.key(Key::Char('r'), Modifiers::empty());
    mounted.focus_is("radio");
    mounted.key(Key::Char('c'), Modifiers::empty());
    mounted.key(Key::Home, Modifiers::empty());
    mounted.key(Key::Enter, Modifiers::empty());
    mounted.focus_is("button");
    assert_eq!(mounted.driver.app_mut().update(|write| write.get(checked)).unwrap(), Checked::Checked);
}

#[test]
fn submenu_dismissal_clears_open_bindings_and_blocks_vetoed_reopen() {
    let mut driver = HeadlessDriver::default();
    let (root_open, child_open, leaf_open, veto, leaf_binding) = driver
        .app_mut()
        .build(|build| {
            let root = build.signal(false);
            let child = build.signal(false);
            let leaf = build.signal(false);
            let veto = build.signal(false);
            let leaf_binding = build.binding(
                move |read| read.get(leaf),
                move |write, open| {
                    if open || !write.get(veto) {
                        write.set(leaf, open);
                    }
                },
            );
            (root, child, leaf, veto, leaf_binding)
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |build| {
        let rows = build.list_from([("child", Choice::new("Child"))]);
        let menu = MenuState::new(build, root_open, rows);
        let child_rows = build.list_from([("leaf", Choice::new("Leaf"))]);
        let child = MenuState::new(build, child_open, child_rows);
        menu.overlay(menu.button(text("Menu").width(100).height(30).test_id("root-button")), Placement::BELOW, None, move |build| {
            let leaf_rows = build.list_from([("action", Choice::new("Action"))]);
            let leaf = MenuState::new(build, leaf_binding, leaf_rows);
            menu.items(vstack().width(90).test_id("root-menu").child(menu.submenu(
                text("Child").height(25).test_id("child-trigger"),
                &"child",
                child,
                move |_, child| {
                    child.items(vstack().width(90).test_id("child-menu").child(child.submenu(
                        text("Leaf").height(25).test_id("leaf-trigger"),
                        &"leaf",
                        leaf,
                        move |_, leaf| {
                            leaf.items(
                                vstack()
                                    .width(90)
                                    .test_id("leaf-menu")
                                    .child(leaf.item(text("Action").height(25).test_id("leaf-action"), &"action")),
                            )
                        },
                    )))
                },
            )))
        })
    });
    let none = Modifiers::empty();
    mounted.focus("root-button");
    mounted.key(Key::Down, none);
    mounted.key(Key::Right, none);
    mounted.key(Key::Right, none);
    mounted.focus_is("leaf-action");
    mounted.key(Key::Enter, none);
    let opened = mounted.driver.app_mut().update(|write| (write.get(root_open), write.get(child_open), write.get(leaf_open))).unwrap();
    assert_eq!(opened, (false, false, false));
    mounted.focus_is("root-button");

    mounted.key(Key::Down, none);
    mounted.focus_is("child-trigger");
    assert!(mounted.tree().test_ids("child-menu").is_empty());
    mounted.key(Key::Right, none);
    mounted.key(Key::Right, none);
    mounted.driver.app_mut().update(|write| write.set(root_open, false)).unwrap();
    let opened = mounted.driver.app_mut().update(|write| (write.get(child_open), write.get(leaf_open))).unwrap();
    assert_eq!(opened, (false, false));

    mounted.key(Key::Down, none);
    mounted.key(Key::Right, none);
    mounted.key(Key::Right, none);
    mounted
        .driver
        .app_mut()
        .update(|write| {
            write.set(veto, true);
            write.set(child_open, false);
        })
        .unwrap();
    assert!(mounted.driver.app_mut().update(|write| write.get(leaf_open)).unwrap());
    mounted.focus_is("child-trigger");
    mounted.key(Key::Escape, none);
    mounted.key(Key::Down, none);
    mounted.key(Key::Right, none);
    mounted.focus_is("leaf-trigger");
    assert!(mounted.tree().test_ids("leaf-menu").is_empty());
    assert_eq!(mounted.tree().semantics(mounted.node("leaf-trigger")).unwrap().expanded, Some(false));
    mounted.key(Key::Right, none);
    mounted.focus_is("leaf-action");
}
