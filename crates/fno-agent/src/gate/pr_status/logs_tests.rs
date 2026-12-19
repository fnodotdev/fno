use super::*;
use serde_json::json;

fn fixture_raw(name: &str) -> Value {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pr_status")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(base).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    v["inputs"]["raw"].clone()
}

/// A fake that answers read_pr's calls off a fixture's raw responses
/// (the rollup source of the logs command).
struct RollupFake(Value);

impl GhProbe for RollupFake {
    fn run_gh(&self, _cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        let cmd = args.join(" ");
        let serve = |v: &Value| Ok((true, v.to_string(), String::new()));
        if cmd.contains("/pulls/") {
            return serve(&self.0["pulls"]);
        }
        if cmd.contains("/check-runs") && cmd.contains("page=") {
            return serve(&self.0["check_runs_pages"][0]);
        }
        if cmd.contains("/actions/runs?head_sha=") {
            return serve(&self.0["runs_listing"]);
        }
        if cmd.contains("/actions/runs/") && cmd.contains("/jobs?per_page=") {
            return serve(&json!({"total_count": 2, "jobs": []}));
        }
        if cmd.ends_with("/status") {
            return serve(&self.0["statuses"]);
        }
        if cmd.contains("rate_limit") {
            return serve(&json!({"resources": {"core": {"remaining": 10}}}));
        }
        Err(format!("RollupFake has no answer for: {cmd}"))
    }
}

#[test]
fn a_cached_log_prints_the_tail_with_zero_log_reads() {
    let _guard = super::super::cache_env_lock();
    let fake = RollupFake(fixture_raw("red_detailed_capped"));
    let cache = tempfile::tempdir().unwrap();
    let spool_root = tempfile::tempdir().unwrap();
    // The seed: job 2001's log already cached by an earlier status read.
    let row = json!({"ts": 1.0, "log": "line one\nline two\nfailing now\n"});
    std::fs::write(
        cache.path().join("job-Owner--Repo-2001.json"),
        row.to_string(),
    )
    .unwrap();
    std::env::set_var("FNO_PR_STATUS_CACHE_DIR", cache.path());
    let (code, stdout, _stderr) = run_logs_with(
        &fake,
        Path::new("/tmp"),
        "Owner/Repo",
        42,
        None,
        40,
        false,
        spool_root.path(),
    );
    assert_eq!(code, 1, "red");
    assert!(stdout.contains("6 failing check(s): "), "{stdout}");
    assert!(stdout.contains("fetching: smoke (job 2001)"), "{stdout}");
    assert!(stdout.contains("last 3 lines of smoke"), "{stdout}");
    assert!(stdout.contains("failing now"), "{stdout}");
    let spooled =
        std::fs::read_to_string(spool_root.path().join(".fno").join("last-ci.log")).unwrap();
    assert_eq!(spooled, "line one\nline two\nfailing now\n", "the spool");
}
