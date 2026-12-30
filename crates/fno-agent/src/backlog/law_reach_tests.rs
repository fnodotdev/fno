use super::*;
use serde_json::json;

#[test]
fn a_hold_on_another_pr_is_not_near() {
    let text =
        "pr-hold PR 600 waits for the operator before merge while the freeze stands in force";
    let row = |id: &str, subject: &str| {
        json!({"decision_id": id, "subject": subject, "authority_source": "role",
                   "ts": "2026-11-12T08:30:14Z", "decision": text})
    };
    let idx = decision_index::Index {
        rows: vec![row("d-1", "pr-hold:599"), row("d-2", "pr-hold:600")],
        damaged: 0,
    };
    let near = near_rulings(&idx, "pr-hold:600", text, "global");
    assert_eq!(near.len(), 2);
    let ids: Vec<&str> = same_subject(near, "pr-hold:600")
        .iter()
        .map(|r| s(r, "decision_id"))
        .collect();
    assert_eq!(ids, vec!["d-2"]);
}

#[test]
fn a_contradicting_ruling_under_a_node_subject_is_near_and_must_be_named() {
    let lockstep = "fno-app versions in lockstep with fno; wire compatibility is read from the server's .ver sidecar";
    let row = |id: &str, subject: &str, authority: &str, scope: Option<&str>, text: &str| {
        json!({"decision_id": id, "subject": subject, "authority_source": authority,
                   "scope": scope, "ts": "2026-11-12T08:30:14Z", "decision": text})
    };
    let idx = decision_index::Index {
        rows: vec![
            row("d-afb64731", "x-dddd", "role", None, lockstep),
            row(
                "d-11111111",
                "merge-authority",
                "operator",
                None,
                "Merges belong to the operator",
            ),
            row(
                "d-22222222",
                "x-dddd",
                "role",
                Some("project:fno-web"),
                lockstep,
            ),
        ],
        damaged: 0,
    };
    let law = "fno-app has its own version line, starting at 0.1.0 at launch. It no longer \
             moves in lockstep with fno. Wire compatibility stays on the server .ver sidecar.";
    let near = near_rulings(&idx, "release:fno-app-version", law, "project:fno");
    let ids: Vec<&str> = near.iter().map(|r| s(r, "decision_id")).collect();
    assert_eq!(ids, vec!["d-afb64731"]);
    let refusal = unnamed_near_refusal(&near, None, &[]).expect("refuses");
    assert!(
        refusal.contains("d-afb64731") && refusal.contains("--keep"),
        "{refusal}"
    );
    assert!(unnamed_near_refusal(&near, Some("D-AFB64731"), &[]).is_none());
    assert!(unnamed_near_refusal(&near, None, &["d-afb64731".into()]).is_none());
}

#[test]
fn a_user_answer_supersedes_only_a_ruling_on_its_own_subject() {
    let text = "Allow it to merge after the refused review record on this branch";
    let row = |id: &str, subject: &str| {
        json!({"decision_id": id, "subject": subject, "authority_source": "operator",
                   "ts": "2026-12-29T06:52:46Z", "decision": text})
    };
    let pr_1909 = "review-refused:github.com/o/r#feature/x-932c";
    let idx = decision_index::Index {
        rows: vec![
            row("D4500", "review-refused:github.com/o/r#feature/x-c844"),
            row("D4401", pr_1909),
        ],
        damaged: 0,
    };
    let near = near_rulings(&idx, pr_1909, text, "global");
    assert_eq!(near.len(), 2, "both read near by words");
    let (id, warning) = user_supersede_of(&near, pr_1909, &[]);
    assert_eq!(id.as_deref(), Some("D4401"));
    let warning = warning.expect("the door warns");
    assert!(
        warning.starts_with("warning: this answer supersedes D4401")
            && warning.contains("on other subjects still stand: D4500"),
        "{warning}"
    );
    let (id, warning) = user_supersede_of(&near, pr_1909, &["D4401".into()]);
    assert_eq!(id, None, "the answer on another PR stays live");
    assert_eq!(
        warning.as_deref(),
        Some("warning: near rulings on other subjects still stand: D4500")
    );
}

#[test]
fn a_near_ruling_under_another_subject_reaches_the_lead_of_that_subject() {
    let text = "fno-app versions in lockstep with fno; wire compatibility is read from the server's .ver sidecar";
    let row = |id: &str, subject: &str| {
        json!({"decision_id": id, "subject": subject, "authority_source": "role",
                   "scope": "project:fno-web", "ts": "2026-11-12T08:30:14Z", "decision": text})
    };
    let idx = decision_index::Index {
        rows: vec![
            row("d-aaaaaaaa", "x-dddd"),
            row("d-bbbbbbbb", "release:fno-app"),
        ],
        damaged: 0,
    };
    let near = other_subject_near(&idx, "release:fno-app", text);
    let ids: Vec<&str> = near.iter().map(|r| s(r, "decision_id")).collect();
    assert_eq!(ids, vec!["d-aaaaaaaa"], "a different scope is still near");
}

#[test]
fn the_sweep_picks_open_word_matches_and_named_words_and_mails_only_sessions() {
    let node = |id: &str, status: &str, title: &str, lock: Option<&str>| json!({"id": id, "status": status, "title": title, "locked_by": lock});
    let crates = "Each crate carries its own version line; no lockstep";
    let session = "target-session:36675be7-6519-45df-8c7e-943731994329";
    let mut rows = vec![
        node("x-aaaa", "in_progress", crates, Some(session)),
        node("x-bbbb", "done", crates, None),
        node(
            "x-cccc",
            "in_review",
            "docs: the desktop guide",
            Some("spawn-handover:t-x"),
        ),
    ];
    rows.extend((0..20).map(|_| node("x-ffff", "ready", "paint the mux status bar", None)));
    let law = "release:fno-app-version fno-app has its own version line, no lockstep";
    let touched = touched_nodes(&rows, law, &[]);
    let ids: Vec<&str> = touched.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["x-aaaa"], "a done node is not open work");
    assert_eq!(
        touched.first().and_then(owner_session),
        Some("36675be7-6519-45df-8c7e-943731994329")
    );
    let named = touched_nodes(&rows, law, &["Desktop".to_string()]);
    let cccc = named
        .iter()
        .find(|r| r.id == "x-cccc")
        .expect("a named word sweeps");
    assert_eq!(
        owner_session(cccc),
        None,
        "a handover placeholder is no session"
    );
}
