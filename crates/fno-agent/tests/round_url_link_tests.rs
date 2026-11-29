//! The posted review round's link contract, exercised through the public
//! gate doors: a landed round carries and journals its GitHub `html_url`,
//! and the reviewed-at line links the posted round for its branch and head.

use fno_agent::gate::publish_review::{publish_round, Gh, GhOut};
use fno_agent::gate::review_summary::summary_line;
use serde_json::{json, Value};
use std::path::PathBuf;

struct GhFake {
    answers: std::sync::Mutex<Vec<GhOut>>,
}

impl GhFake {
    fn new(answers: Vec<GhOut>) -> Self {
        Self {
            answers: std::sync::Mutex::new(answers),
        }
    }
}

impl Gh for GhFake {
    fn run(&self, _args: &[String], _token: Option<&str>, _cwd: &std::path::Path) -> GhOut {
        self.answers
            .lock()
            .expect("the fake's queue locks")
            .pop()
            .expect("the fixture queued one answer per call")
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-round-url-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the temp dir creates");
    dir
}

/// The posted round carries its own link: the POST response's html_url
/// lands on the answer and one review_posted row lands in the journal.
#[test]
fn a_posted_round_journals_the_review_url() {
    let dir = temp_dir("posted");
    let journal = dir.join("events.jsonl");
    std::fs::write(
        &journal,
        "{\"type\":\"review_attestation\",\"ts\":\"2026-11-07T10:00:00Z\",\"data\":{\"reviewer\":\"code-review\",\"head_sha\":\"head1\",\"verdict\":\"pass\",\"branch\":\"feat/x\",\"findings\":[]}}\n",
    )
    .expect("the fixture writes");
    let view = GhOut {
        ok: true,
        code: 0,
        stdout: r#"{"number": 931, "headRefOid": "head1", "headRefName": "feat/x", "url": "https://github.com/o/r/pull/931"}"#.to_string(),
        stderr: String::new(),
    };
    let list = GhOut {
        ok: true,
        code: 0,
        stdout: "[]".to_string(),
        stderr: String::new(),
    };
    let post = GhOut {
        ok: true,
        code: 0,
        stdout: r#"{"id": 1, "html_url": "https://github.com/o/r/pull/931#pullrequestreview-1"}"#
            .to_string(),
        stderr: String::new(),
    };
    let fake = GhFake::new(vec![post, list, view]);
    let answer = publish_round(
        &json!({"pr_number": 931, "cwd": dir.to_string_lossy()}),
        &fake,
        &[journal.clone()],
    );
    assert_eq!(answer.status, "posted");
    assert_eq!(
        answer.review_url.as_deref(),
        Some("https://github.com/o/r/pull/931#pullrequestreview-1")
    );
    let text = fno_agent::runtime::event_store::journal_text(&journal, &["review_posted"]);
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    assert_eq!(rows.len(), 1);
    let data = rows
        .first()
        .and_then(|v| v.pointer("/data"))
        .expect("the posted row carries data");
    assert_eq!(
        data.pointer("/review_url").and_then(Value::as_str),
        Some("https://github.com/o/r/pull/931#pullrequestreview-1")
    );
    assert_eq!(
        data.pointer("/branch").and_then(Value::as_str),
        Some("feat/x")
    );
    assert_eq!(
        data.pointer("/head_sha").and_then(Value::as_str),
        Some("head1")
    );
}

/// The withhold arm: a skip never invents a link and never appends a row.
#[test]
fn a_round_skip_journals_nothing() {
    let dir = temp_dir("skip");
    let journal = dir.join("events.jsonl");
    std::fs::write(&journal, "not json\n").expect("the fixture writes");
    // The gate reads the PR before the journal: a failing view answers the
    // skip, the way a real gh outage would.
    let fail = GhOut {
        ok: false,
        code: 1,
        stdout: String::new(),
        stderr: "gh-fake: the view refuses".to_string(),
    };
    let fake = GhFake::new(vec![fail]);
    // The store family is shared, so emptiness is not the observable: the
    // skip appends nothing, and the row count must not move.
    let before = fno_agent::runtime::event_store::journal_text(&journal, &["review_posted"])
        .lines()
        .count();
    let answer = publish_round(
        &json!({"pr_number": 931, "cwd": dir.to_string_lossy()}),
        &fake,
        &[journal.clone()],
    );
    assert_eq!(answer.status, "skipped");
    assert!(answer.review_url.is_none());
    let after = fno_agent::runtime::event_store::journal_text(&journal, &["review_posted"])
        .lines()
        .count();
    assert_eq!(after, before);
}

fn posted_row(branch: &str, head: &str, url: &str) -> String {
    format!(
        r#"{{"type":"review_posted","ts":"2026-11-07T10:00:00Z","data":{{"branch":"{branch}","head_sha":"{head}","pr_head":"{head}","pr_number":9,"review_url":"{url}","source":"publish_round"}}}}"#
    )
}

fn attestation(branch: &str, head: &str) -> String {
    format!(
        r#"{{"type":"review_attestation","ts":"2026-11-07T10:00:00Z","data":{{"branch":"{branch}","head_sha":"{head}","verdict":"pass","review_round":1,"findings_blocking":0,"findings_nonblocking":0}}}}"#
    )
}

/// The link suffix: a review_posted row at this branch and head appends
/// ` (review <url>)`; a row at another head appends nothing; and the line
/// keeps today's shape with no posted row at all.
#[test]
fn summary_line_links_the_posted_review() {
    let stale = format!(
        "{}\n{}\n",
        attestation("feature/x", "bbb2222"),
        posted_row(
            "feature/x",
            "bbb2209",
            "https://github.com/o/r/pull/9#pullrequestreview-1",
        ),
    );
    assert_eq!(
        summary_line(&stale, "feature/x", "bbb2222"),
        Some("Reviewed at bbb2222: 1 rounds, 0 findings disposed.".to_string())
    );
    let posted = format!(
        "{}\n{}\n",
        attestation("feature/x", "bbb2222"),
        posted_row(
            "feature/x",
            "bbb2222",
            "https://github.com/o/r/pull/9#pullrequestreview-1",
        ),
    );
    assert_eq!(
        summary_line(&posted, "feature/x", "bbb2222"),
        Some("Reviewed at bbb2222: 1 rounds, 0 findings disposed. (review https://github.com/o/r/pull/9#pullrequestreview-1)".to_string())
    );
    let bare = format!("{}\n", attestation("feature/x", "bbb2222"));
    assert_eq!(
        summary_line(&bare, "feature/x", "bbb2222"),
        Some("Reviewed at bbb2222: 1 rounds, 0 findings disposed.".to_string())
    );
}
