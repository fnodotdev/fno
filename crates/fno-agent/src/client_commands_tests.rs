#![cfg(test)]

//! `client_commands` resume-argv parity test, file-backed to keep the host small.

use super::*;

#[test]
fn shell_quote_round_trips_shell_arguments() {
    for value in [
        "",
        "plain/path",
        "space here",
        "a'b",
        "$(touch nope)",
        "line\nbreak",
    ] {
        let quoted = shlex_quote(value);
        assert_eq!(shlex::split(&quoted), Some(vec![value.to_owned()]));
    }
}

#[test]
fn session_id_field_and_resume_argv_contract() {
    // Pin ambient dispatch dirs empty; they fold into the codex grant and
    // break the byte-identity argv pinned below.
    std::env::remove_var("FNO_WORKER_ADD_DIRS");
    assert_eq!(session_id_field("claude"), Some("short_id"));
    // The claude exception is the whole table now: every other harness
    // resolves through resume_session_id's harness_session_id fallback, so
    // the match carries no per-name arm to rot when a harness lands.
    assert_eq!(session_id_field("codex"), None);
    assert_eq!(session_id_field("unknown"), None);
    let worker = serde_json::json!({ "short_id": "8hexjob", "harness_session_id": "canon-id" });
    assert_eq!(resume_session_id(&worker, "claude"), "8hexjob");
    // A claude PANE row carries no short_id by design; the fallback keeps it
    // resumable instead of reporting "no session id" for a row that has one.
    let pane = serde_json::json!({ "harness_session_id": "canon-id" });
    assert_eq!(resume_session_id(&pane, "claude"), "canon-id");
    assert_eq!(resume_session_id(&pane, "codex"), "canon-id");
    assert_eq!(resume_session_id(&pane, "pi"), "canon-id");

    // --cd lands the resume in the row's own tree instead of the session
    // directory codex defaults to. It sits BEFORE the subcommand, where
    // codex's globals go. The raw spliced argv then composes with the
    // declared pre_exec (the shared-daemon ownership assertion), so the
    // rendered shape is one `sh -c` whose script runs the daemon start and
    // execs the filled resume.
    //
    // The `-c sandbox_workspace_write.writable_roots` grant is GONE from
    // this argv on purpose: codex 0.156.1 refuses that override paired with
    // `--remote` ("Configure additional workspace roots on the server"),
    // and the declared codex resume form carries `--remote unix://`, so the
    // pair failed every interactive resume of a reaped row. The roots still
    // reach the thread through the turn carrier (pinned below).
    let composed = |argv: &[&str]| -> Vec<String> {
        let script = format!(
            "'codex' 'app-server' 'daemon' 'start'; exec {}",
            argv.iter()
                .map(|t| format!("'{t}'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        vec!["sh".into(), "-c".into(), script]
    };
    assert_eq!(
        build_resume_argv("codex", "uuid-1", Some("/path/that/does/not/exist")),
        Some(composed(&[
            "codex",
            "-c",
            "features.memories=false",
            "--cd",
            "/path/that/does/not/exist",
            "resume",
            "uuid-1",
            "--remote",
            "unix://",
        ]))
    );
    // The roots the dropped override would have carried still resolve, and
    // the delivery lane widens a resolved workspaceWrite posture with them
    // on every turn (`codex_inject::inject` -> `sandbox_policy_with_roots`)
    // - that is how they reach the thread without the refused argv pair.
    let roots = crate::provider::codex_writable_roots(Path::new("/path/that/does/not/exist"));
    assert!(
        roots
            .iter()
            .any(|r| r == "/path/that/does/not/exist/.fno/plans"),
        "plan root resolves for the turn carrier: {roots:?}"
    );
    let policy = crate::codex_thread::sandbox_policy_with_roots(
        &serde_json::json!({"type": "workspaceWrite", "writableRoots": []}),
        &roots,
    );
    assert_eq!(policy["writableRoots"], serde_json::json!(roots));
    // No cwd means no --cd: a bare flag fails parsing, and inventing a
    // directory is the wrong-tree failure this exists to prevent.
    assert_eq!(
        build_resume_argv("codex", "uuid-2", None),
        Some(composed(&[
            "codex",
            "-c",
            "features.memories=false",
            "resume",
            "uuid-2",
            "--remote",
            "unix://"
        ]))
    );
    // An EMPTY cwd is absent too, which is what Python's `if cwd` does.
    // Pinned here because nothing else is: drop the `.filter` and this is
    // the only assertion that fails, instead of a bare `--cd ""` reaching
    // codex, which cannot start on it.
    assert_eq!(
        build_resume_argv("codex", "uuid-3", Some("")),
        Some(composed(&[
            "codex",
            "-c",
            "features.memories=false",
            "resume",
            "uuid-3",
            "--remote",
            "unix://"
        ])),
        "empty cwd must be treated as absent, matching the Python twin"
    );
    assert_eq!(
        build_resume_argv("claude", "abc123", None),
        Some(vec!["claude".into(), "--resume".into(), "abc123".into()])
    );
    assert_eq!(
        build_resume_argv("gemini", "g-1", None),
        Some(vec!["gemini".into(), "--resume".into(), "g-1".into()])
    );
    assert_eq!(
        build_resume_argv("opencode", "ses_1", None),
        Some(vec!["opencode".into(), "--session".into(), "ses_1".into()])
    );
    // The measured primitive (fresh process quoting an earlier turn's
    // token over `--conversation`, 2026-08-26): the argv renders, and a
    // row carrying a canonical harness_session_id reaches it. No spawn
    // lane records one yet, so `resume` on today's agy rows still stops
    // at the missing-session-id refusal.
    assert_eq!(
        build_resume_argv("agy", "x", None),
        Some(vec!["agy".into(), "--conversation".into(), "x".into()])
    );
}

/// The law-D2402 gate on the heal persist (node x-4af9), proven through the
/// watchdog's own adoption entry: a session with no launch record and no law
/// join trigger still resolves (the caller reaches it) but the registry gains
/// no row; the same session with a law marker persists exactly as before.
#[test]
fn a_heal_of_a_law_refused_session_resolves_without_persisting() {
    let _root = crate::paths::DeclaredRoot::declare("store-heal-law-gate");
    let dir = tempfile::TempDir::new().unwrap();
    let registry_path = dir.path().join("registry.json");
    let sid = "b2c3d4e5-1111-2222-3333-444455556666";
    // Refuse arm: no launch record, no marker. The row comes back for
    // reach; nothing persists.
    let row = crate::store_heal::adopt_codex_rollout(
        sid,
        "/work",
        &dir.path().join("rollout.jsonl"),
        &registry_path,
        "b2c3d4e5",
        "",
    )
    .unwrap();
    assert_eq!(
        row.get("name").and_then(serde_json::Value::as_str),
        Some(crate::identity::canonical_handle(sid).as_str())
    );
    let persisted = crate::state::try_load_registry(&registry_path)
        .ok()
        .flatten()
        .map(|r| r.entries.is_empty())
        .unwrap_or(true);
    assert!(persisted, "no adopted row may land without a law cause");

    // Admit arm: the same session with a skill trigger persists as before
    // the gate, stamped origin adopted.
    crate::join_marker::write_marker(dir.path(), "codex", sid, "skill:review").unwrap();
    let row = crate::store_heal::adopt_codex_rollout(
        sid,
        "/work",
        &dir.path().join("rollout.jsonl"),
        &registry_path,
        "b2c3d4e5",
        "",
    )
    .unwrap();
    assert_eq!(
        row.get("name").and_then(serde_json::Value::as_str),
        Some(crate::identity::canonical_handle(sid).as_str())
    );
    let registry = crate::state::load_registry(&registry_path).unwrap();
    assert_eq!(registry.entries.len(), 1);
    let origin = registry.entries.first().and_then(|e| e.origin.as_deref());
    assert_eq!(origin, Some("adopted"));
}
