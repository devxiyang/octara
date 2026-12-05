use super::*;
use octara::HostCommand;

fn appearance_view(build: &mut BuildCx<'_>) -> El {
    let env = build.env();
    hstack().test_id("canvas").background(ColorToken::Canvas).child(
        text(move |read: &mut ReadCx<'_>| {
            let theme = read.get(env.theme);
            assert_eq!(read.get(env.color_scheme), theme.scheme);
            assert_eq!(read.get(env.tint), theme.get(ColorToken::Accent));
            assert_eq!(read.get(env.density), theme.density());
            format!("{:?}", theme.scheme)
        })
        .test_id("appearance"),
    )
}

fn observe(app: &App, window: WindowId, expected: &Theme) {
    let runtime = app.window(window).unwrap().runtime();
    let tree = runtime.tree();
    assert_eq!(runtime.presentation().theme.scheme, expected.scheme);
    assert_eq!(tree.theme().palette, expected.palette);
    assert_eq!(tree.visual(tree.test_ids("canvas")[0]).background, Some(expected.palette.canvas));
    assert_eq!(tree.text(tree.test_ids("appearance")[0]).unwrap().text.as_ref(), format!("{:?}", expected.scheme));
}

fn chrome(app: &mut App) -> Vec<(WindowId, ColorScheme)> {
    app.runtime_mut()
        .take_host_commands()
        .into_iter()
        .filter_map(|command| match command {
            HostCommand::UpdateWindowPresentation { window, color_scheme, .. } => Some((window, color_scheme)),
            _ => None,
        })
        .collect()
}

#[test]
fn default_window_updates_retained_theme_environment_and_host_chrome_until_pinned() {
    let (mut app, _) = app();
    let preferences = |color_scheme| SystemPreferences { color_scheme, ..Default::default() };
    let dark = Theme::system(ColorScheme::Dark);
    let light = Theme::system(ColorScheme::Light);
    let fixed = light.clone().color(ColorToken::Canvas, rgb(0xfff5da));
    app.runtime_mut().set_system_preferences(preferences(ColorScheme::Dark)).unwrap();
    let following = app.open_window(WindowOptions::default(), appearance_view).unwrap();
    let mut options = WindowOptions::default();
    options.presentation.theme = fixed.clone();
    let pinned = app.open_window(options, appearance_view).unwrap();

    observe(&app, following, &dark);
    observe(&app, pinned, &fixed);
    assert_eq!(chrome(&mut app), [(following, ColorScheme::Dark), (pinned, ColorScheme::Light)]);
    for expected in [&light, &dark] {
        app.dispatch(following, Input::Host(HostReply::SystemPreferencesChanged(preferences(expected.scheme)))).unwrap();
        observe(&app, following, expected);
        observe(&app, pinned, &fixed);
        assert_eq!(chrome(&mut app), [(following, expected.scheme)]);
    }

    // An authored replacement with the current polarity must still pin the window.
    app.update_window(following, |write| write.set_window_theme(dark.clone())).unwrap();
    chrome(&mut app);
    app.dispatch(following, Input::Host(HostReply::SystemPreferencesChanged(preferences(ColorScheme::Light)))).unwrap();
    observe(&app, following, &dark);
    observe(&app, pinned, &fixed);
    assert!(chrome(&mut app).is_empty());
}
