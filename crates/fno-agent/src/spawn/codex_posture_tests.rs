use super::*;

/// AC1-ERR: fail closed, and say which value. An unknown half refuses
/// even though the other half parsed; no posture is guessed. fno's own
/// builtin word is the one translation: the pane lane maps it, so the
/// thread lane maps it to the same posture.
#[test]
fn refuses_rather_than_degrading_or_guessing() {
    for mode in ["accept-edits", "danger-full-access", ":never"] {
        let err = resolve_thread_posture(None, Some(mode), None)
            .expect_err("an unmappable mode must refuse");
        assert!(
            err.contains(mode),
            "refusal must name the value it could not map; got: {err}"
        );
    }
    let err = resolve_thread_posture(None, Some("full-access:never"), None)
        .expect_err("an unknown sandbox must refuse");
    assert!(err.contains("full-access"), "got: {err}");
    let err = resolve_thread_posture(None, Some("read-only:sometimes"), None)
        .expect_err("an unknown approval must refuse");
    assert!(err.contains("sometimes"), "got: {err}");
    // The sandbox half that parsed must not leak into a partial answer.
    let err = resolve_thread_posture(None, Some("workspace-write:sometimes"), None)
        .expect_err("an unknown approval must refuse");
    assert!(!err.contains("workspace-write:never"), "got: {err}");
    let err = resolve_thread_posture(Some(true), Some("full-auto"), None)
        .expect_err("two postures at once must refuse");
    assert!(err.contains("mutually exclusive"), "got: {err}");
    // The builtin word is the one translation: full access with the
    // operator's exact spelling recorded, matching the pane lane's
    // --dangerously-bypass-approvals-and-sandbox.
    let posture = resolve_thread_posture(None, Some("bypassPermissions"), None)
        .expect("the builtin word translates");
    assert!(posture.is_full_access());
    assert_eq!(posture.requested, "bypassPermissions");
    // An empty mode is UNSET, not a mode: the bool still decides.
    assert_eq!(
        resolve_thread_posture(Some(true), Some(""), None).unwrap(),
        CodexPosture::full_access()
    );
    assert_eq!(
        resolve_thread_posture(None, None, None).unwrap(),
        CodexPosture::bounded()
    );
}

/// The promoted-spawn order: an operator spelling always
/// outranks the role default; the role default applies only to a spawn
/// that named no posture at all; an unpromoted spawn keeps the bounded
/// lane default.
#[test]
fn role_posture_order_flag_outranks_role_default() {
    // An explicit bounded mode on a promoted spawn lands bounded.
    let posture = resolve_thread_posture(None, Some("workspace-write:never"), Some(1))
        .expect("explicit mode maps");
    assert!(
        !posture.is_full_access(),
        "flag must outrank the role default"
    );
    assert_eq!(posture.requested, "workspace-write:never");
    // An explicit weaker shortcut loses to nothing: it wins verbatim too.
    let posture = resolve_thread_posture(None, Some("full-auto"), Some(2)).expect("full-auto maps");
    assert!(!posture.is_full_access());
    assert_eq!(posture.approval, CodexApproval::OnFailure);
    // An explicit yolo on a promoted spawn is the same full access it
    // always meant.
    let posture = resolve_thread_posture(Some(true), None, Some(1)).expect("yolo maps");
    assert!(posture.is_full_access());
    // Level 0 is a lead rank too (L0 Chief of a portfolio).
    let posture =
        resolve_thread_posture(None, Some("read-only:never"), Some(0)).expect("mode maps");
    assert!(!posture.is_full_access());
}

#[test]
fn role_posture_order_role_default_applies_without_a_flag() {
    // A promoted spawn with no posture spelling launches full access.
    let posture = resolve_thread_posture(None, None, Some(1)).expect("role default");
    assert!(posture.is_full_access());
    assert_eq!(posture.approval, CodexApproval::Never);
    assert!(
        posture.requested.is_empty(),
        "no operator spelling to record"
    );
    // Every lead rank widens, including the portfolio level.
    assert!(resolve_thread_posture(None, None, Some(0))
        .unwrap()
        .is_full_access());
    assert!(resolve_thread_posture(None, None, Some(2))
        .unwrap()
        .is_full_access());
}

#[test]
fn role_posture_order_worker_keeps_bounded_default() {
    // No role, no flag: today's bounded lane default, unchanged.
    let posture = resolve_thread_posture(None, None, None).expect("worker default");
    assert_eq!(posture, CodexPosture::bounded());
    // The pane default answers the same split: rank widens, no rank is
    // the bounded pair.
    let tokens = codex_pane_default_tokens(Some(1)).expect("promoted pane default");
    assert_eq!(
        tokens,
        vec!["--dangerously-bypass-approvals-and-sandbox".to_string()]
    );
    let tokens = codex_pane_default_tokens(None).expect("worker pane default");
    assert!(tokens.contains(&"--sandbox".to_string()));
    assert!(tokens.contains(&"workspace-write".to_string()));
    assert!(tokens.contains(&"never".to_string()));
}
