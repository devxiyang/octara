use super::*;
use octara_core::model::ask::{ServiceId, ServiceOutcome, ServiceRequest};
use octara_inspect::replay::{Channel, Event, Replay, Step};

fn editor_window(driver: &mut HeadlessDriver, secure: bool) -> WindowId {
    let id = driver
        .app_mut()
        .open_window(options(), move |cx| {
            let value = cx.signal("initial".to_owned());
            vstack().child(input().secure(secure).value(value).test_id("field").on_input(move |w, text| w.set(value, text.into())))
        })
        .unwrap();
    let field = target(driver, id, "field");
    handled(driver, id, field, AgentAction::Focus);
    id
}

fn record_input(replay: &mut Replay, driver: &mut HeadlessDriver, id: WindowId, input: Input) {
    replay.record_input(driver.app(), id, &input);
    driver.dispatch(id, input).unwrap();
}

#[test]
fn input_and_agent_recording_replays_to_identical_receipts_and_geometry() {
    let mut original = driver();
    let id = editor_window(&mut original, false);
    let mut recording = Replay::new([11, 29]);
    record_input(&mut recording, &mut original, id, Input::Interaction(InteractionEvent::WindowActive(true)));
    let editor = active_editor(&mut original, id);
    let event = EditorEvent::Edit {
        session: editor.session,
        expected_rev: editor.document_rev,
        edit: TextEdit::Insert { text: "日本".into(), replacement: Some(0..7) },
    };
    record_input(&mut recording, &mut original, id, Input::Editor(event));
    let viewport = WindowViewport { size: Size::new(170.0, 90.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    record_input(&mut recording, &mut original, id, Input::Host(HostReply::ViewportChanged(viewport.clone())));
    record_input(
        &mut recording,
        &mut original,
        id,
        Input::System(SystemEvent::MemoryPressure(octara_core::model::memory::MemoryPressure::Normal)),
    );
    let request = AgentRequest::new(Some(id), AgentCommand::AdvanceClock { ms: 7 });
    recording.record_request(original.app(), &request);
    let expected = original.execute(request);
    assert!(expected.ok && expected.progress.settled, "{expected:?}");
    let window = original.app().runtime().window(id).unwrap();
    assert_eq!(window.options().viewport, viewport);
    assert_eq!(expected.progress.committed_frame, window.last_commit().unwrap().frame);
    assert!(expected.progress.presented_frame.is_none());

    let serialized = serde_json::to_vec(&recording).unwrap();
    let recording: Replay = serde_json::from_slice(&serialized).unwrap();
    let mut fresh = driver();
    assert_eq!(editor_window(&mut fresh, false), id);
    let steps = fresh.replay(&recording).unwrap();
    assert_eq!(steps.last(), Some(&Step::Agent(Box::new(expected))));
    assert_eq!(observe(&mut original, id), observe(&mut fresh, id));
    assert_eq!(fresh.app().runtime().now().as_millis(), 7);
}

#[test]
fn replay_redacts_password_keys_and_edits_and_private_platform_data() {
    let mut driver = driver();
    let id = editor_window(&mut driver, true);
    let session = active_editor(&mut driver, id);
    assert!(session.secure && session.value.is_none() && session.selection.is_none());
    let mut recording = Replay::new([11, 29]);
    let editor = EditorEvent::Edit {
        session: session.session,
        expected_rev: session.document_rev,
        edit: octara::TextEdit::Insert { text: "secure-recording-token".into(), replacement: None },
    };
    recording.record_input(driver.app(), id, &Input::Editor(editor.clone()));
    recording.record_input(
        driver.app(),
        id,
        &Input::Interaction(InteractionEvent::Key(KeyEvent::new(Key::Char('🦑'), Modifiers::empty()))),
    );
    let items = vec![
        ClipboardItem::Text("private clipboard token".into()),
        ClipboardItem::Files(vec!["/private/clipboard/token".into()]),
        ClipboardItem::Image { media_type: "image/png".into(), bytes: vec![111, 247, 32, 19] },
    ];
    recording.record_input(
        driver.app(),
        id,
        &Input::Host(HostReply::ServiceReply { id: ServiceId(1), outcome: ServiceOutcome::Clipboard(items.clone()) }),
    );
    let command = HostCommand::Service { window: id, id: ServiceId(1), request: ServiceRequest::WriteClipboard { items: items.clone() } };
    let paste = HostReply::Paste(PasteEvent { items });
    recording.record_input(driver.app(), id, &Input::Host(paste.clone()));
    recording.record_input(
        driver.app(),
        id,
        &Input::Host(HostReply::ServiceReply {
            id: ServiceId(2),
            outcome: ServiceOutcome::Clipboard(vec![ClipboardItem::Files(vec!["/private/path/token".into()])]),
        }),
    );
    let window = target(&driver, id, "field");
    recording.record_input(
        driver.app(),
        id,
        &Input::Host(HostReply::FilesDropped {
            target: window,
            files: vec![DroppedFile::Path("/private/drop/token".into()), DroppedFile::Name("private browser filename".into())],
        }),
    );
    let url = SystemEvent::OpenUrl(UrlPayload::new("app://open?token=private-route", UrlSource::Platform).unwrap());
    recording.record_input(driver.app(), id, &Input::System(url.clone()));
    recording.record_request(
        driver.app(),
        &AgentRequest::new(Some(id), AgentCommand::Act { target: window, action: AgentAction::Editor { event: editor.into() } }),
    );

    recording.record_input(
        driver.app(),
        id,
        &Input::Host(HostReply::SemanticAction { target: window, action: SemanticAction::SetText("secret host intent".into()) }),
    );
    recording.record_request(
        driver.app(),
        &AgentRequest::new(
            Some(id),
            AgentCommand::Act {
                target: window,
                action: AgentAction::Semantic { action: SemanticAction::SetText("secret agent intent".into()) },
            },
        ),
    );

    let channels = recording
        .entries()
        .iter()
        .map(|entry| match entry.event {
            Event::Redacted(channel) => channel,
            ref event => panic!("private input entered the recording: {event:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        channels,
        [
            Channel::Editor,
            Channel::Interaction,
            Channel::Host,
            Channel::Host,
            Channel::Host,
            Channel::Host,
            Channel::System,
            Channel::Agent,
            Channel::Host,
            Channel::Agent,
        ]
    );
    let serialized = serde_json::to_string(&recording).unwrap();
    let debug = format!("{paste:?}\n{command:?}\n{url:?}").replace(' ', "");
    for token in [
        "secure-recording-token",
        "🦑",
        "private clipboard token",
        "/private/clipboard/token",
        "[111,247,32,19]",
        "/private/path/token",
        "/private/drop/token",
        "private browser filename",
        "private-route",
        "secret host intent",
        "secret agent intent",
    ] {
        assert!(!serialized.contains(token));
        assert!(!debug.contains(&token.replace(' ', "")));
    }
    let replayed = driver.replay(&recording).unwrap();
    assert_eq!(replayed, channels.into_iter().map(Step::Redacted).collect::<Vec<_>>());
}

#[test]
fn request_receipts_reject_cross_window_guards_and_report_current_progress() {
    let mut driver = driver();
    let one = editor_window(&mut driver, false);
    let two = editor_window(&mut driver, false);
    let victim = target(&driver, one, "field");
    let one_progress = run(&mut driver, one, AgentCommand::Observe).progress;
    let list = driver.execute(AgentRequest::new(None, AgentCommand::ListWindows));
    assert_eq!(list.windows.unwrap().len(), 2);
    let refused = act(&mut driver, two, victim, AgentAction::Focus);
    assert!(!refused.ok);
    let json = serde_json::to_value(&refused).unwrap();
    assert_eq!(json["protocol"], "octara.inspect/1");
    assert_eq!(json["delivery"], "refused");
    assert_eq!(json["code"], "STALE_TARGET");
    assert_eq!(run(&mut driver, one, AgentCommand::Observe).progress, one_progress);
    assert!(run(&mut driver, two, AgentCommand::SetPicking { enabled: true }).ok);
    assert!(observe(&mut driver, two).picking);
    assert!(!observe(&mut driver, one).picking);
    driver.app_mut().close_window(one).unwrap();
    let stale = driver.execute(AgentRequest::new(None, AgentCommand::Act { target: victim, action: AgentAction::Focus }));
    assert_eq!(stale.code.as_deref(), Some("STALE_TARGET"));
}

#[test]
fn text_reveal_replays_to_identical_clock_receipts() {
    fn open(driver: &mut HeadlessDriver) -> WindowId {
        driver
            .app_mut()
            .open_window(options(), |_| {
                vstack().child(text("Aé • Octara").text_reveal(TextReveal::new(
                    TextRevealKind::Gradient { trail_bytes: 6, tint: Some(Color::WHITE.into()), glide_bytes_per_sec: 48.0 },
                    "Aé • Octara".len(),
                    false,
                )))
            })
            .unwrap()
    }

    let mut original = driver();
    let id = open(&mut original);
    let mut recording = Replay::new([11, 29]);
    let mut expected = Vec::new();
    for ms in [0, 125, 250] {
        let request = AgentRequest::new(Some(id), AgentCommand::AdvanceClock { ms });
        recording.record_request(original.app(), &request);
        let receipt = original.execute(request);
        assert!(receipt.ok && receipt.progress.settled);
        expected.push(Step::Agent(Box::new(receipt)));
    }
    assert_eq!(original.app().runtime().now(), Duration::from_millis(375));

    let mut fresh = driver();
    assert_eq!(open(&mut fresh), id);
    let wire = serde_json::to_vec(&recording).unwrap();
    let recording = serde_json::from_slice::<Replay>(&wire).unwrap();
    assert_eq!(fresh.replay(&recording).unwrap(), expected);
}
