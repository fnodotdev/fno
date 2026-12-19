use super::*;
use serde_json::json;

#[test]
fn notification_message_and_postmodelswitch_axes_ride() {
    let n = normalize(
        "Notification",
        &json!({"session_id": "s1", "message": "waiting on permission to run rm"}),
    );
    assert_eq!(n.session_id, "s1");
    assert_eq!(n.message, "waiting on permission to run rm");

    // A bare-string effort rides (the shell producer's string-effort case).
    let m = normalize(
        "PostModelSwitch",
        &json!({"session_id": "s1", "to_model": "glm-5.3[1m]", "effort": "high"}),
    );
    assert_eq!(m.model, "glm-5.3[1m]");
    assert_eq!(m.effort, "high");

    // The {"level": ...} object spelling too.
    let o = normalize(
        "PostModelSwitch",
        &json!({"session_id": "s1", "to_model": "glm-5.3[1m]", "effort": {"level": "xhigh"}}),
    );
    assert_eq!(o.effort, "xhigh");

    // No effort object: the field stays empty, the daemon-side row effort
    // is left to the axis that actually owns it.
    let none = normalize(
        "UserPromptSubmit",
        &json!({"session_id": "s1", "prompt": "go"}),
    );
    assert_eq!(none.effort, "");
    assert_eq!(none.model, "");
}
