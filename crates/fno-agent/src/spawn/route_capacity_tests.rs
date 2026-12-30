use super::*;
use crate::claims;

/// A hermetic world: FNO_CONFIG pins the sole config candidate (records
/// come from the records argument), FNO_RUNTIME_STATE_PATH pins the state
/// file, and the identity stamps live under the pinned state_dir.
struct Env {
    _guard: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

impl Env {
    fn new(state_json: &str, records: &[&str]) -> Self {
        let guard = claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let mut cfg = format!("state_dir = '{}'\n", dir.path().display());
        if !records.is_empty() {
            cfg.push_str("[[accounts.records]]\n".repeat(0).as_str());
            for r in records {
                cfg.push_str(r);
            }
        }
        let path = dir.path().join("config.toml");
        std::fs::write(&path, cfg).unwrap();
        let state = dir.path().join("state.json");
        std::fs::write(&state, state_json).unwrap();
        std::env::set_var("FNO_CONFIG", &path);
        std::env::set_var("FNO_RUNTIME_STATE_PATH", &state);
        Self { _guard: guard, dir }
    }

    fn providers(&self) -> std::path::PathBuf {
        self.dir.path().join("providers")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_RUNTIME_STATE_PATH");
    }
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn inv(rows: Value) -> Value {
    json!({"declared": true, "rows": rows})
}

fn account_of(cap: &Value, harness: &str) -> String {
    cap[harness]["state"].as_str().unwrap_or("").to_string()
}

/// AC1-HP: a codex snapshot older than 300s reads unknown with source
/// stale: exactly the reading that used to drop the lane silently.
#[test]
fn a_stale_snapshot_reads_unknown_with_source_stale() {
    let state = format!(
        r#"{{"usage": {{"codex": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "weekly", "used_pct": 5.0, "resets_at": null}}]}}}}}}"#,
        now() - 600.0
    );
    let env = Env::new(
        &state,
        &["[[accounts.records]]\nid = \"codex\"\nharness = \"codex\"\n"],
    );
    let cap = capacity(&inv(json!([])), env.dir.path(), now(), None);
    assert_eq!(account_of(&cap, "codex"), "unknown");
    assert_eq!(cap["codex"]["sources"]["codex"], "stale");
}

/// AC3-HP: a proven slot stamp makes the proven account the aggregate and
/// marks the rest mismatch.
#[test]
fn a_proven_stamp_drives_the_harness_state() {
    let state = format!(
        r#"{{"usage": {{"makers": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 100.0, "resets_at": null}}]}}, "backup": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 1.0, "resets_at": null}}]}}}}}}"#,
        now(),
        now()
    );
    let env = Env::new(
        &state,
        &[
            "[[accounts.records]]\nid = \"makers\"\nharness = \"claude\"\n",
            "[[accounts.records]]\nid = \"backup\"\nharness = \"claude\"\n",
        ],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    std::fs::write(env.providers().join(".active-claude"), "makers").unwrap();
    let cap = capacity(&inv(json!([])), env.dir.path(), now(), None);
    assert_eq!(cap["claude"]["evidence"]["makers"], "proven");
    assert_eq!(cap["claude"]["evidence"]["backup"], "mismatch");
    // The proven account's state IS the harness state, exhausted included.
    assert_eq!(account_of(&cap, "claude"), "exhausted");
    assert_eq!(cap["claude"]["window"], "identity:makers");
}

/// The port of test_runtime_capacity_aggregates_max_over_accounts:
/// exhausted only when EVERY account is.
#[test]
fn aggregates_max_over_accounts() {
    let state = format!(
        r#"{{"usage": {{"primary": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 100.0, "resets_at": null}}]}}, "backup": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 2.0, "resets_at": null}}]}}}}}}"#,
        now(),
        now()
    );
    let env = Env::new(
        &state,
        &[
            "[[accounts.records]]\nid = \"primary\"\nharness = \"claude\"\n",
            "[[accounts.records]]\nid = \"backup\"\nharness = \"claude\"\n",
        ],
    );
    let cap = capacity(&inv(json!([])), env.dir.path(), now(), None);
    assert_eq!(account_of(&cap, "claude"), "ok");
    assert_eq!(cap["claude"]["accounts"]["primary"], "exhausted");
    assert_eq!(cap["claude"]["accounts"]["backup"], "ok");

    // Drop the healthy backup from the records: exhausted + nothing. The
    // first env releases the test-env lock before the second pins one.
    drop(env);
    let env = Env::new(
        &state,
        &["[[accounts.records]]\nid = \"primary\"\nharness = \"claude\"\n"],
    );
    let cap = capacity(&inv(json!([])), env.dir.path(), now(), None);
    assert_eq!(account_of(&cap, "claude"), "exhausted");
}

/// The port of test_harness_accounts_expands_rows_then_registered_records:
/// row accounts first, then records; a route never names an account.
#[test]
fn harness_accounts_expands_rows_then_records() {
    let env = Env::new(
        "{}",
        &[
            "[[accounts.records]]\nid = \"rec-a\"\nharness = \"claude\"\n",
            "[[accounts.records]]\nid = \"rec-b\"\nharness = \"codex\"\n",
        ],
    );
    let inventory = inv(json!([
        {"name": "opus-x", "harness": "claude", "model": "o", "route": "zai/glm-5.3"},
        {"name": "flash-x", "harness": "claude", "model": "f", "account": "paid-lane"},
    ]));
    let records = crate::accounts::records::raw_records(None, env.dir.path());
    let accounts = harness_accounts("claude", &inventory, &records);
    assert_eq!(accounts, vec!["paid-lane".to_string(), "rec-a".to_string()]);
    let accounts = harness_accounts("codex", &inventory, &records);
    assert_eq!(accounts, vec!["rec-b".to_string()]);
}

/// An unstamped, untainted slot with exactly one record is proven by
/// uniqueness for a non-claude harness: nothing else the slot could serve.
/// The withhold arms: claude stays stamp-required (its shared dir can hold
/// an unregistered login), a second record re-opens the question, and a
/// tainted slot answers nothing.
#[test]
fn an_unstamped_single_account_slot_is_proven_by_uniqueness() {
    let env = Env::new(
        "{}",
        &["[[accounts.records]]\nid = \"codex-main\"\nharness = \"codex\"\n"],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    let ev = identity_evidence("codex", &["codex-main".to_string()], &env.providers());
    assert_eq!(ev.get("codex-main"), Some(&json!("proven")));
    drop(env);

    let env = Env::new(
        "{}",
        &["[[accounts.records]]\nid = \"solo\"\nharness = \"claude\"\n"],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    let ev = identity_evidence("claude", &["solo".to_string()], &env.providers());
    assert!(ev.is_empty(), "claude without a stamp stays unattributed");
    drop(env);

    let env = Env::new(
        "{}",
        &[
            "[[accounts.records]]\nid = \"codex-main\"\nharness = \"codex\"\n",
            "[[accounts.records]]\nid = \"codex-alt\"\nharness = \"codex\"\n",
        ],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    let ev = identity_evidence(
        "codex",
        &["codex-main".to_string(), "codex-alt".to_string()],
        &env.providers(),
    );
    assert!(ev.is_empty(), "two candidates re-open the question");
    drop(env);

    let env = Env::new(
        "{}",
        &["[[accounts.records]]\nid = \"codex-main\"\nharness = \"codex\"\n"],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    std::fs::write(env.providers().join(".active-codex.tainted"), "x").unwrap();
    let ev = identity_evidence("codex", &["codex-main".to_string()], &env.providers());
    assert!(ev.is_empty(), "a tainted slot answers nothing");
}

/// The seat path at capacity level: an unstamped single codex record with a
/// fresh reading reads ok, with the uniqueness evidence driving the
/// aggregate and the identity window.
#[test]
fn an_unstamped_single_codex_record_with_a_fresh_reading_reads_ok() {
    let state = format!(
        r#"{{"usage": {{"codex-main": {{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 5.0, "resets_at": null}}]}}}}}}"#,
        now()
    );
    let env = Env::new(
        &state,
        &["[[accounts.records]]\nid = \"codex-main\"\nharness = \"codex\"\n"],
    );
    std::fs::create_dir_all(env.providers()).unwrap();
    let cap = capacity(&inv(json!([])), env.dir.path(), now(), None);
    let codex = cap.get("codex").expect("the codex window");
    assert_eq!(
        codex.get("evidence").and_then(|e| e.get("codex-main")),
        Some(&json!("proven"))
    );
    assert_eq!(account_of(&cap, "codex"), "ok");
    assert_eq!(codex.get("window"), Some(&json!("identity:codex-main")));
}

/// AC4/AC5: a refresh scoped to one account moves that account's reading and
/// leaves every other account's reading as the state file holds it.
#[test]
fn scoped_refresh_leaves_other_accounts_untouched() {
    let row = |age: f64, used: f64| {
        format!(
            r#"{{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": {used}, "resets_at": null}}]}}"#,
            now() - age
        )
    };
    let state = format!(
        r#"{{"usage": {{"a": {}, "b": {}, "c": {}}}}}"#,
        row(600.0, 5.0),
        row(10.0, 30.0),
        row(20.0, 40.0)
    );
    let env = Env::new(
        &state,
        &[
            "[[accounts.records]]\nid = \"a\"\nharness = \"claude\"\n",
            "[[accounts.records]]\nid = \"b\"\nharness = \"claude\"\n",
            "[[accounts.records]]\nid = \"c\"\nharness = \"claude\"\n",
        ],
    );
    let before = capacity(&inv(json!([])), env.dir.path(), now(), None);
    assert_eq!(
        before.pointer("/claude/accounts/a"),
        Some(&json!("unknown"))
    );
    let scoped: Map<String, Value> = serde_json::from_value(json!({
        "a": {"source": "probe", "probed_at": now(), "partial": false,
              "windows": [{"label": "daily", "used_pct": 1.0, "resets_at": null}]},
    }))
    .unwrap();
    let after = capacity(&inv(json!([])), env.dir.path(), now(), Some(&scoped));
    assert_eq!(after.pointer("/claude/accounts/a"), Some(&json!("ok")));
    for key in ["accounts", "sources", "observed_at", "resets"] {
        for other in ["b", "c"] {
            assert_eq!(
                after.pointer(&format!("/claude/{key}/{other}")),
                before.pointer(&format!("/claude/{key}/{other}")),
                "{key}.{other} moved under a refresh scoped to a"
            );
        }
    }
}
