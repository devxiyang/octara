use super::*;

fn tap(mounted: &mut Mounted, target: &str) -> bool {
    let node = mounted.node(target);
    let rect = mounted.window().geometry(node).unwrap().rect;
    let pos = std::iter::successors(mounted.tree().physical_parent(node), |parent| mounted.tree().physical_parent(*parent))
        .filter_map(|parent| mounted.window().geometry(parent))
        .fold(point(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), |pos, parent| point(pos.x + parent.rect.x, pos.y + parent.rect.y));
    mounted.pointer(target, AgentAction::Tap { pos, modifiers: Modifiers::empty() })
}

fn value(mounted: &Mounted, target: &str) -> String {
    mounted.tree().semantics(mounted.node(target)).unwrap().a11y_value.as_deref().unwrap().to_owned()
}

#[test]
fn date_picker_moves_across_months_with_keyboard_and_selects_pointer_day() {
    let february = Date::new(2024, 2, 29).unwrap();
    let march = Date::new(2024, 3, 1).unwrap();
    let saturday = Date::new(2024, 3, 2).unwrap();
    let mut driver = HeadlessDriver::default();
    let selected = driver.app_mut().build(|b| b.signal(march)).unwrap();
    let mut mounted = Mounted::new(driver, move |_| {
        date_picker(selected).bounds(february..=Date::new(2024, 3, 10).unwrap()).test_id("date").label("Due date")
    });
    assert_eq!(value(&mounted, "date"), "March 1, 2024");
    assert!(mounted.a11y("date", A11yAction::Focus));
    assert!(mounted.key(Key::Down));
    mounted.focus_is("date-calendar");
    assert!(mounted.key(Key::Left));
    assert_eq!(mounted.update(|w| w.get(selected)), march);
    assert!(mounted.key(Key::Enter));
    mounted.focus_is("date");
    assert_eq!(mounted.update(|w| w.get(selected)), february);

    assert!(tap(&mut mounted, "date"));
    assert!(tap(&mut mounted, "date-next-month"));
    assert!(tap(&mut mounted, "date-day-6"));
    assert_eq!(mounted.update(|w| w.get(selected)), saturday);
    assert!(mounted.tree().test_ids("date-popover").is_empty());
}

#[test]
fn time_picker_uses_local_format_and_wraps_through_accessible_steps() {
    let mut driver = HeadlessDriver::default();
    let time = driver.app_mut().build(|b| b.signal(ClockTime::new(23, 59).unwrap())).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        b.provide(PickerLocale::en_gb());
        time_picker(time).test_id("time").label("Start time")
    });
    assert_eq!(value(&mounted, "time"), "23:59");
    assert!(tap(&mut mounted, "time"));
    mounted.focus_is("time-hour");
    assert!(mounted.tree().test_ids("time-period").is_empty());
    assert!(mounted.a11y("time-minute", A11yAction::Focus));
    assert!(mounted.key(Key::Up));
    assert_eq!(mounted.update(|w| w.get(time)), ClockTime::MIDNIGHT);
    assert_eq!(value(&mounted, "time"), "00:00");
    assert!(tap(&mut mounted, "time-hour-increment"));
    assert_eq!(mounted.update(|w| w.get(time)), ClockTime::new(1, 0).unwrap());
    assert!(mounted.a11y("time-minute", A11yAction::SetNumericValue(30.0)));
    assert_eq!(value(&mounted, "time"), "01:30");
    assert!(mounted.key(Key::Escape));
    mounted.focus_is("time");
}

