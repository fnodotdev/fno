// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::process::Command;

/// Both mappers land on the same REST keys: the pulls body through the
/// shared state/mergeability mappers, the gh shape with the GraphQL
/// names lowered (mergeStateStatus lowercased, mergeCommit.oid into
/// merge_sha, autoMergeRequest into the REST auto_merge keys). A pulls
/// body with no head sha refuses the mapper.
#[test]
fn mappers_map_both_transports_onto_the_rest_keys() {
    let pulls = serde_json::json!({
        "state": "open",
        "html_url": "https://github.test/o/r/pull/7",
        "body": "the body",
        "merged": null,
        "merged_at": null,
        "head": {"sha": "abc123", "ref": "feature/one"},
        "base": {"ref": "main"},
        "mergeable": true,
        "mergeable_state": "clean",
        "merge_commit_sha": null,
        "user": {"login": "jj"},
        "auto_merge": null,
        "comments": 4,
    });
    let rest = rest_payload(7, &pulls).expect("a well-formed pulls body maps");
    assert_eq!(rest.get("state").and_then(Value::as_str), Some("OPEN"));
    assert_eq!(rest.get("head_sha").and_then(Value::as_str), Some("abc123"));
    assert_eq!(
        rest.get("mergeable").and_then(Value::as_str),
        Some("MERGEABLE")
    );
    assert_eq!(
        rest.get("merge_state_status").and_then(Value::as_str),
        Some("clean")
    );
    assert_eq!(rest.get("comments").and_then(Value::as_u64), Some(4));

    // A pulls body with no head sha refuses the mapper; the command reports
    // that as the malformed-body refusal.
    let shaless = serde_json::json!({"head": {}, "base": {"ref": "main"}});
    assert!(rest_payload(7, &shaless).is_none());

    // GraphQL shape in, REST keys out: names lower, oid becomes
    // merge_sha, the queue object becomes the REST auto_merge keys, and
    // the transport marker names the provenance.
    let gh = serde_json::json!({
        "state": "OPEN",
        "number": 7,
        "headRefName": "feature/one",
        "headRefOid": "def456",
        "mergeable": "MERGEABLE",
        "mergeStateStatus": "BEHIND",
        "baseRefName": "main",
        "author": {"login": "jj"},
        "url": "https://github.test/o/r/pull/7",
        "mergedAt": "2026-10-19T00:00:00Z",
        "mergeCommit": {"oid": "msh1"},
        "autoMergeRequest": {"enabledAt": "t", "mergeMethod": "MERGE"},
    });
    let mapped = graphql_payload(&gh).expect("a well-formed gh body maps");
    assert_eq!(
        mapped.get("head_sha").and_then(Value::as_str),
        Some("def456")
    );
    assert_eq!(
        mapped.get("merge_state_status").and_then(Value::as_str),
        Some("behind")
    );
    assert_eq!(
        mapped.get("merge_sha").and_then(Value::as_str),
        Some("msh1")
    );
    assert_eq!(
        mapped
            .pointer("/auto_merge/merge_method")
            .and_then(Value::as_str),
        Some("MERGE")
    );
    assert_eq!(
        mapped.get("transport").and_then(Value::as_str),
        Some("graphql")
    );

    // `--files`: a served list rides whole, a failed read names its reason.
    let mut listed = rest.clone();
    add_github_files(&mut listed, |pr| Ok(vec![format!("{pr}.rs")]));
    assert_eq!(
        listed.get("github_files"),
        Some(&serde_json::json!(["7.rs"]))
    );
    let mut unread = rest;
    let refusal = crate::backlog::merge_evidence::PrReadError::new("HTTP 502", "");
    add_github_files(&mut unread, |_| Err(refusal));
    assert_eq!(unread.get("github_files"), None);
    assert_eq!(
        unread
            .pointer("/missing/github_files")
            .and_then(Value::as_str),
        Some("HTTP 502")
    );
}

