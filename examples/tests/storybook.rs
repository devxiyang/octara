//! Validate the shared Storybook with the same retained engine as native capture.

use octara::{HostReply, Input, NodeId, WindowRuntime, prelude::*};
use octara_examples::storybook::{self, Appearance, Story, StorybookOptions};
use octara_inspect::HeadlessDriver;
use std::time::Duration;

fn mount(options: StorybookOptions) -> (HeadlessDriver, WindowId) {
    let mut driver = HeadlessDriver::default();
    let id = driver.app_mut().open_window(storybook::window_options(), move |build| storybook::view_with(build, options)).unwrap();
    driver.advance_to(Duration::from_millis(500)).unwrap();
    (driver, id)
}

fn window(driver: &HeadlessDriver, id: WindowId) -> &WindowRuntime {
    driver.app().runtime().window(id).unwrap()
}

fn node(driver: &HeadlessDriver, id: WindowId, name: &str) -> NodeId {
    let nodes = window(driver, id).tree().test_ids(name);
    assert_eq!(nodes.len(), 1, "{name}");
    nodes[0]
}

fn press(driver: &mut HeadlessDriver, id: WindowId, name: &str) {
    let node = node(driver, id, name);
    let target = window(driver, id).tree().guard(node);
    assert!(
        driver.dispatch(id, Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate })).unwrap().handled,
        "{name}"
    );
}

#[test]
fn every_story_has_a_bounded_stage_in_both_appearances() {
    assert_eq!(storybook::capture_cases().count(), 9);
    for appearance in [Appearance::Light, Appearance::Dark] {
        let (mut driver, id) = mount(StorybookOptions { appearance, ..Default::default() });
        let initial = Story::ALL.map(|story| node(&driver, id, &format!("storybook-page-{story}")));
        for active in Story::ALL {
            press(&mut driver, id, &format!("storybook-nav-{active}"));
            let runtime = window(&driver, id);
            let tree = runtime.tree();
            assert_eq!(tree.theme().scheme, appearance.theme().scheme);
            let page = initial[active as usize];
            let bounds = runtime.geometry(page).unwrap().rect;
            assert!(bounds.w > 500.0 && bounds.h > 500.0, "{active}: {bounds:?}");
            assert!(tree.subtree(page).filter(|&node| tree.is_shown(node) && tree.text(node).is_some()).count() >= 5, "{active}");
            for story in Story::ALL {
                let node = initial[story as usize];
                assert_eq!(tree.is_shown(node), story == active, "{active} / {story}");
            }
            let inspector = runtime.geometry(node(&driver, id, "storybook-controls")).unwrap().rect;
            assert!(inspector.w > 150.0 && inspector.h > 100.0);
        }
    }
}

#[test]
fn appearance_density_and_navigation_keep_story_state() {
    let (mut driver, id) = mount(StorybookOptions { story: Story::Actions, ..Default::default() });
    let action = node(&driver, id, "actions-try");
    press(&mut driver, id, "actions-try");
    press(&mut driver, id, "storybook-disable");
    assert!(!window(&driver, id).tree().is_interactive(action));
    press(&mut driver, id, "storybook-nav-inputs");
    assert!(!window(&driver, id).tree().is_shown(action));
    press(&mut driver, id, "storybook-appearance-option-dark");
    press(&mut driver, id, "storybook-density-option-compact");
    press(&mut driver, id, "storybook-surface-option-surface");
    press(&mut driver, id, "storybook-nav-actions");

    let tree = window(&driver, id).tree();
    assert_eq!(tree.theme().scheme, ColorScheme::Dark);
    assert_eq!(tree.theme().density(), Density::Compact);
    assert_eq!(tree.visual(node(&driver, id, "storybook-stage")).background, Some(tree.theme().palette.surface));
    assert_eq!(node(&driver, id, "actions-try"), action);
    assert!(tree.is_shown(action));
    assert!(!tree.is_interactive(action));
    let event = node(&driver, id, "storybook-event");
    assert_eq!(tree.text(event).unwrap().text.as_ref(), "Action activated");

    press(&mut driver, id, "storybook-disable");
    assert!(window(&driver, id).tree().is_interactive(action));
    press(&mut driver, id, "storybook-appearance-option-system");
    driver
        .app_mut()
        .runtime_mut()
        .set_system_preferences(SystemPreferences { color_scheme: ColorScheme::Dark, ..Default::default() })
        .unwrap();
    assert_eq!(window(&driver, id).tree().theme().scheme, ColorScheme::Dark);
}

