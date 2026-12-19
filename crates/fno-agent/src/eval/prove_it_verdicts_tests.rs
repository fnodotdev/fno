use super::*;
use std::fs::File;

fn report(dir: &Path, rel: &str, body: &str, mtime: SystemTime) -> String {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdirs");
    std::fs::write(&path, body).expect("write report");
    let f = File::options().append(true).open(&path).expect("open");
    f.set_times(std::fs::FileTimes::new().set_modified(mtime))
        .expect("set mtime");
    path.display().to_string()
}

fn ago(secs: u64) -> SystemTime {
    SystemTime::now() - std::time::Duration::from_secs(secs)
}

fn record_line(verdict: &str, claim: &str) -> String {
    format!(
        "fno-prove-it: {}",
        serde_json::json!({"verdict": verdict, "claim": claim})
    )
}

#[test]
fn a_claim_stating_pass_retires_a_fail_and_a_newer_skip_does_not() {
    // AC1-EDGE, on the full row assembly with a temp graph. The PASS
    // retires only because its claim STATES the FAIL claim.
    let dir = tempfile::tempdir().expect("tempdir");
    let plans = dir.path().join("plans");
    std::fs::create_dir_all(&plans).expect("mkdir");
    let mk = |name: &str| plans.join(name).display().to_string();

    let _fail_a = report(
        &dir.path(),
        "plans/a.md.artifacts/REPORT.md",
        &record_line("FAIL", "old fail"),
        ago(200),
    );
    let _pass_a = report(
        &dir.path(),
        "plans/a.md.artifacts/recheck/REPORT.md",
        &record_line("PASS", "recheck: old fail"),
        SystemTime::now(),
    );
    let fail_b = report(
        &dir.path(),
        "plans/b.md.artifacts/REPORT.md",
        &record_line("FAIL", "live fail"),
        ago(100),
    );
    let _skip_b = report(
        &dir.path(),
        "plans/b.md.artifacts/late/SKIP.md",
        &record_line("SKIP", "no surface"),
        SystemTime::now(),
    );
    let _mid_c = report(
        &dir.path(),
        "plans/c.md.artifacts/REPORT.md",
        &format!(
            "quotes the marker mid-file:\n{}\ntrailing prose after the marker\n",
            record_line("FAIL", "quoted, not terminal")
        ),
        SystemTime::now(),
    );

    let entries = vec![
        json!({"id": "x-aaa", "status": "done", "plan_path": mk("a.md"), "cwd": dir.path().display().to_string()}),
        json!({"id": "x-bbb", "status": "in_progress", "plan_path": mk("b.md"), "cwd": dir.path().display().to_string()}),
        json!({"id": "x-ccc", "status": "done", "plan_path": mk("c.md"), "cwd": dir.path().display().to_string()}),
    ];
    let mut unreadable = Vec::new();
    let rows = build_rows(&entries, &mut unreadable, &[], &HashMap::new());

    assert_eq!(rows.len(), 2, "no PASS/FAIL record means no row: {rows:?}");
    let a = rows.iter().find(|r| r["node"] == "x-aaa").expect("row a");
    assert_eq!(
        a["verdict"], "PASS",
        "a claim-stating PASS retires the FAIL"
    );
    assert_eq!(a["open"], false);
    let b = rows.iter().find(|r| r["node"] == "x-bbb").expect("row b");
    assert_eq!(b["verdict"], "FAIL");
    assert_eq!(
        b["open"], true,
        "a newer SKIP carries no verdict and retires nothing"
    );
    assert_eq!(b["report"], fail_b, "the row names the failing report");
    assert_eq!(b["claim"], "live fail");
    assert!(
        rows.iter().all(|r| r["node"] != "x-ccc"),
        "a mid-file mention yields no row"
    );
}

#[test]
fn an_unreadable_artifacts_dir_and_a_malformed_record_surface_as_unreadable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let plans = dir.path().join("plans");
    std::fs::create_dir_all(&plans).expect("mkdir");
    let plan = plans.join("a.md").display().to_string();
    std::fs::create_dir_all(plans.join("a.md.artifacts/locked")).expect("mkdir");
    // A directory named *.md is skipped by the *.md file filter; force an
    // unreadable FILE by writing one with no read permission.
    let locked = plans.join("a.md.artifacts/locked/REPORT.md");
    std::fs::write(&locked, "x").expect("write");
    let mut perm = std::fs::metadata(&locked).expect("meta").permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o000);
    }
    std::fs::set_permissions(&locked, perm).expect("chmod");
    report(
        &dir.path().join("plans"),
        "a.md.artifacts/malformed.md",
        "fno-prove-it: not json",
        SystemTime::now(),
    );

    let entries = vec![
        json!({"id": "x-aaa", "status": "done", "plan_path": plan}),
        // A relative plan_path with no cwd cannot resolve: named, not silent.
        json!({"id": "x-bbb", "status": "ready", "plan_path": "plans/rel.md"}),
    ];
    let mut unreadable = Vec::new();
    let rows = build_rows(&entries, &mut unreadable, &[], &HashMap::new());
    assert!(rows.is_empty(), "no legal record, no row: {rows:?}");
    assert_eq!(
        unreadable.len(),
        3,
        "all three failures are named: {unreadable:?}"
    );
    assert!(
        unreadable.iter().any(|u| u["node"] == "x-aaa"),
        "the unreadable file is named"
    );
    assert!(
        unreadable.iter().any(|u| u["node"] == "x-bbb"),
        "the unresolvable plan path is named"
    );
}
