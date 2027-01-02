use super::*;
use serde_json::json;

#[test]
fn a_stored_url_under_a_moved_repo_reads_at_its_new_home() {
    assert_eq!(
        rest_path_and_number("https://github.com/fnodotdev/fno-web/pull/368"),
        Some(("repos/footnote-sh/fno-web/pulls/368".to_string(), 368)),
    );
}

// AC-HP: a full repos/owner/repo path names its own resource, so a node
// cwd this machine never had still gets a real directory to spawn into.
#[test]
fn a_full_path_reads_with_no_node_cwd() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let missing = tmp.path().join("no-such-node-cwd");
    let missing = missing.to_str().expect("utf8 path");
    let got = gh_read_cwd("repos/o/r/pulls/333", missing).expect("a fallback cwd");
    assert!(got.is_dir());
    assert_ne!(got, std::path::Path::new(missing));
}

// AC-EDGE: a template path has no owner/repo of its own - only the node's
// own cwd can fill it from a git remote - so a missing cwd stays unreadable.
#[test]
fn a_template_path_with_a_missing_cwd_stays_unreadable() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let missing = tmp.path().join("no-such-node-cwd");
    let missing = missing.to_str().expect("utf8 path");
    assert_eq!(gh_read_cwd("repos/{owner}/{repo}/pulls/333", missing), None);
}

// A cwd this machine does have is used as-is, for either path shape.
#[test]
fn an_existing_cwd_is_used_as_is() {
    let here = std::env::current_dir().expect("a cwd");
    assert_eq!(
        gh_read_cwd("repos/o/r/pulls/1", here.to_str().unwrap()),
        Some(here.clone())
    );
    assert_eq!(
        gh_read_cwd("repos/{owner}/{repo}/pulls/1", here.to_str().unwrap()),
        Some(here)
    );
}

fn node(id: &str, pr_url: &str, merge_status: Value) -> Value {
    json!({"id": id, "pr_url": pr_url, "merge_status": merge_status})
}

#[test]
fn plan_reads_once_per_unsettled_extra_and_stamps_the_answer() {
    let entries = vec![
        node(
            "x-spec",
            "https://github.com/o/r/pull/2042",
            json!("merged"),
        ),
        json!({
            "id": "x-hold", "status": "done", "merge_status": "merged",
            "cwd": "/repo/wt",
            "sessions": [{"phase": "execute", "harness": "claude", "session_id": "s1",
                          "started_at": "2026-09-01T01:00:00Z"}],
            "additional_prs": [
                {"number": 1523, "url": "https://github.com/o/r/pull/1523"}
            ]
        }),
    ];
    let mut calls: Vec<(String, String)> = Vec::new();
    let mut read = |path: &str, cwd: &str| {
        calls.push((path.to_string(), cwd.to_string()));
        Some(PrState::Merged)
    };
    let stamps = plan_stamps(&entries, &mut read);
    assert_eq!(stamps.len(), 1);
    assert_eq!(stamps[0].node, "x-hold".to_string());
    assert_eq!(stamps[0].number, 1523);
    assert_eq!(stamps[0].merge_status, "merged");
    assert_eq!(
        stamps[0].url.as_deref(),
        Some("https://github.com/o/r/pull/1523")
    );
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0],
        ("repos/o/r/pulls/1523".to_string(), "/repo/wt".to_string())
    );
}

#[test]
fn plan_stamps_closed_and_lets_open_and_none_go() {
    let held = json!({
        "id": "x-hold", "status": "done", "merge_status": "merged",
        "cwd": "/repo/wt",
        "sessions": [{"phase": "execute", "harness": "claude",
                      "session_id": "s1", "started_at": "2026-09-01T01:00:00Z"}],
        "additional_prs": [
            {"number": 7, "url": "https://github.com/o/r/pull/7"},
            {"number": 8, "url": "https://github.com/o/r/pull/8"},
            {"number": 9, "url": "https://github.com/o/r/pull/9"}
        ]
    });
    let mut answers: HashMap<String, Option<PrState>> = HashMap::new();
    answers.insert("repos/o/r/pulls/7".to_string(), Some(PrState::Closed));
    answers.insert("repos/o/r/pulls/8".to_string(), Some(PrState::Open));
    answers.insert("repos/o/r/pulls/9".to_string(), None);
    let entries = vec![held];
    let mut read = |path: &str, _cwd: &str| answers.get(path).copied().flatten();
    let stamps = plan_stamps(&entries, &mut read);
    assert_eq!(stamps.len(), 1);
    assert_eq!(stamps[0].number, 7);
    assert_eq!(stamps[0].merge_status, "closed");
    // The one-node settle the roster reaper asks: an open or unread extra
    // leaves the node held, and only an all-settled node releases.
    let primaries = primary_index(&entries);
    let held = entries.first().expect("the held row");
    let (stamps, settled) = extra_stamps(held, "x-hold", &primaries, "/repo/wt", &mut read);
    assert_eq!(stamps.len(), 1);
    assert!(!settled);
    let mut merged = |_: &str, _: &str| Some(PrState::Merged);
    let (stamps, settled) = extra_stamps(held, "x-hold", &primaries, "/repo/wt", &mut merged);
    assert_eq!(stamps.len(), 3);
    assert!(settled);
}

#[test]
fn apply_writes_only_the_matching_entry_and_skips_settled() {
    let mut entries = vec![json!({
        "id": "x-hold", "status": "done", "merge_status": "merged",
        "additional_prs": [
            {"number": 1522},
            {"number": 1523, "merge_status": "merged"}
        ]
    })];
    let stamps = vec![
        PrStamp {
            node: "x-hold".into(),
            number: 1523,
            url: None,
            merge_status: "merged",
            primary: false,
        },
        PrStamp {
            node: "x-hold".into(),
            number: 1522,
            url: None,
            merge_status: "merged",
            primary: false,
        },
        PrStamp {
            node: "x-absent".into(),
            number: 1,
            url: None,
            merge_status: "merged",
            primary: false,
        },
    ];
    apply_stamps(&mut entries, &stamps);
    let extras = entries[0]["additional_prs"].as_array().unwrap();
    assert_eq!(extras[0]["merge_status"], json!("merged"));
    assert_eq!(extras[1]["merge_status"], json!("merged"));
}
