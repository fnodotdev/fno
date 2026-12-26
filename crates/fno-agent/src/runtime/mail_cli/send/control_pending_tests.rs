use super::*;
use crate::claims::EnvVarGuard;

/// A control body durably appended must stamp the recipient's
/// `control-pending/<form>.flag`: the PreToolUse tool-boundary drain's only
/// way to learn there is something to land mid-turn. An ordinary body must
/// not stamp it, so prompt-boundary delivery keeps owning that lane.
#[test]
fn write_durable_thread_stamps_control_pending_only_for_control_bodies() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let _bus = EnvVarGuard::set("FNO_BUS_DIR", scratch.path().to_str().unwrap());
    let flag = scratch
        .path()
        .join("control-pending")
        .join("recipient-abc.flag");

    write_durable_thread(
        "recipient-abc",
        "sender-a",
        "send",
        "control: stop and wait",
        "msg-control",
        None,
        None,
        None,
        None,
        None,
        "owner",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        flag.exists(),
        "a control body must stamp the recipient's control-pending flag"
    );

    std::fs::remove_file(&flag).unwrap();
    write_durable_thread(
        "recipient-abc",
        "sender-a",
        "send",
        "an ordinary status update",
        "msg-ordinary",
        None,
        None,
        None,
        None,
        None,
        "owner",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        !flag.exists(),
        "an ordinary body must not stamp the control-pending flag"
    );
}
