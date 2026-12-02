use super::*;

/// The bare hand-off (`spawn --promote <scope> --hand-off`, no `--name`)
/// parses without a name: the seam skips the mint for a hand-off on
/// purpose, and the settle draw fills the name at plan. Every other
/// nameless spawn still demands a name at the parse.
#[test]
fn a_bare_hand_off_parses_without_a_name() {
    let rest: Vec<String> = ["--promote", "alpha", "--hand-off", "--print"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (method, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(method, "agent.spawn");
    assert!(params.get("name").is_none(), "the draw owns the name");
    assert_eq!(params["promote"], serde_json::json!(["alpha"]));
    assert_eq!(params["hand_off"], serde_json::json!(true));
}

#[test]
fn a_dry_run_flag_parses_into_the_spawn_params() {
    let rest: Vec<String> = ["--promote", "alpha", "--hand-off", "--dry-run"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert!(params
        .as_object()
        .is_some_and(|m| m.contains_key("dry_run")));
}

/// The equals-form incident: an owned scalar flag reached
/// the unowned-passthrough arm (it contains `=`), so `--dry-run=true`
/// rode the harness argv and the spawn LAUNCHED - the exact opposite of
/// what the caller asked. The equals form must parse like the space form.
#[test]
fn an_equals_form_dry_run_parses_into_the_spawn_params() {
    let rest: Vec<String> = ["--promote", "alpha", "--hand-off", "--dry-run=true"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    // The parse only ever inserts true, so presence pins the value.
    assert!(params
        .as_object()
        .is_some_and(|m| m.contains_key("dry_run")));
    assert!(
        !params
            .as_object()
            .is_some_and(|m| m.contains_key("harness_args")),
        "the flag must never ride the harness argv"
    );
}

#[test]
fn an_equals_form_false_scalar_parses_as_absent() {
    let rest: Vec<String> = ["--name", "w", "--dry-run=false", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert!(!params
        .as_object()
        .is_some_and(|m| m.contains_key("dry_run")));
    assert!(!params
        .as_object()
        .is_some_and(|m| m.contains_key("harness_args")));
}

#[test]
fn an_equals_form_scalar_with_a_non_bool_refuses() {
    let rest: Vec<String> = ["--name", "w", "--dry-run=maybe", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let err = build_request("spawn", &rest).unwrap_err();
    assert!(err.contains("true or false"), "got: {err}");
}

#[test]
fn an_equals_form_hand_off_parses_into_the_spawn_params() {
    let rest: Vec<String> = ["--promote", "alpha", "--hand-off=true"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(params["hand_off"], serde_json::json!(true));
    assert!(!params
        .as_object()
        .is_some_and(|m| m.contains_key("harness_args")));
}

/// The unowned-flag law keeps its edge: a foreign equals-form flag still
/// rides the harness argv verbatim, and the harness's own scalar pairs
/// forward through the harness-args arm.
#[test]
fn an_unowned_equals_form_flag_still_rides_the_harness_argv() {
    let rest: Vec<String> = ["--name", "w", "--dangerously-skip-permissions=true", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(
        params.pointer("/harness_args"),
        Some(&serde_json::json!(["--dangerously-skip-permissions=true"]))
    );
}

#[test]
fn an_explicit_spawned_by_marks_the_relay_leg() {
    // The ssh relay's carried parent edge stamps the explicit marker the
    // placement guard reads; ambient provenance never claims it.
    let rest: Vec<String> = ["--name", "quinlan@mbp3", "--spawned-by", "s-parent", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(
        params.get("spawned_by_session"),
        Some(&serde_json::json!("s-parent"))
    );
    assert_eq!(
        params.get("spawned_by_explicit"),
        Some(&serde_json::json!(true))
    );
}

#[test]
fn a_nameless_spawn_without_a_hand_off_still_refuses() {
    let err = build_request("spawn", &[]).unwrap_err();
    assert_eq!(err, "spawn needs a <name> or --name");
    let bare_hand_off: Vec<String> = ["--hand-off"].iter().map(|s| s.to_string()).collect();
    let err = build_request("spawn", &bare_hand_off).unwrap_err();
    assert_eq!(err, "spawn needs a <name> or --name");
}

#[test]
fn unowned_space_form_before_the_prompt_refuses() {
    // `spawn w --resume abc msg`: --resume in space form, before the
    // prompt, is the retired passthrough spelling (amends the passthrough
    // law): it refuses and points at the two legal forms.
    let rest: Vec<String> = ["w", "--resume", "abc", "msg"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let err = build_request("spawn", &rest).unwrap_err();
    assert!(
        err.contains("space form"),
        "the refusal names the retired spelling: {err}"
    );
}

#[test]
fn a_portal_new_spawn_parses_the_wire_key() {
    // `--portal new` asks the server for the next free index: the
    // literal rides `portal_new` so no caller ever computes an index
    // from a stale render (the portals.md repoint race). An index
    // still rides `portal`, and a word that is neither refuses with
    // the thread door's wording. The asserts walk the object's
    // entries: no string-key read, no slice indexing.
    let find = |params: &Value, key: &str| {
        params
            .as_object()
            .expect("spawn params are an object")
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    };
    let rest: Vec<String> = ["--name", "kite", "--portal", "new", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(find(&params, "portal_new"), Some(serde_json::json!(true)));
    assert_eq!(
        find(&params, "portal"),
        None,
        "no index is computed client-side"
    );
    let rest: Vec<String> = ["--name", "kite", "--portal", "2", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (_, params) = build_request("spawn", &rest).unwrap();
    assert_eq!(find(&params, "portal"), Some(serde_json::json!(2)));
    let rest: Vec<String> = ["--name", "kite", "--portal", "left", "fix"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let err = build_request("spawn", &rest).unwrap_err();
    assert_eq!(err, "--portal takes an index 0-255 or new");
}

#[test]
fn a_portal_new_thread_counts_as_a_named_portal_for_the_gates() {
    // `--portal new` satisfies the thread lane's portal gates exactly
    // like an explicit index: legal on the thread lane, a named portal
    // for the placement flags, refused on the pane lane.
    let params = serde_json::json!({"portal_new": true});
    validate_spawn_placement(&params, "bg").expect("new places on the thread lane");
    validate_spawn_placement(&params, "pane")
        .expect_err("a portal belongs to the thread lane only");
    let placed = serde_json::json!({"portal_new": true, "split": "left"});
    validate_spawn_placement(&placed, "bg").expect("new names the portal the placement flags need");
    let bare: serde_json::Value = serde_json::json!({"split": "left"});
    let err = validate_spawn_placement(&bare, "bg").unwrap_err();
    assert!(
        err.contains("--portal"),
        "a bare thread still refuses without a portal: {err}"
    );
}
