use octara::model::geometry::{LayoutBox, Point, WindowViewport};
use octara::model::input::ContactTarget;
use octara::prelude::*;
use octara::runtime::{CommitOutput, HostEngine, ProjectError, ProjectFeedback};
use octara::tree::{NodeId, Tree, TreeDelta, TreeRev};
use octara::{EditorEvent, EditorSession, HostReply, Input, TextEdit};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};

#[derive(Default)]
struct Probe {
    fail: bool,
    projects: usize,
    commits: usize,
    rollbacks: usize,
    created: usize,
    shortcut_modifier: Modifiers,
    hit: Option<NodeId>,
    reduced_motion_updates: usize,
}

struct ProbeEngine(Arc<Mutex<Probe>>);

impl HostEngine for ProbeEngine {
    fn project(&mut self, _: &Tree, delta: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        let mut probe = self.0.lock().unwrap();
        probe.projects += 1;
        probe.created = delta.created.len();
        if probe.fail {
            return Err(ProjectError("projection deliberately aborted".into()));
        }
        Ok(ProjectFeedback::default())
    }

    fn commit(&mut self, _: &mut octara::tree::Tree, _: octara::WindowViewport, _: std::time::Duration) -> CommitOutput {
        let mut probe = self.0.lock().unwrap();
        probe.commits += 1;
        let frame = probe.commits;
        CommitOutput { frame: Some(frame as u64) }
    }

    fn rollback(&mut self) {
        self.0.lock().unwrap().rollbacks += 1;
    }

    fn hit_test(&self, tree: &Tree, _: Point) -> Option<ContactTarget> {
        self.0.lock().unwrap().hit.map(|node| ContactTarget { hit: tree.guard(node), action: None })
    }

    fn shortcut_modifier(&self) -> Modifiers {
        self.0.lock().unwrap().shortcut_modifier
    }

    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }

    fn set_reduced_motion(&mut self, _: bool) {
        self.0.lock().unwrap().reduced_motion_updates += 1;
    }
}

fn app() -> (App, Arc<Mutex<Probe>>) {
    let probe = Arc::new(Mutex::new(Probe::default()));
    let engine = probe.clone();
    (App::with_namespace([11, 19], move |_, _| Box::new(ProbeEngine(engine.clone()))), probe)
}

