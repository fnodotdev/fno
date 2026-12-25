use super::*;
use std::process::Command;

fn git_checkout(origin: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for args in [vec!["init", "-q"], vec!["remote", "add", "origin", origin]] {
        let ok = Command::new("git")
            .args(&args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    dir
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn no_graph() -> Result<Vec<Value>, String> {
    panic!("graph read with no open rows")
}

#[test]
fn open_rows_surface_binding_verdicts_and_never_emit_body() {
    let gh = |_: &[String], _: &Path| {
        Ok(json!([
            {
                "number": 7, "state": "open", "merged_at": null, "title": "bound",
                "head": {"ref": "feature/x-aaaa", "repo": {"full_name": "o/r"}},
                "base": {"repo": {"full_name": "o/r"}},
                "html_url": "https://github.com/o/r/pull/7",
                "body": "text",
            },
            {
                "number": 8, "state": "open", "merged_at": null, "title": "missing",
                "head": {"ref": "feature/x-bbbb", "repo": {"full_name": "o/r"}},
                "base": {"repo": {"full_name": "o/r"}},
                "html_url": "https://github.com/o/r/pull/8",
                "body": "text",
            },
            {
                "number": 9, "state": "open", "merged_at": null, "title": "untracked",
                "head": {"ref": "chore/tidy-docs", "repo": {"full_name": "o/r"}},
                "base": {"repo": {"full_name": "o/r"}},
                "html_url": "https://github.com/o/r/pull/9",
                "body": "Just a fix.",
            },
            {
                "number": 110, "state": "open", "merged_at": null, "title": "ambiguous",
                "head": {"ref": "feature/x-aaaa-x-bbbb", "repo": {"full_name": "o/r"}},
                "base": {"repo": {"full_name": "o/r"}},
                "html_url": "https://github.com/o/r/pull/110",
                "body": "text",
            },
        ])
        .to_string()
        .into_bytes())
    };
    let graph = || {
        Ok(vec![
            json!({"id": "x-aaaa", "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"}),
            json!({"id": "x-bbbb", "status": "ready"}),
        ])
    };
    let out = list(&args(&["--repo", "o/r"]), Path::new("/"), None, &gh, &graph);
    assert_eq!(out.code, 0);
    let rows: Value = serde_json::from_str(&out.stdout).unwrap();
    let rows = rows.as_array().unwrap();
    let row = |number: i64| {
        rows.iter()
            .find(|row| row["number"].as_i64() == Some(number))
            .expect("listed row")
    };
    let bound = row(7).as_object().unwrap();
    let keys: Vec<&str> = bound.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "number",
            "state",
            "title",
            "headRefName",
            "isCrossRepository",
            "url",
            "createdAt",
            "closedAt",
            "mergedAt",
            "node_id",
            "node_binding"
        ]
    );
    assert!(bound["createdAt"].is_null());
    assert_eq!(bound["node_id"], "x-aaaa");
    assert_eq!(bound["node_binding"], "bound");
    assert_eq!(row(8)["node_binding"], "missing");
    assert_eq!(row(8)["node_id"], "x-bbbb");
    assert_eq!(row(9)["node_binding"], "untracked");
    assert!(row(9)["node_binding_detail"]
        .as_str()
        .unwrap()
        .contains("chore/tidy-docs"));
    assert_eq!(row(110)["node_binding"], "ambiguous");
    assert!(rows.iter().all(|row| row.get("body").is_none()));
    assert_eq!(
        out.stderr,
        vec!["pr list: o/r (--repo), 4 rows".to_string()]
    );
}

#[test]
fn no_checkout_or_a_foreign_origin_refuses_without_leaking_the_token() {
    let gh = |_: &[String], _: &Path| panic!("gh called without a slug");
    let bare = tempfile::tempdir().unwrap();
    let out = list(&[], bare.path(), Some(bare.path()), &gh, &no_graph);
    assert_eq!(out.code, 4);
    let err: Value = serde_json::from_str(&out.stdout).unwrap();
    assert!(err["error"]
        .as_str()
        .unwrap()
        .starts_with("could not resolve owner/repo"));

    let dir = git_checkout("https://x-access-token:secret@gitlab.com/a/b.git");
    let out = list(&[], dir.path(), Some(dir.path()), &gh, &no_graph);
    assert_eq!(out.code, 4);
    assert!(
        out.stdout.contains("origin is not a github remote"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("secret"));
}
