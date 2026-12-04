use super::*;

fn temp_cache_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-pr-status-cache-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn seed_row(dir: &Path, name: &str, head: &str) {
    let row = json!({
        "ts": now_secs(),
        "exit": 0,
        "architect": {"repo":"canonical/repo", "material": crate::merge_architect::cache_material(dir, "canonical/repo", 42, head)},
        "output": {"head": head, "verdict": "green", "settled": true, "green": true,
            "evals_gate": {"state":"FAILURE", "description":"old gate evidence"},
            "merge_decision": {"outcome":"authorized", "warnings":[{"code":"docs_line_missing", "detail":"doc evidence"}]}},
    });
    write_row(dir, name, &row);
}

#[test]
fn a_row_for_head_a_never_serves_a_wait_on_head_b() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = temp_cache_dir("mismatch");
    seed_row(&dir, "Owner--Repo-42-aaaaaaaa1111", "aaaaaaaa1111");
    assert!(
        fresh_serve(
            &dir,
            &dir,
            "Owner--Repo",
            "42",
            now_secs(),
            Some("bbbbbb2222")
        )
        .is_none(),
        "a row minted for head A must not answer a wait on head B"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A miss lock held elsewhere answers a wait, never a panic: with no row
/// a bare unknown, with a row that row degraded. Both are unsettled.
#[test]
fn a_held_miss_lock_answers_unsettled_instead_of_panicking() {
    let dir = temp_cache_dir("contended");
    let key = "Owner--Repo-42-aaaaaaaa1111";
    let _held = crate::gh_budget::FileLock::try_acquire(&dir.join(format!("{key}.lock")))
        .expect("the test holds the lock");

    let (code, stdout, _) = miss_lock(&dir, key, "Owner--Repo", 42, Some(1))
        .expect_err("a held lock answers instead of locking");
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("status_lock_busy"), "{stdout}");

    seed_row(&dir, key, "aaaaaaaa1111");
    let (code, stdout, stderr) = miss_lock(&dir, key, "Owner--Repo", 42, Some(1))
        .expect_err("a held lock answers instead of locking");
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("\"stale_verdict\":\"green\""), "{stdout}");
    assert!(!stdout.contains("doc evidence"), "{stdout}");
    assert!(!stderr.contains("docs_line_missing"), "{stderr}");
    assert!(!stderr.contains("evals gate red"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The zero-network tick's serve: a young row minted FOR the required
/// head answers; the mismatch case is pinned by the head-guard test
/// above. No probe is involved, so 0 gh calls is inherent.
#[test]
fn a_young_row_minted_for_the_head_serves_fresh_tick() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ambient = std::env::temp_dir()
        .parent()
        .unwrap()
        .join("fno-ci-ambient");
    let _ambient = [
        crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", ambient.to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", ambient.to_str().unwrap()),
    ];
    let _root = crate::paths::DeclaredRoot::declare_held("pr-cache-architect");
    let dir = temp_cache_dir("freshtick");
    let config = dir.join("config.toml");
    std::fs::write(&config, "").unwrap();
    let _pins = [
        crate::claims::EnvVarGuard::set("FNO_CONFIG", config.to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_TEST_HERMETIC", "1"),
        crate::claims::EnvVarGuard::set("FNO_HOME", dir.join("home").to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.join("home").to_str().unwrap()),
        crate::claims::EnvVarGuard::set(
            "FNO_GRAPH_JSON",
            dir.join("home/db/graph.db").to_str().unwrap(),
        ),
        crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", dir.join("spaces").to_str().unwrap()),
    ];
    seed_row(&dir, "Owner--Repo-42-aaaaaaaa1111", "aaaaaaaa1111");
    let (code, stdout, stderr) = fresh_serve(
        &dir,
        &dir,
        "Owner--Repo",
        "42",
        now_secs(),
        Some("aaaaaaaa1111"),
    )
    .expect("a young matching row serves");
    assert_eq!(code, 0);
    assert!(stdout.contains("\"head\":\"aaaaaaaa1111\""), "{stdout}");
    assert!(stdout.contains("\"cached\":true"), "{stdout}");
    assert!(
        stderr.contains("warn: docs_line_missing: doc evidence"),
        "{stderr}"
    );
    assert!(stderr.contains("evals gate red"), "{stderr}");
    let facts = crate::authorized_merge::PrFacts {
        number: 42,
        head_sha: "aaaaaaaa1111".into(),
        url: "https://github.com/canonical/repo/pull/42".into(),
        ..Default::default()
    };
    let produced = crate::merge_architect::evidence(
        &crate::authorized_merge::RealProbes,
        &dir,
        &facts,
        true,
        &[],
    )
    .expect("unavailable inputs publish an advisory record");
    assert_eq!(produced.code, "architect_unavailable");
    assert!(
        fresh_serve(
            &dir,
            &dir,
            "Owner--Repo",
            "42",
            now_secs(),
            Some("aaaaaaaa1111")
        )
        .is_none(),
        "an architect attempt invalidates a young row even through an old repository name"
    );
    let mut row: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("Owner--Repo-42-aaaaaaaa1111.json")).unwrap(),
    )
    .unwrap();
    row.as_object_mut()
        .unwrap()
        .insert("head_unverified".into(), json!(true));
    let (_, stdout, stderr) = serve(&row, false).unwrap();
    assert!(stdout.contains("status_stale"), "{stdout}");
    assert!(!stdout.contains("doc evidence"), "{stdout}");
    assert!(!stderr.contains("docs_line_missing"), "{stderr}");
    assert!(!stderr.contains("evals gate red"), "{stderr}");
    // The outage-refusal arm's contract: without `--refresh` a newest row
    // answers degraded; with `--refresh` no row ever answers, so the
    // caller falls through to the live read. Measured live: `--refresh`
    // served the stale row (`status_stale`, `stale_serve`) while a green
    // head waited on GitHub, and the merge gate blocked on the fake
    // unknown.
    let outage_row = json!({
        "ts": now_secs(),
        "exit": 0,
        "output": {"verdict": "green", "green": true, "settled": true},
    });
    let (code, stdout, _) =
        outage_serve(false, Some(outage_row.clone())).expect("the ride-out serve answers");
    assert_eq!(code, 3);
    assert!(stdout.contains("status_stale"), "{stdout}");
    assert!(
        outage_serve(true, Some(outage_row)).is_none(),
        "--refresh must fall through to the live read, never the stale row"
    );
    assert!(outage_serve(false, None).is_none(), "no row, no serve");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bare_read_in_a_checkout_with_no_pr_refuses_naming_the_number() {
    // The bare spelling (pr 0) resolves the branch's PR; in a directory
    // with no repo and no PR, the read refuses with the explicit spelling
    // instead of querying PR 0 and answering a 404 costume.
    let dir = temp_cache_dir("bare-refusal");
    let payload = json!({"cwd": dir.to_string_lossy(), "pr": 0});
    let (code, stdout, stderr) = status_read(&payload);
    assert_eq!(code, 4);
    assert!(stdout.contains("\"verdict\":\"error\""), "{stdout}");
    assert!(stdout.contains("fno do pr status <number>"), "{stdout}");
    assert!(stderr.contains("fno do pr status <number>"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read past its deadline answers a named wait, never a verdict.
#[test]
fn a_slow_read_answers_status_slow_unsettled() {
    let dir = temp_cache_dir("slow");
    let (code, stdout, stderr) = unknown_serve(
        &dir,
        "",
        "Owner--Repo",
        42,
        "status_slow",
        "the live read passed 10s",
    );
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("status_slow"), "{stdout}");
    assert!(stderr.contains("passed 10s"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
