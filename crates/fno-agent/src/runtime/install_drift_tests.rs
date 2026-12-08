use super::*;
use std::fs;

/// One git command, panicking on failure - fixtures abort loudly.
fn git_in(dir: &Path, args: &[&str]) {
    let env = [
        ("GIT_AUTHOR_NAME", "t"),
        ("GIT_AUTHOR_EMAIL", "t@t"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@t"),
    ];
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir.to_str().unwrap()).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out =
        crate::bounded_cmd::output_with_timeout(cmd, PROBE_BUDGET_S).expect("git binary available");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A commit touching crates/, so the subtree rev moves.
fn commit_crates(dir: &Path, name: &str) -> String {
    let file = dir.join("crates").join("fno").join(format!("{name}.rs"));
    fs::write(file, "pub fn stub() {}\n").unwrap();
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-q", "-m", name]);
    git_in(dir, &["rev-parse", "HEAD"]);
    String::from_utf8_lossy(&git_out(dir, &["rev-parse", "HEAD"]).unwrap().stdout)
        .trim()
        .to_string()
}

/// An fno-source-shaped repo: `crates/fno/Cargo.toml` naming the package,
/// the marker `is_fno_source` validates.
fn source_repo(tag: &str) -> (tempfile::TempDir, PathBuf, String) {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join(tag);
    fs::create_dir_all(root.join("crates/fno")).unwrap();
    fs::write(
        root.join("crates/fno/Cargo.toml"),
        "[package]\nname = \"fno\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    git_in(&root, &["init", "-q"]);
    let rev = commit_crates(&root, "c1");
    (base, root, rev)
}

/// An executable stub that answers `version --json` with `crates_rev`.
fn fake_binary(dir: &Path, crates_rev: &str) -> String {
    let body = format!(
            "#!/bin/bash\necho '{{\"package\":\"0.1.0\",\"git_rev\":\"{crates_rev}\",\"crates_rev\":\"{crates_rev}\"}}'\n"
        );
    crate::write_exec_stub(dir, "fake-fno-agent", &body)
        .to_string_lossy()
        .into_owned()
}

/// Parse a reading payload leniently, the way the beat renders it.
fn drift_of(value: &Value) -> Drift {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

#[test]
fn stale_names_the_missing_commit_count() {
    let (_guard, root, first) = source_repo("stale-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary(bin_dir.path(), &first);
    // A second crates/ commit the fake binary predates.
    let second = commit_crates(&root, "c2");
    let drift = drift_of(
        &reading_from(
            Some(binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("stale"), "{drift:?}");
    assert_eq!(drift.behind_n, Some(1), "{drift:?}");
    assert_eq!(drift.binary_rev.as_deref(), Some(first.as_str()));
    assert_eq!(drift.source_rev.as_deref(), Some(second.as_str()));
    assert!(
        attention_line(&drift)
            .unwrap()
            .contains("remedy: fno doctor update"),
        "the stale attention line names the remedy"
    );
}

#[test]
fn fresh_reads_when_the_binary_matches_the_source() {
    let (_guard, root, rev) = source_repo("fresh-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary(bin_dir.path(), &rev);
    let drift = drift_of(
        &reading_from(
            Some(binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("fresh"), "{drift:?}");
    assert!(
        attention_line(&drift).is_none(),
        "fresh raises no attention"
    );
}

/// One reading of `binary` against the checkout at `root`.
fn read_with_remote(root: &Path, binary: String) -> Drift {
    drift_of(
        &reading_from(
            Some(binary),
            root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    )
}

#[test]
fn stale_when_the_local_checkout_lags_origin_main() {
    let (_guard, root, first) = source_repo("lagging-repo");
    let second = commit_crates(&root, "c2");
    git_in(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    // The local checkout stopped pulling: HEAD is back at c1 while origin/main holds c2.
    git_in(&root, &["reset", "-q", "--hard", &first]);
    let bin_dir = tempfile::tempdir().unwrap();
    let drift = read_with_remote(&root, fake_binary(bin_dir.path(), &first));
    assert_eq!(drift.status.as_deref(), Some("stale"), "{drift:?}");
    assert_eq!(drift.behind_n, Some(1), "{drift:?}");
    assert_eq!(drift.source_rev.as_deref(), Some(second.as_str()));
}

#[test]
fn local_work_ahead_of_origin_main_is_the_measured_tip() {
    let (_guard, root, first) = source_repo("ahead-repo");
    git_in(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let local = commit_crates(&root, "c2");
    let bin_dir = tempfile::tempdir().unwrap();
    let drift = read_with_remote(&root, fake_binary(bin_dir.path(), &local));
    assert_eq!(drift.status.as_deref(), Some("fresh"), "{drift:?}");
    let older = tempfile::tempdir().unwrap();
    let drift = read_with_remote(&root, fake_binary(older.path(), &first));
    assert_eq!(drift.source_rev.as_deref(), Some(local.as_str()));
}

#[test]
fn diverged_reads_when_the_binary_is_not_an_ancestor() {
    let (_guard, root, base) = source_repo("diverged-repo");
    git_in(&root, &["checkout", "-q", "-b", "side"]);
    let side = commit_crates(&root, "side-commit");
    git_in(&root, &["checkout", "-q", "-"]);
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary(bin_dir.path(), &side);
    let drift = drift_of(
        &reading_from(
            Some(binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("diverged"), "{drift:?}");
    assert_ne!(drift.binary_rev.as_deref(), Some(base.as_str()));
}

#[test]
fn unknown_when_the_binary_reports_no_rev() {
    let (_guard, root, _rev) = source_repo("unknown-rev-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary(bin_dir.path(), "unknown");
    let drift = drift_of(
        &reading_from(
            Some(binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("unknown"), "{drift:?}");
    assert!(
        drift
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("no crates/ rev"),
        "the detail names the missing rev: {drift:?}"
    );
}

#[test]
fn unknown_when_no_source_resolves() {
    let nowhere = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary(bin_dir.path(), "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f");
    let drift = drift_of(
        &reading_from(
            Some(binary),
            nowhere.path(),
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("unknown"), "{drift:?}");
    assert!(
        drift
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("no fno source"),
        "the detail names the missing checkout: {drift:?}"
    );
}

#[test]
fn beat_line_covers_every_status() {
    let fresh = Drift {
        status: Some("fresh".into()),
        ..Default::default()
    };
    assert_eq!(beat_line(&fresh), "install: fresh");
    let stale = Drift {
        status: Some("stale".into()),
        behind_n: Some(5),
        binary_rev: Some("d3cc76b9d680".into()),
        source_rev: Some("c6bc448a43cd".into()),
        ..Default::default()
    };
    let line = beat_line(&stale);
    assert!(line.contains("STALE"), "{line}");
    assert!(line.contains('5'), "{line}");
    assert!(line.contains("fno doctor update"), "{line}");
    let unknown = Drift {
        status: Some("unknown".into()),
        detail: Some("why".into()),
        ..Default::default()
    };
    assert_eq!(beat_line(&unknown), "install: unmeasured (why)");
}

#[test]
fn diverged_raises_attention_only_when_it_lacks_merged_commits() {
    let mut diverged = Drift {
        status: Some("diverged".into()),
        behind_n: Some(4),
        binary_rev: Some("d3cc76b9d680".into()),
        source_rev: Some("c6bc448a43cd".into()),
        ..Default::default()
    };
    let line = attention_line(&diverged).expect("4 missing commits raise attention");
    assert!(line.contains("lacks 4 merged"), "{line}");
    assert!(line.contains("fno doctor update"), "{line}");
    diverged.behind_n = Some(0);
    assert_eq!(attention_line(&diverged), None);
}

/// A binary answering in the real `version_json` shape, with the fixture
/// rev spliced in as crates_rev: the version string the probe parses is
/// the one version.rs prints, not a test-local invention.
fn fake_binary_real_shape(dir: &Path, crates_rev: &str) -> String {
    let mut v = crate::version::version_json();
    v.as_object_mut()
        .expect("version_json is an object")
        .insert(
            "crates_rev".to_string(),
            serde_json::Value::String(crates_rev.to_string()),
        );
    let body = format!(
        "#!/bin/bash\necho '{}'\n",
        serde_json::to_string(&v).unwrap()
    );
    crate::write_exec_stub(dir, "fake-fno-agent", &body)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn reads_fresh_and_stale_off_the_real_version_json_shape() {
    let (_guard, root, first) = source_repo("real-shape-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    let binary = fake_binary_real_shape(bin_dir.path(), &first);
    let fresh = drift_of(
        &reading_from(
            Some(binary.clone()),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(fresh.status.as_deref(), Some("fresh"), "{fresh:?}");
    // A second crates/ commit the binary predates: same real shape, stale read.
    commit_crates(&root, "c2");
    let stale_bin = tempfile::tempdir().unwrap();
    let stale_binary = fake_binary_real_shape(stale_bin.path(), &first);
    let stale = drift_of(
        &reading_from(
            Some(stale_binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(stale.status.as_deref(), Some("stale"), "{stale:?}");
    assert_eq!(stale.behind_n, Some(1), "{stale:?}");
}

#[test]
fn no_rev_detail_names_path_exit_and_human_line() {
    let (_guard, root, _rev) = source_repo("revless-detail-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    // Answer version --json with a parsed, rev-less object; --version with
    // the human line a real build prints, plus a second line. The second
    // line must collapse into the detail: the beat line is one line.
    let body = "#!/bin/bash\nif [ \"$1\" = \"version\" ]; then echo '{}'; else echo 'fno-agent 0.0.17 (deadbeef1234, release)'; echo 'second line'; fi\n";
    let binary = crate::write_exec_stub(bin_dir.path(), "fake-fno-agent", body)
        .to_string_lossy()
        .into_owned();
    let drift = drift_of(
        &reading_from(
            Some(binary.clone()),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("unknown"), "{drift:?}");
    let detail = drift.detail.as_deref().unwrap_or_default();
    assert!(detail.contains("no crates/ rev"), "{detail}");
    assert!(detail.contains("exit 0"), "{detail}");
    assert!(detail.contains(&binary), "{detail}");
    assert!(
        detail.contains("fno-agent 0.0.17 (deadbeef1234, release)"),
        "{detail}"
    );
    assert!(
        detail.contains("second line") && !detail.contains('\n'),
        "the detail stays one line: {detail}"
    );
}

/// Read a fake binary whose `version --json` runs `body`; return the
/// unknown reading's detail.
fn detail_of_version_body(body: &str) -> String {
    let (_guard, root, _rev) = source_repo("probe-case-repo");
    let bin_dir = tempfile::tempdir().unwrap();
    let script = format!(
        "#!/bin/bash\nif [ \"$1\" = \"version\" ]; then {body}; else echo 'fno-agent 0.0.17'; fi\n"
    );
    let binary = crate::write_exec_stub(bin_dir.path(), "fake-fno-agent", &script)
        .to_string_lossy()
        .into_owned();
    let drift = drift_of(
        &reading_from(
            Some(binary),
            &root,
            Some("/nonexistent/install/source-path".into()),
        )
        .unwrap(),
    );
    assert_eq!(drift.status.as_deref(), Some("unknown"), "{drift:?}");
    drift.detail.unwrap_or_default()
}

#[test]
fn nonzero_version_exit_is_not_reported_as_a_missing_rev() {
    let detail = detail_of_version_body("echo 'boom'; exit 3");
    assert!(detail.contains("version --json exit 3"), "{detail}");
    assert!(detail.contains("stdout: boom"), "{detail}");
    assert!(!detail.contains("no crates/ rev"), "{detail}");
}

#[test]
fn unparsable_version_json_is_named_as_such() {
    let detail = detail_of_version_body("echo 'not json at all'");
    assert!(detail.contains("is not JSON"), "{detail}");
    assert!(detail.contains("stdout: not json at all"), "{detail}");
    assert!(!detail.contains("no crates/ rev"), "{detail}");
}

#[test]
fn timed_out_version_probe_is_named_as_such() {
    let detail = detail_of_version_body("sleep 9");
    assert!(detail.contains("failed or timed out"), "{detail}");
    assert!(!detail.contains("no crates/ rev"), "{detail}");
}

#[test]
fn parsed_json_without_a_rev_reports_no_rev() {
    let detail = detail_of_version_body("echo '{}'");
    assert!(detail.contains("no crates/ rev"), "{detail}");
    assert!(detail.contains("version --json exit 0"), "{detail}");
}