/// The op refuses with a named cause and spawns nothing when the ask is
/// malformed or the cwd names no repository: `pr: null` on the resolve
/// arm, the numeric pr on the fetch arm. The receipt's error text keeps
/// the REST refusal first and appends a fallback cause after it.
#[test]
fn the_op_refuses_with_a_named_cause_and_no_read() {
    let out = run_op(&serde_json::json!({"pr": 0, "cwd": "."}));
    assert_eq!(out.get("pr"), Some(&serde_json::json!(null)));
    assert!(
        out.get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("positive"),
        "names the refusal: {out}"
    );

    // A cwd with no repository context: the slug refusal names the
    // missing context; never a causeless error.
    let dir = tempfile::tempdir().unwrap();
    let out = run_op(&serde_json::json!({
        "pr": 5,
        "cwd": dir.path().to_string_lossy(),
    }));
    let err = out.get("error").and_then(Value::as_str).unwrap_or("");
    assert!(
        err.contains("owner/repo"),
        "names the missing context: {err}"
    );

    // A fallback that answered nothing appends its cause after the REST
    // refusal; a causeless fallback leaves the REST refusal alone.
    let text = append_fallback_cause(
        "gh: API rate limit exceeded | this is the CORE REST quota",
        Some("pr_view: broker refused".to_string()),
    );
    assert!(
        text.starts_with("gh: API rate limit exceeded"),
        "the REST refusal leads: {text}"
    );
    assert!(
        text.contains("graphql fallback: pr_view: broker refused"),
        "the fallback cause follows: {text}"
    );
    assert_eq!(
        append_fallback_cause("the CORE arm appended the fallback cause", None),
        "the CORE arm appended the fallback cause"
    );
}

/// The CORE arm's assembly over a real temp repo: a served GraphQL
/// reply takes the checks summary, the git head cross-check overrides
/// head_sha and names its source, files stamps source or missing-reason.
/// A refused read falls to the git legs alone: a partial payload whose
/// served fields carry sources and unserved fields carry reasons.
#[test]
fn assemble_stamps_sources_and_partial_payload() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let origin_arg = origin.to_string_lossy().into_owned();
    let run = |repo: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git spawns");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let out = Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&origin)
        .output()
        .expect("git init spawns");
    assert!(out.status.success(), "bare init failed");
    run(&work, &["init", "-b", "main"]);
    run(&work, &["remote", "add", "origin", &origin_arg]);
    run(&work, &["commit", "--allow-empty", "-m", "base"]);
    run(&work, &["push", "-q", "origin", "main"]);
    run(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("b.txt"), "x").unwrap();
    run(&work, &["add", "b.txt"]);
    run(&work, &["commit", "-q", "-m", "feature"]);
    run(&work, &["push", "-q", "origin", "HEAD:refs/pull/7/head"]);
    run(&work, &["fetch", "-q", "origin"]);
    let git_sha = {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&work)
            .output()
            .expect("rev-parse spawns");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    // Case A: GraphQL served - checks ride, git overrides the head sha,
    // files come from the git diff, sources name the git legs.
    let gh = serde_json::json!({
        "number": 7,
        "headRefOid": "f".repeat(40),
        "baseRefName": "main",
        "statusCheckRollup": [
            {"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}
        ]
    });
    let info = assemble_fallback(&work, Some(7), Ok(Some(gh)))
        .ok()
        .flatten()
        .expect("a served reply assembles");
    assert_eq!(
        info.get("head_sha").and_then(Value::as_str),
        Some(git_sha.as_str())
    );
    assert_eq!(
        info.pointer("/sources/head_sha").and_then(Value::as_str),
        Some("git refs/pull/7/head")
    );
    assert_eq!(
        info.pointer("/checks/verdict").and_then(Value::as_str),
        Some("red")
    );
    assert_eq!(
        info.pointer("/sources/files").and_then(Value::as_str),
        Some("git diff origin/main...refs/pull/7/head")
    );
    assert!(
        info.get("files")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0)
            >= 1,
        "the diff leg serves files: {info}"
    );
    // Case B: the read refused - git answers alone.
    let read: Result<Option<Value>, crate::loopcheck::GhReadError> = Err(
        crate::loopcheck::GhReadError::for_test("pr_view", "bucket drained"),
    );
    let info = assemble_fallback(&work, Some(7), read)
        .ok()
        .flatten()
        .expect("git serves head + files");
    assert_eq!(info.get("partial").and_then(Value::as_bool), Some(true));
    assert_eq!(info.get("transport").and_then(Value::as_str), Some("git"));
    assert_eq!(
        info.get("head_sha").and_then(Value::as_str),
        Some(git_sha.as_str())
    );
    let missing = info
        .get("missing")
        .and_then(Value::as_object)
        .expect("missing map");
    assert!(
        missing
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("graphql fallback failed"),
        "unserved fields name the cause: {missing:?}"
    );
    assert!(
        missing.get("head_sha").is_none(),
        "the served head is not missing"
    );
}
