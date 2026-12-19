use super::*;
use serde_json::json;

fn projects() -> HashMap<String, String> {
    [("alpha", "alpha"), ("a", "alpha"), ("beta", "beta")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn graph() -> Vec<Value> {
    vec![
        json!({"id": "e-1", "type": "epic", "project": "alpha"}),
        json!({"id": "e-2", "type": "epic", "project": "a"}),
        json!({"id": "e-3", "type": "epic", "project": "beta"}),
    ]
}

fn contains(outer: &str, inner: &str) -> bool {
    let rows = graph();
    let entry_of = |id: &str| rows.iter().find(|e| e["id"] == id);
    scope_contains(outer, inner, &entry_of, &projects())
}

#[test]
fn containment_holds_across_the_ladder_and_through_aliases() {
    assert!(contains("alpha,beta", "alpha")); // project in portfolio
    assert!(contains("alpha", "e-1")); // epic in its project
    assert!(contains("alpha", "e-2")); // epic filed under the alias
    assert!(contains("alpha,beta", "e-3"));
    assert!(!contains("beta", "e-1")); // epic of another project
    assert!(!contains("alpha", "alpha")); // a peer, not below
    assert!(contains("a,beta", "alpha")); // aliases normalize
    assert!(contains("e-1,e-2", "e-1")); // a set holds each member
    assert!(!contains("e-2,e-1", "e-1,e-2")); // a peer set
    assert!(!contains("e-1", "e-1,e-2")); // narrower holds less
    assert!(contains("alpha", "e-1,e-2")); // every member in alpha
    assert!(!contains("alpha", "e-1,e-3")); // spans two projects
    assert!(!contains("alpha", "e-ghost")); // unknown node
}

fn check(caller: Value, requested: &str, succession: bool) -> Option<String> {
    let answer = role_grant_kind(&json!({
        "op": "check", "requested": requested, "caller": caller,
        "allow_succession": succession, "allow_terminal_recovery": false,
        "projects": projects(), "entries": graph(),
    }))
    .unwrap();
    answer["refusal"].as_str().map(str::to_string)
}

#[test]
fn the_grant_check_admits_only_what_the_grantor_holds() {
    let agent =
        |status: &str, scope: &str| json!({"kind": "agent", "status": status, "role_scope": scope});
    assert_eq!(check(json!({"kind": "human"}), "anything", false), None);
    assert_eq!(check(agent("busy", "alpha,beta"), "e-1", false), None);
    let outside = check(agent("busy", "beta"), "e-1", false).unwrap();
    assert!(outside.contains("neither contains nor equals"), "{outside}");
    let peer = check(agent("busy", "a"), "alpha", false).unwrap();
    assert!(peer.contains("`--hand-off`"), "{peer}");
    assert_eq!(check(agent("busy", "a"), "alpha", true), None);
    let unpromoted = check(agent("idle", ""), "e-1", false).unwrap();
    assert!(unpromoted.contains("holds none"), "{unpromoted}");
    // Level 0 grants outside its own scope; level 1 on the same facts does not.
    let at = |level: u32| json!({"kind": "agent", "status": "busy", "role_scope": "beta", "role_level": level});
    assert_eq!(check(at(0), "e-1", false), None);
    assert!(check(at(1), "e-1", false)
        .unwrap()
        .contains("neither contains nor equals"));
    let named = check(
        json!({"kind": "agent", "status": "idle", "role_scope": "",
                "identity": "registry row w (codex session 01a19918)",
                "user_strip": "env -u CODEX_THREAD_ID "}),
        "e-1",
        false,
    )
    .unwrap();
    assert!(
        named.contains("registry row w (codex session 01a19918)"),
        "{named}"
    );
    assert!(
        named.contains("env -u CODEX_THREAD_ID fno agent hq promote <handle> --scope e-1"),
        "{named}"
    );
    let dead = check(agent("exited", "alpha"), "e-1", false).unwrap();
    assert!(dead.contains("'exited', which is terminal"), "{dead}");
    for kind in ["unreadable", "unregistered", "bogus"] {
        let refused = check(json!({"kind": kind}), "e-1", false).unwrap();
        assert!(
            refused.starts_with("cannot verify the grantor's authority"),
            "{refused}"
        );
    }
    let unproven = check(
        json!({"kind": "unproven",
                "reason": "stdin is not a terminal"}),
        "e-1",
        false,
    )
    .unwrap();
    assert!(
        unproven.starts_with("cannot verify the grantor's authority"),
        "{unproven}"
    );
    assert!(unproven.contains("stdin is not a terminal"), "{unproven}");
    assert!(
        unproven.contains("not read as an attended human"),
        "{unproven}"
    );
}