#[test]
fn color_picker_updates_hex_drafts_swatches_and_keyboard_channels() {
    let mut driver = HeadlessDriver::default();
    let color = driver.app_mut().build(|b| b.signal(Rgba8::new(0, 0, 0, 255))).unwrap();
    let custom = Rgba8::new(0x22, 0x33, 0x44, 0x55);
    let mut mounted = Mounted::new(driver, move |_| color_picker(color).presets([custom]).test_id("color").label("Accent color"));
    assert!(tap(&mut mounted, "color"));
    mounted.focus_is("color-hex");
    let editor = mounted.tree().editor(mounted.node("color-hex")).unwrap();
    let replacement = Some(0..editor.rope().len());
    let event = EditorEvent::Edit {
        session: EditorSession::active(mounted.tree()).unwrap().id(),
        expected_rev: editor.document_rev(),
        edit: octara::TextEdit::Insert { text: "#0f8".into(), replacement },
    };
    assert!(mounted.driver.dispatch(mounted.id, Input::Editor(event)).unwrap().handled);
    assert!(mounted.key(Key::Enter));
    assert_eq!(value(&mounted, "color"), "#00FF88");
    assert!(tap(&mut mounted, "color-swatch-0"));
    assert_eq!(mounted.update(|w| w.get(color)), custom);
    assert!(mounted.a11y("color-red", A11yAction::Focus));
    assert!(mounted.key(Key::Up));
    assert_eq!(value(&mounted, "color"), "#23334455");
}

#[test]
fn form_orders_errors_focuses_the_first_invalid_and_cancels_stale_async_validation() {
    let mut driver = HeadlessDriver::default();
    let (name, code, submitted) = driver.app_mut().build(|b| (b.signal(String::new()), b.signal(String::new()), b.signal(0))).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let schema = headless::input::form::Form::new()
            .field(
                FormField::new("name", "Name", name.into())
                    .validate(|value: &String| if value.trim().is_empty() { Err("Enter a name".into()) } else { Ok(()) }),
            )
            .field(
                FormField::new("code", "Code", code.into())
                    .validate(|value: &String| if value.len() < 3 { Err("Enter three characters".into()) } else { Ok(()) })
                    .validate_async(|value, task| async move {
                        task.sleep(Duration::from_secs(1)).await;
                        if value == "old" { Err("Code expired".into()) } else { Ok(()) }
                    }),
            );
        let state = FormState::new(b, schema);
        let name = form_field(state).test_id("name").label("Name").control(text_field(name.into()).build());
        let code = form_field(state).test_id("code").label("Code").control(text_field(code.into()).build());
        let submit = form_submit(state)
            .content(row().test_id("submit").child(text("Submit")))
            .on_valid(move |w| w.update(submitted, |count| *count += 1));
        form(state).test_id("profile").content(col().child(name).child(code).child(submit))
    });

    assert!(mounted.a11y("submit", A11yAction::Press));
    mounted.focus_is("name");
    assert_eq!(mounted.tree().semantics(mounted.node("name")).unwrap().invalid, Some(true));
    assert_eq!(mounted.tree().semantics(mounted.node("code")).unwrap().invalid, Some(true));
    mounted.commit("Alex");
    assert_eq!(mounted.tree().semantics(mounted.node("name")).unwrap().invalid, Some(false));
    assert!(mounted.a11y("submit", A11yAction::Press));
    mounted.focus_is("code");
    mounted.commit("old");
    assert!(mounted.tree().test_ids("profile-errors").is_empty());
    assert!(mounted.a11y("submit", A11yAction::Press));
    assert!(!mounted.a11y("submit", A11yAction::Press));
    mounted.driver.advance_to(Duration::from_secs(1)).unwrap();
    mounted.focus_is("code");
    assert_eq!(mounted.tree().semantics(mounted.node("code")).unwrap().invalid, Some(true));

    assert!(mounted.a11y("submit", A11yAction::Press));
    mounted.update(|w| w.set(code, "new".to_owned()));
    assert!(mounted.a11y("submit", A11yAction::Press));
    mounted.driver.advance_to(Duration::from_secs(2)).unwrap();
    assert_eq!(mounted.update(|w| w.get(submitted)), 1);
    assert!(mounted.tree().test_ids("profile-errors").is_empty());
}