#[test]
fn frame_inputs_settle_in_order_and_publish_once() {
    let (mut app, probe) = app();
    let window = app
        .open_window(WindowOptions::default(), |b| {
            let locale = b.env().locale;
            text(move |read: &mut ReadCx<'_>| read.get(locale)).test_id("locale")
        })
        .unwrap();
    let prior = probe.lock().unwrap().commits;
    let inputs = ["fr-FR", "ja-JP"]
        .map(|locale| Input::Host(HostReply::SystemPreferencesChanged(SystemPreferences { locale: locale.into(), ..Default::default() })));
    let receipt = app.runtime_mut().dispatch_frame_inputs(window, inputs, None).unwrap();
    assert!(receipt.delivered && receipt.handled);
    assert_eq!(probe.lock().unwrap().commits, prior + 1);
    let window = app.window(window).unwrap();
    let tree = window.runtime().tree();
    assert_eq!(&*tree.text(tree.test_ids("locale")[0]).unwrap().text, "ja-JP");
}

#[test]
fn environment_preferences_are_initialized_and_shared_reactively() {
    let (mut app, probe) = app();
    let initial = SystemPreferences {
        color_scheme: ColorScheme::Dark,
        reduced_motion: true,
        reduced_transparency: true,
        locale: "ar".into(),
        text_scale: 1.25,
        high_contrast: true,
        ..SystemPreferences::default()
    };
    app.runtime_mut().set_system_preferences(initial.clone()).unwrap();
    let environment = app.build(|build| build.env()).unwrap();
    let first = app
        .open_window(WindowOptions::default(), move |build| {
            let env = build.env();
            assert_eq!(build.sample(env.locale), initial.locale);
            assert_eq!(build.sample(env.text_scale), initial.text_scale);
            assert!(build.sample(env.reduce_transparency));
            assert!(build.sample(env.reduce_motion));
            hstack()
        })
        .unwrap();
    let second = app
        .open_window(WindowOptions::default(), |build| {
            let reduce_motion = build.env().reduce_motion;
            text(move |read: &mut ReadCx<'_>| if read.get(reduce_motion) { "reduced" } else { "full" }).test_id("motion")
        })
        .unwrap();
    assert_eq!(probe.lock().unwrap().reduced_motion_updates, 2);

    let next = SystemPreferences::default();
    let receipt = app.dispatch(first, Input::Host(HostReply::SystemPreferencesChanged(next.clone()))).unwrap();
    assert!(receipt.delivered && receipt.handled);
    assert_eq!(app.update(|write| write.get(environment.locale)).unwrap(), next.locale);
    let tree = app.window(second).unwrap().runtime().tree();
    let motion_label = tree.test_ids("motion")[0];
    assert_eq!(tree.text(motion_label).unwrap().text.as_ref(), "full");
    assert_eq!(probe.lock().unwrap().reduced_motion_updates, 4);

    let projects = probe.lock().unwrap().projects;
    app.dispatch(second, Input::Host(HostReply::SystemPreferencesChanged(next))).unwrap();
    assert_eq!(probe.lock().unwrap().projects, projects);
}

#[test]
fn environment_fields_invalidate_only_their_consumers() {
    use std::sync::atomic::AtomicUsize;

    let (mut app, _) = app();
    let locale_reads = Arc::new(AtomicUsize::new(0));
    let count = locale_reads.clone();
    app.open_window(WindowOptions::default(), move |build| {
        let env = build.env();
        text(move |read: &mut ReadCx<'_>| {
            count.fetch_add(1, Relaxed);
            read.get(env.locale)
        })
    })
    .unwrap();
    let initial = locale_reads.load(Relaxed);
    assert!(initial > 0);
    app.runtime_mut().set_system_preferences(SystemPreferences { reduced_motion: true, ..Default::default() }).unwrap();
    assert_eq!(locale_reads.load(Relaxed), initial);
    app.runtime_mut()
        .set_system_preferences(SystemPreferences { reduced_motion: true, locale: "fr-FR".into(), ..Default::default() })
        .unwrap();
    assert_eq!(locale_reads.load(Relaxed), initial + 1);
}

#[test]
fn portal_environment_inherits_the_anchor_scope_and_cannot_reenable_it() {
    struct ProjectLabel;
    impl EnvKey for ProjectLabel {
        type Value = &'static str;
    }

    struct AnotherLabel;
    impl EnvKey for AnotherLabel {
        type Value = &'static str;
    }

    let (mut app, _) = app();
    let window = app
        .open_window(WindowOptions::default(), |_| {
            scoped(|build| {
                build.provide_env::<ProjectLabel>("anchor");
                hstack()
                    .environment(EnvOverrides { is_enabled: Some(false), density: Some(Density::Compact), ..Default::default() })
                    .portal(
                        |_| true,
                        |build| {
                            let env = build.env();
                            let label = build.env_key::<ProjectLabel>();
                            let absent = build.env_key::<AnotherLabel>();
                            assert_eq!(build.sample(env.density), Density::Compact);
                            text(move |read: &mut ReadCx<'_>| {
                                assert!(!read.get(env.is_enabled));
                                assert_eq!(absent, None);
                                label.unwrap()
                            })
                            .environment(EnvOverrides { is_enabled: Some(true), ..Default::default() })
                            .test_id("portal-env")
                        },
                    )
            })
        })
        .unwrap();
    let window_state = app.window(window).unwrap();
    let tree = window_state.runtime().tree();
    let portal = tree.test_ids("portal-env")[0];
    assert_eq!(tree.text(portal).unwrap().text.as_ref(), "anchor");
    let origins = app.runtime_mut().env_sources(window, portal).unwrap();
    assert_eq!(origins.iter().map(|origin| origin.fields.len()).sum::<usize>(), 18);
    for field in ["vertical_size_class", "display_fold"] {
        assert!(origins.iter().any(|origin| origin.fields.iter().any(|name| name == field)));
    }
    assert!(
        origins
            .iter()
            .any(|origin| origin.fields.iter().any(|field| field == "density") && origin.fields.iter().any(|field| field == "is_enabled"))
    );
}

