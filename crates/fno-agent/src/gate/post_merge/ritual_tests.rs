use super::LegRun;
use super::Ritual;

/// Every judgment spawn failure names its cause in the receipt, never a
/// bare "spawn-failed": the front door's diagnostic line for a nonzero
/// exit, the timeout, the refusal text, or a named marker when nothing
/// printed.
#[test]
fn judgment_failure_detail_names_the_cause() {
    let refusal = LegRun {
        code: 2,
        stdout: String::new(),
        stderr: concat!(
            "fno agent spawn: slot skip lane claude-opus-5-5 capacity=unknown (on_unknown=skip)\n",
            "fno agent spawn: every configured lane reads capacity unknown (on_unknown=skip)\n",
            "fno agent spawn: refusing; no worker launched\n",
        )
        .to_string(),
        timed_out: false,
        spawn_error: None,
    };
    let detail = Ritual::judgment_failure_detail(&refusal, "deferred=0 files=1 lines=250");
    assert!(
        detail.starts_with("spawn-failed: exit=2 "),
        "detail: {detail}"
    );
    assert!(
        detail.contains("every configured lane reads capacity unknown"),
        "detail: {detail}"
    );
    assert!(
        detail.ends_with("; deferred=0 files=1 lines=250"),
        "detail: {detail}"
    );
    assert!(
        !detail.contains("refusing; no worker launched"),
        "the epilogue names nothing: {detail}"
    );

    let timed_out = LegRun {
        code: 124,
        stdout: String::new(),
        stderr: String::new(),
        timed_out: true,
        spawn_error: None,
    };
    assert_eq!(
        Ritual::judgment_failure_detail(&timed_out, "files=1"),
        "spawn-failed: timeout; files=1"
    );

    let refused_leg_run = LegRun {
        code: 1,
        stdout: String::new(),
        stderr: String::new(),
        timed_out: false,
        spawn_error: Some("PR 42 binds no node; no pm-r worker spawned".to_string()),
    };
    assert_eq!(
        Ritual::judgment_failure_detail(&refused_leg_run, "files=1"),
        "spawn-failed: PR 42 binds no node; no pm-r worker spawned; files=1"
    );

    let silent = LegRun {
        code: 1,
        stdout: String::new(),
        stderr: String::new(),
        timed_out: false,
        spawn_error: None,
    };
    assert_eq!(
        Ritual::judgment_failure_detail(&silent, "files=1"),
        "spawn-failed: exit=1 no diagnostic printed; files=1"
    );
}