#[test]
fn previews_switch_touch_targets_and_keep_plain_editors_unframed() {
    let (mut driver, id) = mount(StorybookOptions { story: Story::Actions, ..Default::default() });
    let action = node(&driver, id, "actions-primary-regular");
    let before = window(&driver, id).geometry(action).unwrap().rect;
    press(&mut driver, id, "storybook-pill");
    assert_eq!(window(&driver, id).tree().visual(action).radius, [f32::INFINITY; 4]);
    press(&mut driver, id, "storybook-pill");
    press(&mut driver, id, "storybook-device-option-touch");
    let touch = window(&driver, id).geometry(action).unwrap().rect;
    assert!(touch.h >= 44.0 && touch.h > before.h);
    press(&mut driver, id, "storybook-device-option-pointer");
    assert_eq!(window(&driver, id).geometry(action).unwrap().rect.h, before.h);

    press(&mut driver, id, "storybook-nav-inputs");
    let editor = node(&driver, id, "inputs-text-area");
    let inline = node(&driver, id, "inputs-plain-editor");
    let tree = window(&driver, id).tree();
    assert_eq!(tree.visual(editor).background, Some(tree.theme().get(ColorToken::ControlSurface)));
    assert_eq!(tree.visual(inline).background, Some(Color::TRANSPARENT));
    assert_eq!(tree.layout_style(inline).border, Edges::default());
    press(&mut driver, id, "storybook-appearance-option-dark");
    let tree = window(&driver, id).tree();
    assert_eq!(tree.visual(editor).background, Some(tree.theme().get(ColorToken::ControlSurface)));
    assert_eq!(tree.visual(inline).background, Some(Color::TRANSPARENT));
}

#[test]
fn input_drafts_and_validation_survive_story_and_theme_switches() {
    use octara::{EditorEvent, EditorSession, TextEdit};

    let (mut driver, id) = mount(StorybookOptions { story: Story::Inputs, ..Default::default() });
    let editor = node(&driver, id, "inputs-plain-editor");
    driver.app_mut().update_window(id, |write| write.focus("inputs-plain-editor")).unwrap();
    let session = EditorSession::active(window(&driver, id).tree()).unwrap();
    let event = EditorEvent::Edit {
        session: session.id(),
        expected_rev: session.editor().document_rev(),
        edit: TextEdit::Insert { text: "Keep this draft".into(), replacement: Some(0..session.editor().value().len()) },
    };
    assert!(driver.dispatch(id, Input::Editor(event)).unwrap().handled);
    press(&mut driver, id, "storybook-invalid");
    press(&mut driver, id, "storybook-nav-compositions");
    press(&mut driver, id, "storybook-appearance-option-dark");
    press(&mut driver, id, "storybook-nav-inputs");
    let tree = window(&driver, id).tree();
    assert_eq!(node(&driver, id, "inputs-plain-editor"), editor);
    assert_eq!(tree.editor(editor).unwrap().value(), "Keep this draft");
    assert!(tree.nodes().any(|(id, _)| tree.is_shown(id) && tree.text(id).is_some_and(|text| text.text.starts_with("Enter a slug"))));
}

