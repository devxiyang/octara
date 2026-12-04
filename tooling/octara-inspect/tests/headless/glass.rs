use super::*;
use octara_render::frame::{BackdropStyle, PassOp, unpack_half4};

fn glass_style(driver: &mut HeadlessDriver, id: WindowId) -> Option<(f32, BackdropStyle)> {
    driver
        .with_sampled_frame(id, |sample| {
            let frame = sample.observe().unwrap();
            let mut backdrops = frame.view().streams.pass_ops.iter().filter_map(|op| match *op {
                PassOp::BackdropBlur { tint, style, .. } => Some((unpack_half4(tint)[3], style)),
                _ => None,
            });
            let first = backdrops.next();
            assert!(backdrops.next().is_none());
            first
        })
        .unwrap()
}

#[test]
fn glass_opacity_follows_the_portal_owner_and_inspector_provenance() {
    let mut driver = driver();
    driver.app_mut().runtime_mut().set_system_preferences(SystemPreferences { glass_opacity: 0.2, ..Default::default() }).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            hstack()
                .child(scoped(|build| {
                    let opacity = build.env().glass_opacity;
                    text(move |read: &mut ReadCx<'_>| read.get(opacity).to_string()).test_id("inherited-glass")
                }))
                .child(hstack().test_id("glass-owner").glass_opacity(0.6).portal_part(
                    |_| true,
                    |build| {
                        let opacity = build.env().glass_opacity;
                        hstack()
                            .size(48)
                            .test_id("glass-portal")
                            .material(Material::GlassRegular)
                            .child(text(move |read: &mut ReadCx<'_>| read.get(opacity).to_string()).test_id("portal-opacity"))
                    },
                ))
        })
        .unwrap();

    let snapshot = observe(&mut driver, id);
    let node = |name| snapshot.nodes.iter().find(|node| node.test_id.as_deref() == Some(name)).unwrap();
    let source = |name| {
        node(name).env_sources.iter().find(|origin| origin.fields.iter().any(|field| field == "glass_opacity")).unwrap().scope.as_str()
    };
    assert_eq!(source("glass-owner"), source("glass-portal"));
    assert_eq!(source("glass-owner"), source("portal-opacity"));
    assert_ne!(source("glass-owner"), source("inherited-glass"));
    assert_eq!(node("portal-opacity").text.as_deref(), Some("0.6"));
    assert_eq!(node("inherited-glass").text.as_deref(), Some("0.2"));
    let (alpha, _) = glass_style(&mut driver, id).unwrap();
    assert!((alpha - 0.78).abs() < 0.001);

    driver
        .dispatch(id, Input::Host(HostReply::SystemPreferencesChanged(SystemPreferences { glass_opacity: 1.0, ..Default::default() })))
        .unwrap();
    assert_eq!(glass_style(&mut driver, id).unwrap().0, alpha);
}

#[test]
fn window_and_subtree_theme_changes_keep_the_env_and_frame_in_sync() {
    let mut driver = driver();
    driver.app_mut().runtime_mut().set_system_preferences(SystemPreferences { glass_opacity: 0.25, ..Default::default() }).unwrap();
    let (window_opacity, scoped_opacity) = driver.app_mut().build(|build| (build.signal(None::<f32>), build.signal(None::<f32>))).unwrap();
    let window = WindowDefinition::new(options(), move |build| {
        let window_value = build.env().glass_opacity;
        hstack().child(text(move |read: &mut ReadCx<'_>| read.get(window_value).to_string()).test_id("window-opacity")).child(
            hstack()
                .size(48)
                .material(Material::GlassRegular)
                .test_id("glass")
                .theme_with(move |read, theme| {
                    if let Some(opacity) = read.get(scoped_opacity) {
                        theme.set_glass_opacity(opacity);
                    }
                })
                .child(scoped(|build| {
                    let opacity = build.env().glass_opacity;
                    text(move |read: &mut ReadCx<'_>| read.get(opacity).to_string()).test_id("scoped-opacity")
                })),
        )
    })
    .theme_with(move |read| {
        Theme::system(ColorScheme::Dark).override_with(|theme| {
            if let Some(opacity) = read.get(window_opacity) {
                theme.set_glass_opacity(opacity);
            }
        })
    });
    let id = driver.launch(AppDefinition::new().window(window)).unwrap()[0];

    let check = |driver: &mut HeadlessDriver, window_opacity: &str, scoped_opacity: &str, opacity: f32| {
        let snapshot = observe(driver, id);
        for (name, value) in [("window-opacity", window_opacity), ("scoped-opacity", scoped_opacity)] {
            let node = snapshot.nodes.iter().find(|node| node.test_id.as_deref() == Some(name)).unwrap();
            assert_eq!(node.text.as_deref(), Some(value));
        }
        match glass_style(driver, id) {
            Some((alpha, style)) => {
                assert!(opacity < 0.999);
                assert!((alpha - (0.45 + 0.55 * opacity)).abs() < 0.001);
                assert!((style.highlight - 0.12 * (1.0 - opacity)).abs() < 0.0001);
                assert!((style.chromatic - 0.15 * (1.0 - opacity)).abs() < 0.0001);
            }
            None => {
                assert!(opacity >= 0.999);
                let fallback = octara_render::frame::pack_color(Theme::system(ColorScheme::Dark).get(ColorToken::Elevated));
                let panel = target(driver, id, "glass").node().unwrap();
                driver
                    .with_sampled_frame(id, |sample| {
                        let frame = sample.observe().unwrap();
                        assert!(frame.draws_for(panel).any(|draw| draw.item.color == fallback));
                    })
                    .unwrap();
            }
        }
    };

    check(&mut driver, "0.25", "0.25", 0.25);
    driver.app_mut().update(|write| write.set(window_opacity, Some(0.5))).unwrap();
    check(&mut driver, "0.5", "0.5", 0.5);
    driver.app_mut().update(|write| write.set(scoped_opacity, Some(0.999))).unwrap();
    check(&mut driver, "0.5", "0.999", 0.999);
    driver.app_mut().update(|write| write.set(scoped_opacity, Some(f32::NAN))).unwrap();
    check(&mut driver, "0.5", "0", 0.0);
    driver
        .app_mut()
        .update(|write| {
            write.set(window_opacity, None);
            write.set(scoped_opacity, None);
        })
        .unwrap();
    check(&mut driver, "0.25", "0.25", 0.25);

    driver
        .dispatch(id, Input::Host(HostReply::SystemPreferencesChanged(SystemPreferences { glass_opacity: 1.0, ..Default::default() })))
        .unwrap();
    check(&mut driver, "1", "1", 1.0);
}

#[test]
fn dark_env_rebases_the_palette_and_tracks_sources_through_portals() {
    use octara::prelude::EnvKey;

    struct PreviewLabel;
    impl EnvKey for PreviewLabel {
        type Value = &'static str;
    }

    let mut driver = driver();
    let accent = rgb(0x3A71A8);
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            hstack().theme(move |theme| theme.set_color(ColorToken::Accent, accent)).glass_opacity(0.42).child(scoped(|build| {
                build.provide_env::<PreviewLabel>("outer");
                hstack().color_scheme(ColorScheme::Dark).background(ColorToken::Canvas).test_id("dark-preview").child(scoped(|build| {
                    build.provide_env::<PreviewLabel>("inner");
                    hstack().theme(|theme| theme.typography.sans = "sans-serif").portal_part(
                        |_| true,
                        |build| {
                            assert_eq!(build.env_key::<PreviewLabel>(), Some("inner"));
                            text("Preview").test_id("dark-portal-label").foreground(ColorToken::Label)
                        },
                    )
                }))
            }))
        })
        .unwrap();
    let window = driver.app().runtime().window(id).unwrap();
    let preview = window.tree().test_ids("dark-preview")[0];
    let label = window.tree().test_ids("dark-portal-label")[0];
    let dark = Theme::system(ColorScheme::Dark);
    assert_eq!(window.tree().visual(preview).background, Some(dark.get(ColorToken::Canvas)));
    assert_eq!(window.tree().visual(label).text, dark.get(ColorToken::Label));
    assert_eq!(window.tree().theme_at(label).get(ColorToken::Accent), accent);
    let preview_sources = driver.app_mut().runtime_mut().env_sources(id, preview).unwrap();
    let label_sources = driver.app_mut().runtime_mut().env_sources(id, label).unwrap();
    let source = |sources: &[octara::runtime::EnvSource], name: &str| {
        sources.iter().find(|candidate| candidate.fields.iter().any(|field| field.ends_with(name))).unwrap().scope.clone()
    };
    assert_eq!(source(&label_sources, "glass_opacity"), source(&preview_sources, "glass_opacity"));
    assert_ne!(source(&label_sources, "PreviewLabel"), source(&preview_sources, "PreviewLabel"));
}

#[test]
fn disabled_environment_blocks_portal_clicks_tab_focus_and_accessibility() {
    use octara::runtime::EnvOverrides;
    let mut driver = driver();
    let hits = driver.app_mut().build(|build| build.signal(0)).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack().child(hstack().size(40).focusable().test_id("enabled-peer")).child(
                hstack().size(40).environment(EnvOverrides { is_enabled: Some(false), ..Default::default() }).portal_part(
                    |_| true,
                    move |build| {
                        assert!(!build.sample(build.env().is_enabled));
                        hstack()
                            .size(36)
                            .test_id("disabled-portal-control")
                            .role(Role::Button)
                            .focusable()
                            .on_tap(move |write| write.update(hits, |count| *count += 1))
                    },
                ),
            )
        })
        .unwrap();
    let disabled = target(&driver, id, "disabled-portal-control");
    let enabled = target(&driver, id, "enabled-peer");
    let window = driver.app().runtime().window(id).unwrap();
    assert!(window.tree().is_disabled(disabled.node().unwrap()));
    let bounds = window.geometry(disabled.node().unwrap()).unwrap().rect;
    let pos = Point::new(bounds.x + 4.0, bounds.y + 4.0);
    let window_target = observe(&mut driver, id).target;
    let _ = act(&mut driver, id, window_target, AgentAction::Tap { pos, modifiers: Modifiers::empty() });
    let invoked = act(&mut driver, id, disabled, AgentAction::Accessibility { action: A11yAction::Press });
    assert!(!invoked.ok || invoked.handled != Some(true));
    let focused = act(&mut driver, id, disabled, AgentAction::Accessibility { action: A11yAction::Focus });
    assert!(!focused.ok || focused.handled != Some(true));
    let window_target = observe(&mut driver, id).target;
    assert!(act(&mut driver, id, window_target, AgentAction::Key { event: KeyEvent::new(Key::Tab, Modifiers::empty()) }).ok);
    assert_eq!(observe(&mut driver, id).focus, Some(enabled));
    assert_eq!(driver.app_mut().build(|build| build.sample(hits)).unwrap(), 0);
}

#[test]
fn independently_replacing_a_theme_changes_glass_provenance() {
    let mut driver = driver();
    let id = driver
        .app_mut()
        .open_window(options(), |_| {
            hstack().test_id("glass-parent").glass_opacity(0.4).child(hstack().test_id("glass-replacement").theme(|theme| {
                *theme = Theme::default().override_with(|replacement| replacement.set_glass_opacity(0.7));
            }))
        })
        .unwrap();
    let tree = driver.app().runtime().window(id).unwrap().tree();
    let parent = tree.test_ids("glass-parent")[0];
    let replacement = tree.test_ids("glass-replacement")[0];
    assert_eq!(tree.theme_at(replacement).glass_opacity(), Some(0.7));
    let source = |driver: &mut HeadlessDriver, node| {
        driver
            .app_mut()
            .runtime_mut()
            .env_sources(id, node)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.fields.iter().any(|field| field == "glass_opacity"))
            .unwrap()
            .scope
    };
    assert_ne!(source(&mut driver, parent), source(&mut driver, replacement));
}
