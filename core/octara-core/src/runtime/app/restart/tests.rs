use super::RestartState;
use serde_json::{from_value, json, to_value};

#[test]
fn restart_wire_roundtrips_with_and_without_dev_state() {
    let old = json!({
        "state_schema": "v1",
        "values": {},
        "window_geometry": {},
        "normal_window_geometry": {}
    });
    let saved: RestartState = from_value(old.clone()).unwrap();
    assert!(saved.dev.is_none());
    assert_eq!(to_value(saved).unwrap(), old);

    // A release CLI must preserve the transient data when relaunching a debug app.
    let mut new = old;
    new["dev"] = json!({
        "windows": {},
        "single_window": {
            "scroll": [{"node": {"id": "port"}, "offset": {"x": 12.0, "y": 43.0}}],
            "focus": {"node": {"test_id": "draft"}, "visible": true, "selection": {"bytes": 12, "offsets": [7, 3]}}
        }
    });
    let saved: RestartState = from_value(new.clone()).unwrap();
    assert!(saved.dev.is_some());
    assert_eq!(to_value(saved).unwrap(), new);
}