#[test]
fn controls_move_below_the_stage_on_a_narrow_window() {
    let (mut driver, id) = mount(StorybookOptions { story: Story::Actions, ..Default::default() });
    let stage = node(&driver, id, "storybook-stage");
    let controls = node(&driver, id, "storybook-controls");
    let mut viewport = window(&driver, id).options().viewport.clone();
    viewport.size = Size::new(900.0, 820.0);
    driver.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport))).unwrap();
    let runtime = window(&driver, id);
    let stage = runtime.geometry(stage).unwrap().rect;
    let controls = runtime.geometry(controls).unwrap().rect;
    assert!(stage.h > 300.0 && controls.h > 80.0);
    assert_eq!(stage.bottom(), controls.y);
    assert_eq!(stage.w, controls.w);
}

#[test]
fn controls_keep_a_visible_silhouette_and_the_clean_divider_can_collapse() {
    let (mut driver, id) = mount(StorybookOptions { story: Story::Inputs, ..Default::default() });
    for name in ["inputs-text-field", "inputs-search-field", "inputs-secure-field"] {
        let field = node(&driver, id, name);
        let runtime = window(&driver, id);
        let tree = runtime.tree();
        assert_eq!(tree.visual(field).border, tree.theme().get(ColorToken::ControlBorder), "{name}");
        let radius = tree.layout_corner_radii(field, |node| runtime.geometry(node));
        assert!(radius.into_iter().all(|corner| corner >= 6.0), "{name}: {radius:?}");
    }
    let runtime = window(&driver, id);
    let tree = runtime.tree();
    let checkbox = node(&driver, id, "inputs-checkbox");
    let radio = node(&driver, id, "inputs-radio-group-option-daily");
    assert!(tree.children(checkbox).iter().any(|&node| tree.visual(node).radius == [4.0; 4]));
    assert!(tree.subtree(radio).any(|node| tree.visual(node).radius == [f32::INFINITY; 4]));
    assert!(tree.test_ids("storybook-split-primary-toggle").is_empty());
    assert!(tree.test_ids("storybook-split-secondary-toggle").is_empty());
    let sidebar = node(&driver, id, "storybook-sidebar");
    press(&mut driver, id, "storybook-toggle-stories");
    assert!(!window(&driver, id).tree().is_shown(sidebar));
    press(&mut driver, id, "storybook-toggle-stories");
    assert!(window(&driver, id).tree().is_shown(sidebar));

    press(&mut driver, id, "storybook-nav-compositions");
    let send = node(&driver, id, "storybook-compositions-send");
    let runtime = window(&driver, id);
    let radius = runtime.tree().layout_corner_radii(send, |node| runtime.geometry(node));
    assert!(radius.into_iter().all(|corner| corner >= 6.0), "{radius:?}");
    press(&mut driver, id, "storybook-loading");
    let tree = window(&driver, id).tree();
    assert!(tree.is_busy(send));
    assert_eq!(tree.visual(send).opacity, 0.88);
}

#[test]
fn shape_switches_in_place_and_keeps_header_controls_aligned() {
    let (mut driver, id) = mount(StorybookOptions { story: Story::Actions, ..Default::default() });
    let action = node(&driver, id, "actions-primary-regular");
    let appearance = node(&driver, id, "storybook-appearance");
    let shape_picker = node(&driver, id, "storybook-shape");
    let runtime = window(&driver, id);
    assert_eq!(runtime.geometry(appearance).unwrap().rect.y, runtime.geometry(shape_picker).unwrap().rect.y);

    press(&mut driver, id, "storybook-shape-option-pill");
    assert_eq!(window(&driver, id).tree().theme().metrics.control_shape, ControlShape::Pill);
    assert_eq!(window(&driver, id).tree().visual(action).radius, [f32::INFINITY; 4]);

    press(&mut driver, id, "storybook-shape-option-sharp");
    let runtime = window(&driver, id);
    let tree = runtime.tree();
    assert_eq!(tree.theme().metrics.control_shape, ControlShape::Sharp);
    assert_eq!(node(&driver, id, "actions-primary-regular"), action);
    assert_eq!(tree.visual(action).radius, [4.0; 4]);
}
