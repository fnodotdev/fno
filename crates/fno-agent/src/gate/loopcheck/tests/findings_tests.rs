use super::*;

/// AC1: the parse table covers every recognized badge level, blocking
/// and advisory. Both the alt-text and badge-URL forms match; a body with no
/// recognized badge parses to None so bot chatter never gates.
#[test]
fn finding_severity_all_badge_levels() {
    // The exact markup codex emits (pinned from PR #447).
    assert_eq!(
        finding_severity("![P1 Badge](https://img.shields.io/badge/P1-orange?style=flat) Bug"),
        Some("P1")
    );
    // Alt-text only and URL only each match.
    assert_eq!(finding_severity("![P1 Badge] something"), Some("P1"));
    assert_eq!(
        finding_severity("see https://img.shields.io/badge/P1-orange"),
        Some("P1")
    );
    // advisory levels carry the same answer duty.
    assert_eq!(
        finding_severity("![P2 Badge](https://img.shields.io/badge/P2-yellow) nit"),
        Some("P2")
    );
    assert_eq!(
        finding_severity(
            "![medium](https://www.gstatic.com/codereviewagent/medium-priority.svg) nit"
        ),
        Some("medium")
    );
    assert_eq!(finding_severity("plain text, no badge"), None);
    widened_arms_select_human_lane_and_exclude_author();
}

/// sigma-review: a finding row with a missing id is SKIPPED
/// (under-block per locked decision 4), never pooled on a default id

/// sigma-review: a finding row with a missing id is SKIPPED
/// (under-block per locked decision 4), never pooled on a default id
/// where one stray reply could clear multiple findings.
#[test]
fn finding_missing_id_skipped_not_pooled() {
    let no_id = serde_json::json!({
        "in_reply_to_id": null,
        "user": {"login": "chatgpt-codex-connector[bot]"},
        "body": "![P1 Badge](https://img.shields.io/badge/P1-orange) idless",
        "path": "src/z.rs", "line": 3,
        "created_at": "2026-06-05T01:05:00Z"
    });
    let real = finding_comment(
        100,
        "![P1 Badge](https://img.shields.io/badge/P1-orange) real",
        "2026-06-05T01:10:00Z",
    );
    // A stray reply keyed to id 0 must not ack anything.
    let stray = reply_comment(
        101,
        0,
        "bllshttng",
        "wontfix: stray",
        "2026-06-05T01:20:00Z",
    );
    let comments = vec![no_id, real, stray];
    let (_, unaddressed) = compute_unaddressed_findings(&comments, &[], &req_vec(), &[], None, &[]);
    assert_eq!(unaddressed.len(), 1, "only the real finding remains");
    assert_eq!(unaddressed[0].id, 100);
}

/// AC2/AC3: the widened collector's selection contract (a row of
/// `finding_severity_all_badge_levels` under the G3 cap). A root comment
/// collects when its author is a bot with a badge (any level), a lane
/// identity, or a human; the author's own root comments never collect; a
/// non-union bot without a badge never collects.
fn widened_arms_select_human_lane_and_exclude_author() {
    let human = serde_json::json!({
        "id": 200, "in_reply_to_id": null,
        "user": {"login": "jason-noah-choi"},
        "body": "this name is wrong on the empty path",
        "path": "src/y.rs", "line": 7,
        "created_at": "2026-06-05T01:12:00Z"
    });
    let lane = serde_json::json!({
        "id": 201, "in_reply_to_id": null,
        "user": {"login": "fno-peer-mirror"},
        "body": "peer review: tighten this loop",
        "path": "src/y.rs", "line": 9,
        "created_at": "2026-06-05T01:13:00Z"
    });
    let author_note = serde_json::json!({
        "id": 202, "in_reply_to_id": null,
        "user": {"login": "pr-author"},
        "body": "noting the follow-up here",
        "path": "src/y.rs", "line": 11,
        "created_at": "2026-06-05T01:14:00Z"
    });
    let outsider_bot = serde_json::json!({
        "id": 203, "in_reply_to_id": null,
        "user": {"login": "github-actions[bot]"},
        "body": "deploy finished",
        "path": "src/y.rs", "line": 13,
        "created_at": "2026-06-05T01:15:00Z"
    });
    let comments = vec![human, lane, author_note, outsider_bot];
    let (_, unaddressed) = compute_unaddressed_findings(
        &comments,
        &[],
        &req_vec(),
        &[],
        Some("pr-author"),
        &["fno-peer-mirror".to_string()],
    );
    assert_eq!(
        unaddressed.len(),
        2,
        "human and lane collect; author note and outsider bot do not: {:?}",
        unaddressed
            .iter()
            .map(|f| f.author.clone())
            .collect::<Vec<_>>()
    );
    let authors: Vec<&str> = unaddressed.iter().map(|f| f.author.as_str()).collect();
    assert!(authors.contains(&"jason-noah-choi"), "human arm collects");
    assert!(authors.contains(&"fno-peer-mirror"), "lane arm collects");
    let severities: Vec<&str> = unaddressed.iter().map(|f| f.severity).collect();
    assert!(
        severities.iter().all(|s| *s == "comment"),
        "badge-less arms carry the comment severity: {:?}",
        severities
    );
}
