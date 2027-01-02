//! Refusal quote-lines and the decide-door-first order on the ask gate.
use fno_agent::paths::AgentsHome;
use fno_agent::question_intake::{run_intake, IntakeRequest};
use std::path::{Path, PathBuf};

fn tmp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-quote-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(&p.join(".fno").join("agents"));
    home.ensure_root().unwrap();
    home
}

fn tmp_root(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-quote-root-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn req(question: &str, root: &Path) -> IntakeRequest {
    IntakeRequest {
        permission_hold: false,
        question: question.to_string(),
        template: false,
        ask: None,
        options: vec![],
        blocks: vec![],
        node: None,
        subject: None,
        audience: None,
        job: Vec::new(),
        why: None,
        session_id: Some("s1".to_string()),
        harness: None,
        cwd: Some("/repo/fno".to_string()),
        asker: Some("worker-1".to_string()),
        laws: vec![],
        rung: None,
        storage_root: root.to_path_buf(),
        index_path: None,
        journal_path: None,
        display_name: None,
        render_cap: None,
        op: None,
        event: None,
        images: Vec::new(),
        screens_dir: None,
    }
}

const QUESTION_FILE: &str = "\
---
recommend: 1
---

Is a net-zero Python repair legal with no grant?

## Options
1. Yes, net zero or less needs no grant.
    What happens next: unblocks four fixes today
2. Stay strict.
    What happens next: every Python fix waits on a grant

## Blocked because
the reconcile fix and the merge_close fix are both Python edits

## Why these options
the three readings leads have acted on

## Downside
a repair can hide a feature

## Recommendation
Option 1, the narrowest door: every later fix needs it.

## Not thought through
whether a net-zero move between files counts

## Reversible
costly

## Cost if wrong
the push allowance drops to 0

## Meanwhile
stops
";
#[test]
fn refusals_quote_the_line_they_read_and_the_shape_they_want() {
    let home = tmp_home("quote");
    let root = tmp_root("quote");
    let question = QUESTION_FILE
        .replace(
            "## Reversible\ncostly",
            "## Reversible\nyes, after a backup",
        )
        .replace(
            "    What happens next: every Python fix waits on a grant\n",
            "",
        );
    let mut r = req(&question, &root);
    r.node = Some("x-aaaa".to_string());
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 2);
    assert_eq!(answer.refusal.as_deref(), Some("context"));
    let joined = answer.lines.join("\n");
    assert!(joined.contains("reads 'yes, after a backup'"), "{joined}");
    assert!(joined.contains("exactly one word"), "{joined}");
    assert!(joined.contains("option 2"), "{joined}");
    assert!(joined.contains("'What happens next:'"), "{joined}");
    assert!(answer.qid.is_none(), "a refusal mints no id");
}

/// The command path, not the intake alone: the ask reads the live laws
/// itself, and the template word prints the template.
#[test]
#[allow(clippy::disallowed_methods)] // the binary under test; the runner's timeout bounds it
fn the_ask_command_reads_live_laws_and_prints_its_template() {
    let home = tmp_root("cmd");
    std::fs::create_dir_all(home.join(".fno")).unwrap();
    let law = serde_json::json!({
        "type": "operator_decision",
        "ts": chrono::Utc::now().to_rfc3339(),
        "source": "backlog",
        "data": {"decision_id": "d-0000abcd", "subject": "net-zero-python-repair",
                 "decision": "a net zero repair needs no grant",
                 "authority_source": "operator"},
    });
    std::fs::write(home.join(".fno/decisions.jsonl"), format!("{law}\n")).unwrap();
    let ask = |words: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_fno-agent"))
            .args(["compaction", "outstanding", "ask"])
            .args(words)
            .current_dir(&home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("FNO_AGENT_HOME", home.join(".fno/agents"))
            .output()
            .expect("the fno-agent binary runs")
    };

    let refused = ask(&[
        "Is a net zero python repair legal with no grant?",
        "--audience",
        "internal",
        "--why",
        "test",
    ]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("a live decision already rules on 'net-zero-python-repair'"),
        "{stderr}"
    );
    assert!(!stderr.contains("lookup failed"), "{stderr}");

    let template = ask(&["--question-file", "template"]);
    assert_eq!(template.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&template.stdout),
        fno_agent::question_intake::QUESTION_TEMPLATE
    );
}