#[test]
fn a_host_close_check_returns_its_guard_without_closing_the_window() {
    let (mut app, _) = app();
    let request_count = app.build(|build| build.signal(0_u32)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |build| {
            build.on_close_request(move |write| {
                let next = write.get(request_count) + 1;
                write.set(request_count, next);
                next > 1
            });
            text(move |read: &mut ReadCx<'_>| read.get(request_count).to_string()).test_id("close-count")
        })
        .unwrap();
    let runtime = app.runtime_mut();
    runtime.take_host_commands();
    assert!(runtime.has_window_close_request(window));
    assert!(!runtime.check_window_close(window).unwrap());
    assert!(runtime.check_window_close(window).unwrap());
    runtime.settle().unwrap();
    let tree = runtime.window(window).unwrap().tree();
    assert_eq!(&*tree.text(tree.test_ids("close-count")[0]).unwrap().text, "2");
    assert!(runtime.take_host_commands().is_empty());
}

#[test]
fn close_requests_can_be_vetoed_confirmed_or_allowed() {
    let (mut app, _) = app();
    let pending = app.build(|build| build.signal(None)).unwrap();
    let cleanup = Arc::new(AtomicBool::new(false));
    let [guarded, default] = AppDefinition::new()
        .window(
            WindowDefinition::new(WindowOptions::default(), {
                let cleanup = cleanup.clone();
                move |build| {
                    build.on_cleanup(move |_| cleanup.store(true, Relaxed));
                    hstack()
                }
            })
            .on_close_request(move |write| {
                write.set(pending, write.window_id());
                false
            }),
        )
        .window(WindowDefinition::new(WindowOptions::default(), |_| hstack()))
        .launch(&mut app, None)
        .unwrap()
        .try_into()
        .unwrap();
    app.runtime_mut().take_host_commands();

    let receipt = app.dispatch(guarded, Input::Host(HostReply::CloseRequested)).unwrap();
    assert!(receipt.delivered && receipt.handled);
    assert!(app.window(guarded).is_some());
    assert!(!cleanup.load(Relaxed));
    assert!(app.runtime_mut().take_host_commands().is_empty());
    app.update(|write| {
        let id = write.get(pending).unwrap();
        assert_eq!(id, guarded);
        write.close_window(id);
    })
    .unwrap();
    assert!(cleanup.load(Relaxed));
    assert!(app.window(guarded).is_none());
    assert!(matches!(app.runtime_mut().take_host_commands().as_slice(), [octara::HostCommand::Closed(id)] if *id == guarded));

    app.dispatch(default, Input::Host(HostReply::CloseRequested)).unwrap();
    assert!(app.window(default).is_none());

    let opted_in = app.open_window(WindowOptions::default(), |_| hstack()).unwrap();
    app.window(opted_in).unwrap().on_close_request(|_| true);
    app.dispatch(opted_in, Input::Host(HostReply::CloseRequested)).unwrap();
    assert!(app.window(opted_in).is_none());
}

#[test]
fn typed_styles_and_builder_overrides_resolve_inside_theme_scopes() {
    use octara::model::style::LayoutLength::Px;

    fn themed(element: El) -> El {
        element
            .display(Display::Flex)
            .align(octara::Align::Center)
            .distribute(octara::Distribute::Between)
            .spacing(spacing_steps(2.0))
            .padding(octara::Edges::horizontal(13))
            .padding(octara::Edges::vertical(spacing_steps(0.5)))
            .background(ColorToken::Surface.alpha(0.8))
            .font(octara::Font::Subheadline)
            .foreground(ColorToken::LabelSecondary)
            .corner_radius(RadiusToken::Medium)
            .border(1)
            .border_color(ColorToken::Border.alpha(0.6))
            .hover(|s| s.background(ColorToken::FillHover))
            .focus_within(|s| s.border_color(ColorToken::Focus))
            .dark(|s| s.background(rgb(0x0f172a).with_alpha(0.8)))
            .max_width(256)
            .at_width(ResponsiveBreakpoint::Medium, |s| s.max_width(1280))
            .font_weight(800)
            .line_height(LineHeight::Relative(1.375))
            .shadow(Elevation::Subtle)
            .overflow_y(Overflow::Auto)
    }

    let (mut app, _) = app();
    let mut options = WindowOptions::default();
    options.viewport.size.width = 767.0;
    let at_md = WindowViewport { size: Size { width: 768.0, ..options.viewport.size }, ..options.viewport.clone() };
    let dark = Theme::system(octara::ColorScheme::Dark);
    let light = Theme::system(octara::ColorScheme::Light);
    let id = app
        .open_window(options, |_| {
            vstack()
                .theme(|theme| *theme = Theme::system(ColorScheme::Light))
                .child(
                    vstack().theme(|theme| *theme = Theme::system(ColorScheme::Dark)).child(themed(hstack()).test_id("dark")).child(
                        input()
                            .value("text")
                            .shape(Shape::Capsule)
                            .border_top(2)
                            .border_right(1)
                            .border_bottom(4)
                            .border_left(0)
                            .animation(Animation::EaseInOut(0.15))
                            .focus_within(|s| s.ring(2).ring_offset(2).ring_color(ColorToken::Focus))
                            .at_width(ResponsiveBreakpoint::Medium, |s| s.style(StyleProp::PointerEvents(true)))
                            .pointer_events_none()
                            .light(|s| s.opacity(0.2))
                            .dark(|s| s.opacity(0.9))
                            .hover(|s| s.opacity(0.8))
                            .pressed(|s| s.opacity(0.7))
                            .focus_visible(|s| s.opacity(0.6))
                            .focus_within(|s| s.border_color(ColorToken::Focus))
                            .disabled_style(|s| s.opacity(0.5))
                            .group_hover("card", |s| s.opacity(0.4))
                            .test_id("editor"),
                    ),
                )
                .child(themed(hstack()).theme(|theme| theme.metrics.spacing = 10.0).test_id("light"))
        })
        .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let dark_node = tree.test_ids("dark")[0];
    let light_node = tree.test_ids("light")[0];
    let editor = tree.test_ids("editor")[0];
    let style = tree.visual(dark_node);
    assert_eq!(style.background, Some(rgb(0x0f172a).with_alpha(0.8)));
    let text = tree.text_style(dark_node);
    assert_eq!(text.font_size, dark.text_scale_of(Font::Subheadline).size);
    assert_eq!(text.line_height, text.font_size * 1.375);
    assert_eq!(text.weight, 800);
    assert_eq!(style.radius, [8.0; 4]);
    let layout = tree.layout_style(dark_node);
    assert_eq!(layout.padding.left, Px(13.0));
    assert_eq!(layout.padding.top, Px(2.0));
    assert_eq!(layout.max_size.width, Some(Px(256.0)));
    assert_eq!(layout.overflow_y, Overflow::Auto);
    assert!(tree.scroll(dark_node).is_some());
    assert_eq!(tree.layout_style(light_node).padding.top, Px(5.0));
    assert_eq!(tree.visual(light_node).background, Some(light.get(ColorToken::Surface).with_alpha(0.8)));
    assert_eq!(tree.visual(editor).opacity, 0.9);
    assert_eq!(tree.visual(editor).radius, [f32::INFINITY; 4]);
    assert_eq!(tree.visual(editor).animation, Animation::EaseInOut(0.15));
    assert_eq!(tree.layout_style(editor).border, Edges { top: Px(2.0), right: Px(1.0), bottom: Px(4.0), left: Px(0.0) });
    assert_eq!(tree.visual(editor).ring, None);
    assert!(tree.node(editor).unwrap().flags.contains(octara::tree::NodeFlags::POINTER_EVENTS_NONE));
    app.dispatch(id, Input::Host(HostReply::ViewportChanged(at_md))).unwrap();
    app.update_window(id, |w| w.focus("editor")).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    assert_eq!(tree.layout_style(dark_node).max_size.width, Some(Px(1280.0)));
    assert_eq!(tree.visual(editor).border, dark.get(ColorToken::Focus));
    assert_eq!(tree.visual(editor).ring, Some(Ring { width: 2.0, offset: 2.0, color: dark.get(ColorToken::Focus) }));
    assert!(!tree.node(editor).unwrap().flags.contains(octara::tree::NodeFlags::POINTER_EVENTS_NONE));
}

#[test]
fn compiled_style_preset_is_retained_across_local_and_reactive_styles() {
    use octara::model::style::LayoutLength::Px;

    static REPLACED: CompiledStyle = CompiledStyle::new([1, 0, 0], &[StyleProp::Width(logical_pixels(16.0))], &[], &[], &[]);
    static PRESET: CompiledStyle = CompiledStyle::new(
        [2, 3, 4],
        &[StyleProp::Width(logical_pixels(100.0)), StyleProp::Height(logical_pixels(40.0))],
        &[StyleProp::Opacity(0.4)],
        &[StyleProp::FontSize(FontSize::Token(Font::Subheadline))],
        &[],
    );
    let (mut app, _) = app();
    let opacity = app.build(|b| b.signal(0.7)).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |_| {
            vstack().child((
                hstack().compiled_style(&REPLACED).compiled_style(&PRESET).test_id("static"),
                hstack().width(120).compiled_style(&PRESET).style_with(move |r, s| s.opacity(r.get(opacity))).test_id("reactive"),
            ))
        })
        .unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let static_node = tree.test_ids("static")[0];
    let reactive_node = tree.test_ids("reactive")[0];
    let authored = &tree.style(static_node).unwrap().authored;
    assert!(std::ptr::eq(authored.compiled.unwrap(), &PRESET));
    assert!(authored.base.is_empty());
    assert_eq!(tree.layout_style(static_node).size.width, Some(Px(100.0)));
    assert_eq!(tree.layout_style(reactive_node).size.width, Some(Px(120.0)));
    assert_eq!(tree.visual(static_node).opacity, 0.4);
    assert_eq!(tree.visual(reactive_node).opacity, 0.7);

    app.update(|w| w.set(opacity, 0.9)).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    assert!(std::ptr::eq(tree.style(reactive_node).unwrap().authored.compiled.unwrap(), &PRESET));
    assert_eq!(tree.layout_style(reactive_node).size.height, Some(Px(40.0)));
    assert_eq!(tree.text_style(reactive_node).font_size, tree.theme().text_scale_of(Font::Subheadline).size);
    assert_eq!(tree.visual(reactive_node).opacity, 0.9);
}

