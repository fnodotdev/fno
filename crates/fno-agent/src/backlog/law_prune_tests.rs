use super::*;
use serde_json::json;

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-17T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn row(subject: &str, decision: &str, ts: &str) -> Value {
    json!({"decision_id": "d-test0001", "subject": subject, "decision": decision, "ts": ts})
}

fn with_facts<R>(
    pr: Option<PrState>,
    tags: &[&str],
    closed: &[(&str, bool)],
    f: impl FnOnce(&Facts) -> R,
) -> R {
    let tags: BTreeSet<String> = tags.iter().map(|t| t.to_string()).collect();
    let closed: HashMap<String, bool> = closed.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let node_closed = |id: &str| closed.get(id).copied();
    let node_superseded = |_: &str| false;
    let pr_state = |_: &str, _: i64| pr.clone();
    f(&Facts {
        now: now(),
        node_closed: &node_closed,
        node_superseded: &node_superseded,
        pr_state: &pr_state,
        tags: &tags,
    })
}

#[test]
fn a_grant_retires_on_a_merged_pr_and_a_hold_on_an_open_one_stays() {
    let grant = row(
        "merge-grant:o/r#5@abc",
        "merge authorized",
        "2026-12-16T00:00:00Z",
    );
    let merged = Some(PrState::Merged("2026-12-16".into()));
    let got = with_facts(merged, &[], &[], |f| classify(&grant, f)).unwrap();
    assert_eq!((got.class, got.mechanical), ("pr-closed", true));
    assert!(with_facts(Some(PrState::Open), &[], &[], |f| classify(&grant, f)).is_none());
}

#[test]
fn an_unresolvable_grant_retires_by_age_only_past_the_window() {
    let young = row(
        "merge-grant:old#9@abc",
        "merge authorized",
        "2026-12-10T00:00:00Z",
    );
    let old = row(
        "merge-grant:old#9@abc",
        "merge authorized",
        "2026-11-01T00:00:00Z",
    );
    assert!(with_facts(None, &[], &[], |f| classify(&young, f)).is_none());
    let got = with_facts(None, &[], &[], |f| classify(&old, f)).unwrap();
    assert_eq!(got.class, "stale-door");
}

#[test]
fn a_freeze_lift_is_never_proposed() {
    let lift = row("merge-freeze:o/r@sha:abc", "lift", "2026-10-01T00:00:00Z");
    assert!(
        with_facts(Some(PrState::Merged("x".into())), &[], &[], |f| classify(
            &lift, f
        ))
        .is_none()
    );
}

#[test]
fn a_release_cut_retires_only_when_its_tag_exists() {
    let cut = row(
        "release:v0.0.17-cut",
        "Cut v0.0.17 from main",
        "2026-11-19T00:00:00Z",
    );
    assert!(with_facts(None, &[], &[], |f| classify(&cut, f)).is_none());
    let got = with_facts(None, &["v0.0.17"], &[], |f| classify(&cut, f)).unwrap();
    assert_eq!(got.class, "release-cut");
    let rule = row(
        "release:version-line",
        "Stay on v0.0.x",
        "2026-11-16T00:00:00Z",
    );
    assert!(with_facts(None, &["v0.0.17"], &[], |f| classify(&rule, f)).is_none());
}

#[test]
fn withdrawn_text_and_closed_nodes_retire_and_open_nodes_stay() {
    let w = row(
        "question-escalation-ladder",
        "WITHDRAWN. The user wants...",
        "2026-10-27T00:00:00Z",
    );
    assert_eq!(
        with_facts(None, &[], &[], |f| classify(&w, f))
            .unwrap()
            .class,
        "withdrawn"
    );
    let n = row(
        "role-grant:x-b2a4",
        "laura fc752c10",
        "2026-11-06T00:00:00Z",
    );
    let closed = with_facts(None, &[], &[("x-b2a4", true)], |f| classify(&n, f)).unwrap();
    assert_eq!(closed.class, "node-closed");
    assert!(with_facts(None, &[], &[("x-b2a4", false)], |f| classify(&n, f)).is_none());
    let standing = json!({
        "decision_id": "d-8e33a5c9",
        "subject": "x-8e33a5c9",
        "decision": "opt-in",
        "ts": "2026-11-04T00:00:00Z",
    });
    assert!(with_facts(None, &[], &[("x-8e33a5c9", true)], |f| classify(
        &standing, f
    ))
    .is_none());
}

#[test]
fn a_lift_row_ends_only_older_rows_of_its_own_freeze() {
    let rows = vec![
        json!({"decision_id": "a", "subject": "build-freeze-update", "decision": "allow update", "ts": "2026-10-21T00:00:00Z"}),
        json!({"decision_id": "b", "subject": "build-agent-freeze", "decision": "Lifted. Builds again.", "ts": "2026-10-30T00:00:00Z"}),
        json!({"decision_id": "c", "subject": "spawn-freeze-exception", "decision": "start x", "ts": "2026-10-25T00:00:00Z"}),
        json!({"decision_id": "d", "subject": "build-freeze-new", "decision": "later", "ts": "2026-11-02T00:00:00Z"}),
    ];
    let ids: Vec<String> = lifted_freeze_rows(&rows)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, ["a"]);
}

#[test]
fn only_ticked_lines_retire_unless_all_is_passed() {
    let file = "- [ ] D1 `s`: why one\n- [x] D2 `s`: why two\n- [X] d-abc `t`: why three\n";
    let ids: Vec<String> = ticked(file, false).into_iter().map(|(i, _)| i).collect();
    assert_eq!(ids, ["D2", "d-abc"]);
    assert_eq!(ticked(file, true).len(), 3);
    let reasons: Vec<String> = ticked(file, false).into_iter().map(|p| p.1).collect();
    assert_eq!(reasons.first().map(String::as_str), Some("why two"));
}
