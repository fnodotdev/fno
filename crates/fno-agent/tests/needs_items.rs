//! `fno-agent needs --items` (AC1-ERR): a question store that exists but
//! cannot be read names itself in `sources` and the exit is non-zero. The
//! output never shows an empty `items` as a clean read.
//!
//! The `--answer` door is covered too: `--option` is bounded to positive
//! numbers at parse, so 0 refuses with the range named and 1 passes parse
//! and fails later at item lookup.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workdir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("needs-items-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    dir
}

/// `FNO_AGENT_HOME=<dir>/fno-agent` so the journals resolve under `<dir>`.
fn run(home_parent: &Path, cwd: &Path) -> (Option<i32>, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .args(["needs", "--items"])
        .current_dir(cwd)
        .env("FNO_AGENT_HOME", home_parent.join("fno-agent"))
        .envs(fno_agent::test_run::self_owner_env())
        .output()
        .expect("binary spawns");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let parsed: Value = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (out.status.code(), parsed)
}

#[test]
fn unreadable_question_store_is_a_named_source_and_a_nonzero_exit() {
    let dir = workdir("unreadable");
    // A DIRECTORY named questions.jsonl: it exists and cannot be read.
    std::fs::create_dir_all(dir.join("questions.jsonl")).unwrap();
    let (code, parsed) = run(&dir, &dir);
    assert_eq!(code, Some(1), "exit is non-zero on an unreadable store");
    let sources = parsed
        .get("sources")
        .and_then(Value::as_array)
        .expect("sources array");
    let questions = sources
        .iter()
        .find(|s| s.get("store").and_then(Value::as_str) == Some("questions.jsonl"))
        .expect("questions store named");
    assert_eq!(questions.get("readable"), Some(&Value::Bool(false)));
}

#[test]
fn answer_option_zero_refuses_at_parse_and_one_admits() {
    let dir = workdir("option-zero");
    let refuse = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .args([
            "needs",
            "--answer",
            "zz-fake-id",
            "--option",
            "0",
            "--sink",
            "mux",
        ])
        .current_dir(&dir)
        .env("FNO_AGENT_HOME", dir.join("fno-agent"))
        .envs(fno_agent::test_run::self_owner_env())
        .output()
        .expect("binary spawns");
    assert_eq!(refuse.status.code(), Some(2), "exit 2 on --option 0");
    let stderr = String::from_utf8_lossy(&refuse.stderr);
    assert!(
        stderr.contains("positive option number"),
        "refusal names the legal range, got: {stderr}"
    );
    let admit = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .args([
            "needs",
            "--answer",
            "zz-fake-id",
            "--option",
            "1",
            "--sink",
            "mux",
        ])
        .current_dir(&dir)
        .env("FNO_AGENT_HOME", dir.join("fno-agent"))
        .envs(fno_agent::test_run::self_owner_env())
        .output()
        .expect("binary spawns");
    assert_eq!(
        admit.status.code(),
        Some(2),
        "exit 2 comes from item lookup, not parse"
    );
    let admit_err = String::from_utf8_lossy(&admit.stderr);
    assert!(
        admit_err.contains("not found: zz-fake-id"),
        "option 1 passes parse and reaches the lookup, got: {admit_err}"
    );
}