#[test]
fn reactive_visibility_preserves_the_subtree_and_restores_authored_display() {
    let (mut app, _) = app();
    let visible = app.build(|b| b.signal(true)).unwrap();
    let window = app
        .open_window(WindowOptions::default(), move |_| {
            hstack().display(Display::Grid).visible_when(visible).test_id("parent").child(text("child").test_id("child"))
        })
        .unwrap();
    let tree = app.window(window).unwrap().runtime().tree();
    let parent = tree.test_ids("parent")[0];
    let child = tree.test_ids("child")[0];
    assert_eq!(tree.layout_style(parent).display, Display::Grid);

    for (is_visible, display) in [(false, Display::None), (true, Display::Grid)] {
        app.update(|w| w.set(visible, is_visible)).unwrap();
        let tree = app.window(window).unwrap().runtime().tree();
        assert_eq!(tree.test_ids("parent"), [parent]);
        assert_eq!(tree.test_ids("child"), [child]);
        assert_eq!(tree.layout_style(parent).display, display);
    }
}

#[test]
fn rich_editor_binding_settles_value_and_ranges_in_the_same_revision() {
    use std::sync::Arc;

    let (mut app, _) = app();
    let value = app.build(|build| build.signal("tag".to_owned())).unwrap();
    let id = app
        .open_window(WindowOptions::default(), move |_| {
            vstack()
                .child(
                    input()
                        .value(value)
                        .rich_text(EditorRichText {
                            atoms: Arc::from([AtomicRange { range: 0..3, kind: "tag".into() }]),
                            ..Default::default()
                        })
                        .test_id("static"),
                )
                .child(
                    input()
                        .bind_value(value)
                        .rich_text(move |read: &mut ReadCx<'_>| {
                            let end = read.get(value).len();
                            EditorRichText { atoms: Arc::from([AtomicRange { range: 0..end, kind: "tag".into() }]), ..Default::default() }
                        })
                        .test_id("dynamic"),
                )
        })
        .unwrap();
    app.update_window(id, |write| write.focus("dynamic")).unwrap();
    let tree = app.window(id).unwrap().runtime().tree();
    let static_editor = tree.editor(tree.test_ids("static")[0]).unwrap();
    assert_eq!(static_editor.atoms()[0].range, 0..3);

    let active = EditorSession::active(tree).unwrap();
    let (session, expected_rev) = (active.id(), active.editor().document_rev());
    app.dispatch(
        id,
        Input::Editor(EditorEvent::Edit { session, expected_rev, edit: TextEdit::Insert { text: "!".into(), replacement: Some(3..3) } }),
    )
    .unwrap();

    let tree = app.window(id).unwrap().runtime().tree();
    let active = EditorSession::active(tree).unwrap();
    assert_eq!(active.id(), session);
    assert_eq!(active.editor().document_rev(), expected_rev + 1);
    assert_eq!(active.editor().value(), "tag!");
    assert_eq!(active.editor().atoms()[0].range, 0..4);
    assert_eq!(tree.editor(tree.test_ids("static")[0]).unwrap().atoms()[0].range, 0..3);
}

