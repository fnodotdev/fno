use super::*;
#[test]
fn evals_profile_uses_local_evidence_preserves_user_values_and_keeps_identity_stable() {
    let tmp = tempfile::tempdir().unwrap();
    let usage = json!({"typed_turns":{"2026-11-01|claude|m":20,"2026-11-01|codex|m":10},"seat_turns":{"2026-11-01|worker":30}});
    let domains = ["code".to_string()];
    let decisions = [
        json!({"question":"Approve the visual changes?","decision":"approved","subject":"visual approval PR 7 at abc"}),
    ];
    let first = refresh(
        tmp.path(),
        &usage,
        &domains,
        &decisions,
        Some(("experience_band", "expert")),
    )
    .unwrap();
    let id = first["id"].as_str().unwrap();
    let second = refresh(tmp.path(), &usage, &domains, &decisions, None).unwrap();
    assert_eq!(second["id"], id);
    assert_eq!(
        second["fields"]["experience_band"],
        json!({"value":"expert","basis":"user_set"})
    );
    assert_eq!(second["fields"]["role"]["value"], "worker");
    assert_eq!(second["fields"]["domain"]["value"], "code");
    assert_eq!(second["fields"]["build_mode"]["value"], "multi_harness");
    assert!(second["fields"]["verification_capacity"]["value"].is_string());
    assert!(second["fields"]["question_tolerance"]["value"].is_string());
    let other = tempfile::tempdir().unwrap();
    let other_profile = refresh(other.path(), &json!({}), &[], &[], None).unwrap();
    assert_ne!(other_profile["id"], id);
    assert_eq!(
        other_profile["fields"]["experience_band"]["basis"],
        "unmeasured"
    );
    assert!(refresh(
        tmp.path(),
        &usage,
        &domains,
        &decisions,
        Some(("unknown_field", "x"))
    )
    .is_err());
}
