//! parity-stage: characterization
//! parity-oracle: fno.ledger_join.resolve_pr_sessions (deleted with its module)
//!
//! The goldens under tests/golden/post_merge/ were captured from the Python
//! legs by fixtures/post_merge/capture_driver.py while those legs lived. This
//! test rebuilds the identical fixture tree with `--build-only` (import-free,
//! no oracle run), drives the pr-watch subcommands through the production argv
//! door, and compares masked streams against the frozen goldens. A golden can
//! only be re-frozen by running the driver against the Python leg, never from
//! this binary. The pr-sessions goldens are the exception: the join moved off
//! ledger.json onto the event store's run rows, so its reason strings
//! (`no run history at`, `run history unreadable`, `no run row for`) were
//! rewritten by hand and the case rows reach the binary as seeded run rows.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

mod common;

const SUBJECT: &str = "pr-sessions";

/// Paths that vary per run mask to <CASE>, matching the capture driver's
/// mask(); the unreadable-store error text is machine-specific, so it
/// masks the same way the freeze did.
fn mask(text: &str, case_dir: &PathBuf) -> String {
    let mut text = text.to_string();
    for spelling in [case_dir.to_string_lossy().to_string()] {
        text = text.replace(&spelling, "<CASE>");
    }
    let real = fs::canonicalize(case_dir)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    if !real.is_empty() {
        text = text.replace(&real, "<CASE>");
    }
    // The unreadable-store reason carries SQLite's own error prose: the
    // golden pins the prefix and masks the error.
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        match line.find("run history unreadable: ") {
            Some(start) => {
                let from = start + "run history unreadable: ".len();
                let tail = &line[from..];
                match tail.find('"') {
                    Some(end) => out.push_str(&format!("{}<ERR>{}", &line[..from], &tail[end..])),
                    None => out.push_str(line),
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

/// The join reads run rows from the event store, so the case's ledger rows
/// seed a journal beside it as run_recorded carriers (a keyless row gets an
/// `fno_id` so the run fold keeps it), and a corrupt case's bytes become the
/// store itself. Returns the stdin payload naming that journal.
fn seed_runs_payload(case_dir: &std::path::Path) -> String {
    let case: Value =
        serde_json::from_str(&fs::read_to_string(case_dir.join("case.json")).expect("case.json"))
            .expect("case.json parses");
    let journal = case_dir.join("events.jsonl");
    match case.get("ledger_kind").and_then(Value::as_str) {
        Some("corrupt") => {
            let bytes = fs::read(case_dir.join("ledger.json")).expect("corrupt fixture");
            fs::write(fno_agent::event_store::store_path(&journal), bytes).expect("corrupt store");
        }
        Some(_) => {}
        None => {
            for (index, row) in case
                .get("ledger")
                .and_then(Value::as_array)
                .expect("ledger rows")
                .iter()
                .enumerate()
            {
                let mut run = row.clone();
                if let Some(obj) = run.as_object_mut() {
                    if !obj.contains_key("fno_id") && !obj.contains_key("session_id") {
                        obj.insert("fno_id".into(), Value::from(format!("case-run-{index}")));
                    }
                }
                let line = serde_json::json!({
                    "ts": "2026-01-01T00:00:00Z",
                    "type": "run_recorded",
                    "source": "target",
                    "data": {"run": run},
                })
                .to_string();
                fno_agent::event_store::append_envelope(&journal, &line, None)
                    .expect("seed run row");
            }
        }
    }
    serde_json::json!({
        "runs_journal": journal.to_string_lossy(),
        "pr": case.get("pr"),
        "repo_slug": case.get("slug"),
    })
    .to_string()
}

fn golden(key: &str, ext: &str) -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/post_merge")
        .join(format!("{key}.{ext}"));
    fs::read_to_string(path).ok()
}

#[test]
fn pr_sessions_matches_python_goldens() {
    if common::capture_mode() {
        // The driver is the capture path; a golden can only be re-frozen
        // against the Python leg.
        return;
    }
    let root = tempfile::tempdir().expect("fixture tempdir");
    let driver = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/post_merge/capture_driver.py");
    let built = Command::new(common::python_executable())
        .arg(&driver)
        .arg("--build-only")
        .arg(root.path())
        .output()
        .expect("capture_driver --build-only runs");
    assert!(
        built.status.success(),
        "--build-only failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let start = built
        .stdout
        .iter()
        .position(|&b| b == b'{')
        .expect("--build-only prints a JSON map");
    let map: Value = serde_json::from_slice(&built.stdout[start..]).expect("build map parses");
    let cases: HashMap<String, Value> = map["cases"]
        .as_array()
        .expect("cases list")
        .iter()
        .filter(|entry| {
            // Only this subject's cases carry a stdin payload; the mint and
            // ritual families build case dirs without one.
            entry["subject"].as_str().unwrap_or("pr-sessions") == SUBJECT
        })
        .map(|entry| {
            (
                entry["slug"].as_str().expect("case slug").to_string(),
                entry.clone(),
            )
        })
        .collect();
    assert!(!cases.is_empty(), "the corpus built no cases");

    for (slug, entry) in &cases {
        let case_dir = PathBuf::from(entry["dir"].as_str().expect("case dir"));
        let payload = seed_runs_payload(&case_dir);
        let out = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
            .args(["pr-watch", SUBJECT])
            .envs(fno_agent::test_run::self_owner_env())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .as_mut()
                    .expect("stdin piped")
                    .write_all(payload.as_bytes())?;
                let out = child.wait_with_output()?;
                Ok(out)
            })
            .expect("pr-watch pr-sessions runs");
        assert_eq!(
            out.status.code(),
            Some(0),
            "[{slug}] exit: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got = mask(&String::from_utf8_lossy(&out.stdout), &case_dir);
        let want = golden(slug, "out").unwrap_or_else(|| panic!("[{slug}] no frozen golden"));
        assert_eq!(got, want, "[{slug}] stdout");
    }
}

/// The mint subject: run the `pr-watch merge-cleanup-mint` arm per case and
/// compare the journal row's `data` against the frozen Python mint. `ts` and
/// the now-stamped `merged_at` mask to `<STAMP>`; keys re-sort alphabetically
/// to match the Python capture's `sort_keys` golden.
#[test]
fn mint_matches_python_goldens() {
    if common::capture_mode() {
        return;
    }
    let root = tempfile::tempdir().expect("fixture tempdir");
    let driver = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/post_merge/capture_driver.py");
    let built = Command::new(common::python_executable())
        .arg(&driver)
        .arg("--build-only")
        .arg(root.path())
        .output()
        .expect("capture_driver --build-only runs");
    assert!(
        built.status.success(),
        "--build-only failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let start = built
        .stdout
        .iter()
        .position(|&b| b == b'{')
        .expect("--build-only prints a JSON map");
    let map: Value = serde_json::from_slice(&built.stdout[start..]).expect("build map parses");
    let cases: Vec<Value> = map["cases"].as_array().expect("cases list").to_vec();
    assert!(!cases.is_empty(), "the corpus built no cases");

    // The mint subject's cases, keyed by slug: the driver labels every case;
    // the mint's four carry payloads + agents_home.
    let mint_cases: Vec<&Value> = cases
        .iter()
        .filter(|entry| entry["slug"].as_str().unwrap_or("").starts_with("mint_"))
        .collect();
    assert_eq!(mint_cases.len(), 4, "the mint corpus is four cases");

    for entry in mint_cases {
        let slug = entry["slug"].as_str().expect("case slug");
        let case_dir = PathBuf::from(entry["dir"].as_str().expect("case dir"));
        let payload = fs::read_to_string(case_dir.join("payload.json")).expect("payload");
        let home = case_dir.join("agents-home");
        let mut child = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
            .args(["pr-watch", "merge-cleanup-mint"])
            .env("FNO_AGENT_HOME", &home)
            .envs(fno_agent::test_run::self_owner_env())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("pr-watch merge-cleanup-mint runs");
        {
            use std::io::Write;
            child
                .stdin
                .as_mut()
                .expect("stdin piped")
                .write_all(payload.as_bytes())
                .expect("write payload");
        }
        let out = child.wait_with_output().expect("mint arm finishes");
        assert_eq!(
            out.status.code(),
            Some(0),
            "[{slug}] exit: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        // The journal row: the last merge_cleanup_requested envelope under
        // the agents home. The store commit replaced the file append, so
        // the row reads back through the store query against the same
        // journal path. Keys re-sort alphabetically (BTreeMap) to match the
        // Python capture's sort_keys golden; the volatile merged_at masks.
        let rows = fno_agent::event_store::query_events(
            &home.join("events.jsonl"),
            &fno_agent::event_store::EventQuery {
                types: vec!["merge_cleanup_requested".to_string()],
                ..Default::default()
            },
        )
        .expect("store read");
        let row: Value =
            serde_json::from_str(&rows.last().expect("the mint wrote one journal row").line)
                .expect("envelope json");
        let mut data = row["data"].clone();
        if slug == "mint_merged_at_missing" {
            data["merged_at"] = Value::String("<STAMP>".into());
        }
        let sorted: std::collections::BTreeMap<String, Value> = data
            .as_object()
            .expect("data object")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let got = serde_json::to_string(&sorted).expect("serialize sorted data");
        let want = golden(slug, "out").unwrap_or_else(|| panic!("[{slug}] no frozen golden"));
        assert_eq!(got + "\n", want, "[{slug}] mint data");
    }
}

/// The ritual subject: drive the `pr-watch ritual` arm per case against the
/// frozen Python receipts. The Python oracle (the pre-port `_ritual.py`) is
/// restored only by the capture driver's pin; this test never re-freezes. The
/// mutex-held case seeds a REAL claim through the production claim CLI so the
/// arm's acquire reads HeldByOther the way the capture's stubbed exit 1 read.
#[test]
fn ritual_matches_python_goldens() {
    if common::capture_mode() {
        return;
    }
    let root = tempfile::tempdir().expect("fixture tempdir");
    let driver = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/post_merge/capture_driver.py");
    let built = Command::new(common::python_executable())
        .arg(&driver)
        .arg("--build-only")
        .arg(root.path())
        .output()
        .expect("capture_driver --build-only runs");
    assert!(
        built.status.success(),
        "--build-only failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let start = built
        .stdout
        .iter()
        .position(|&b| b == b'{')
        .expect("--build-only prints a JSON map");
    let map: Value = serde_json::from_slice(&built.stdout[start..]).expect("build map parses");
    let mut ritual_cases: Vec<Value> = map["cases"]
        .as_array()
        .expect("cases list")
        .iter()
        .filter(|entry| entry["slug"].as_str().unwrap_or("").starts_with("ritual_"))
        .cloned()
        .collect();
    ritual_cases.sort_by_key(|entry| entry["slug"].as_str().unwrap_or("").to_string());
    assert_eq!(ritual_cases.len(), 8, "the ritual corpus is eight cases");

    // Every case runs before the test fails, so one run prints every mismatch.
    let mut mismatches: Vec<String> = Vec::new();

    for entry in ritual_cases {
        let slug = entry["slug"].as_str().expect("case slug").to_string();
        let case_dir = PathBuf::from(entry["dir"].as_str().expect("case dir"));
        let case: Value =
            serde_json::from_str(&fs::read_to_string(case_dir.join("case.json")).expect("case"))
                .expect("case.json parses");
        let env = &case["env"];
        // Hermetic on purpose: clear the ambient session, then apply exactly
        // the pins the capture child applied.
        let base = |cmd: &mut Command| {
            cmd.env_clear();
            for (k, v) in env.as_object().expect("case env object") {
                cmd.env(k, v.as_str().expect("env string value"));
            }
            for (k, v) in fno_agent::test_run::self_owner_env() {
                cmd.env(k, v);
            }
        };
        let slug_for_seed = slug.clone();
        if slug_for_seed == "ritual_mutex_held" {
            // A live foreign holder: pid 1 outlives the test, so the claim
            // classifies LIVE and is not stealable.
            let key = format!("reconcile:pr-{}", case["pr"].as_i64().expect("pr"));
            let mut seed = Command::new(env!("CARGO_BIN_EXE_fno-agent"));
            base(&mut seed);
            let st = seed
                .args([
                    "claim",
                    "acquire",
                    &key,
                    "--holder",
                    "parity-other",
                    "--ttl",
                    "15m",
                    "--pid",
                    "1",
                ])
                .current_dir(&case_dir)
                .output()
                .expect("claim seed runs");
            assert!(st.status.success(), "[{slug}] claim seed failed");
        }
        let pr = case["pr"].as_i64().expect("pr");
        let mut argv = vec!["pr-watch".to_string(), "ritual".to_string(), pr.to_string()];
        if case["autonomous"].as_bool().unwrap_or(false) {
            argv.push("--autonomous".to_string());
        }
        let mut run = Command::new(env!("CARGO_BIN_EXE_fno-agent"));
        base(&mut run);
        let out = run
            .args(&argv)
            .current_dir(&case_dir)
            .output()
            .expect("pr-watch ritual runs");
        let got_out = mask(&String::from_utf8_lossy(&out.stdout), &case_dir);
        let want_out = golden(&slug, "out").unwrap_or_else(|| panic!("[{slug}] no frozen golden"));
        if got_out != want_out {
            mismatches.push(format!(
                "[{slug}] stdout\n--- golden:\n{want_out}\n--- got:\n{got_out}"
            ));
        }
        let got_err = mask(&String::from_utf8_lossy(&out.stderr), &case_dir);
        let want_err = golden(&slug, "err").unwrap_or_default();
        if got_err != want_err {
            mismatches.push(format!(
                "[{slug}] stderr\n--- golden:\n{want_err}\n--- got:\n{got_err}"
            ));
        }
        let want_exit: i32 = golden(&slug, "exit")
            .unwrap_or_else(|| panic!("[{slug}] no frozen exit"))
            .trim()
            .parse()
            .expect("exit golden parses");
        let got_exit = out.status.code();
        if got_exit != Some(want_exit) {
            mismatches.push(format!(
                "[{slug}] exit: golden {want_exit}, got {got_exit:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