#[path = "cycle/behavior.rs"]
mod behavior;

#[test]
fn host_size_classes_override_dimensions_without_invalidating_an_unchanged_fold() {
    use std::sync::atomic::AtomicUsize;

    let (mut app, _) = app();
    let count = Arc::new(AtomicUsize::new(0));
    let reads = count.clone();
    let mut viewport = WindowViewport::new(Size::new(800.0, 450.0), 2.0);
    viewport.horizontal_size_class = Some(SizeClass::Compact);
    viewport.vertical_size_class = Some(SizeClass::Regular);
    let id = app
        .open_window(WindowOptions { viewport: viewport.clone(), ..Default::default() }, move |build| {
            let env = build.env();
            assert_eq!(build.sample(env.size_class), SizeClass::Compact);
            assert_eq!(build.sample(env.vertical_size_class), SizeClass::Regular);
            vstack()
                .child(text(move |read: &mut ReadCx<'_>| {
                    reads.fetch_add(1, Relaxed);
                    format!("{:?}", read.get(env.display_fold))
                }))
                .child(
                    text(move |read: &mut ReadCx<'_>| format!("{:?}/{:?}", read.get(env.size_class), read.get(env.vertical_size_class)))
                        .test_id("classes"),
                )
        })
        .unwrap();
    let initial_reads = count.load(Relaxed);
    viewport.horizontal_size_class = None;
    viewport.vertical_size_class = None;
    app.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport.clone()))).unwrap();
    assert_eq!(count.load(Relaxed), initial_reads);
    let tree = app.window(id).unwrap().runtime().tree();
    assert_eq!(tree.text(tree.test_ids("classes")[0]).unwrap().text.as_ref(), "Regular/Compact");

    viewport.fold = Some(DisplayFold {
        bounds: Rect::new(388.0, 0.0, 24.0, 450.0),
        margins: InsetRect::default(),
        state: FoldState::HalfOpened,
        orientation: Orientation::Vertical,
    });
    app.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport.clone()))).unwrap();
    assert_eq!(count.load(Relaxed), initial_reads + 1);
    viewport.size.height += 10.0;
    app.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport))).unwrap();
    assert_eq!(count.load(Relaxed), initial_reads + 1);
}

#[path = "cycle/appearance.rs"]
mod appearance;

#[test]
fn hairlines_follow_initial_and_scale_only_viewport_changes() {
    use octara::model::style::LayoutLength;

    let (mut app, _) = app();
    let mut viewport = WindowViewport::new(Size::new(800.0, 450.0), 3.0);
    let id = app
        .open_window(WindowOptions { viewport: viewport.clone(), ..Default::default() }, |_| {
            vstack().test_id("hairline").border(hairline()).width(30)
        })
        .unwrap();

    for scale in [3.0, 2.0, 1.0, 0.75] {
        if viewport.scale != scale {
            viewport.scale = scale;
            app.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport.clone()))).unwrap();
        }
        let tree = app.window(id).unwrap().runtime().tree();
        let node = tree.test_ids("hairline")[0];
        assert_eq!(tree.layout_style(node).border.top, LayoutLength::Px(1.0 / scale.max(1.0)));
    }
}
