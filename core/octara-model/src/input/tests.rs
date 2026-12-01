use super::*;
use crate::identity::{NativeId, NodeId, TreeId};
use crate::paint::Picture;
use serde::de::DeserializeOwned;

fn round_trip<T: fmt::Debug + PartialEq + Serialize + DeserializeOwned>(value: T) {
    assert_eq!(serde_json::from_str::<T>(&serde_json::to_string(&value).unwrap()).unwrap(), value);
}

#[test]
fn all_channels_round_trip_with_versioned_targets() {
    let tree = TreeId::new([1, 2], 3);
    let node = NodeId::new(41, 796).unwrap();
    let target = TargetGuard::for_node(tree, node);
    round_trip(InteractionEvent::PointerDown {
        id: PointerId(4),
        kind: PointerKind::Touch,
        target: ContactTarget { hit: target, action: Some(target) },
        pos: Point::new(5.0, 6.0),
        button: Button::Primary,
        mods: Modifiers::SHIFT,
    });
    let session = EditorSessionId { tree, node, session_gen: 7 };
    let event = EditorEvent::Edit {
        session,
        expected_rev: 8,
        edit: TextEdit::Mark {
            text: "漢字".into(),
            selection: Some(std::ops::Range { start: 6, end: 3 }),
            replacement: Some(0..3),
            clauses: Default::default(),
        },
    };
    assert_eq!(event.session(), session);
    assert_eq!(event.expected_rev(), 8);
    assert!(!format!("{event:?}").contains("漢字"));
    round_trip(event);
    round_trip(HostReply::NativeSnapshot {
        request: NativeSnapshotRequest { epoch: Default::default(), tree, id: NativeId::from(node), request: 9 },
        snapshot: Ok(NativeSnapshot { picture: Picture::new(1, 1, vec![50, 100, 150, 255]).unwrap(), misses: vec![] }),
    });
}

#[test]
fn chord_preserves_the_literal_plus_key() {
    let chord: Chord = "mod+shift++".parse().unwrap();
    assert_eq!(chord.key, Key::Char('+'));
    assert!(chord.platform_mod);
    assert_eq!(chord.modifiers, Modifiers::SHIFT);
    assert_eq!(chord.to_string().parse::<Chord>().unwrap(), chord);
}

#[test]
fn gestures_round_trip_on_the_interaction_channel() {
    let point = Point::new(5.0, 6.0);
    for event in [
        GestureEvent::Pinch { phase: GesturePhase::Changed, scale: 1.5, delta_scale: 1.25, anchor: point, modifiers: Modifiers::CTRL },
        GestureEvent::Rotate { phase: GesturePhase::Ended, radians: 1.0, delta_radians: 0.0, anchor: point, modifiers: Modifiers::META },
        GestureEvent::LongPress { phase: GesturePhase::Cancelled, position: point, pointer: PointerKind::Pen },
        GestureEvent::DoubleTap { position: point, pointer: PointerKind::Touch },
    ] {
        round_trip(InteractionEvent::Gesture(event));
    }
}
