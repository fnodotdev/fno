use super::*;
use crate::AgentStatus;

fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loop-lead-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_manifest(root: &Path, scope: &str, session: &str, shape: &str) -> PathBuf {
    let path = manifest_path(root, scope).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = format!(
        "---\nfno_id: 20260904T000000Z-kg1-abcdef\nscope: {scope}\nshape: {shape}\n\
             harness: claude\nharness_session_id: {session}\nowner_pid: 1\n\
             budget_max_iterations: 40\nrespawn_count: 0\nrespawn_ceiling: 4\n---\n"
    );
    fs::write(&path, body).unwrap();
    path
}

fn row(name: &str, session: &str, scope: Option<&str>, status: AgentStatus) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "cwd": "/tmp",
        "status": status,
        "created_at": "2026-09-04T00:00:00Z",
        "harness": "claude",
        "harness_session_id": session,
        "role_level": scope.map(|_| 2),
        "role_scope": scope,
        "role_grantor": scope.map(|_| "human"),
    })
}

fn registry_file(dir: &Path, rows: &[serde_json::Value]) -> PathBuf {
    let path = dir.join("registry.json");
    fs::write(
        &path,
        serde_json::json!({"schema_version": 11, "agents": rows}).to_string(),
    )
    .unwrap();
    path
}

/// Write a leads manifest with full field control for the org tests:
/// scope, session, and the recency stamp the superseded read compares.
fn write_org_manifest(root: &Path, scope: &str, session: &str, created_at: &str) -> PathBuf {
    let leads = root.join("space-a").join("leads");
    let path = leads.join(format!("{scope}.md"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = format!(
        "---\nscope: {scope}\nshape: pass\nharness: claude\n\
             harness_session_id: {session}\nowner_pid: 1\ncreated_at: {created_at}\n\
             role_scope: {scope}\nrole_level: 2\nrole_grantor: operator\n---\n"
    );
    fs::write(&path, body).unwrap();
    path
}

/// A roster snapshot that decides nothing: every candidate stays listed.
/// Unknown answers for a read that failed or carries no rows, and
/// absence from a roster never proves death.
fn no_verdict_roster() -> crate::claude_roster::ClaudeAgentsSnapshot {
    crate::claude_roster::ClaudeAgentsSnapshot::unknown("no roster in this test")
}

#[test]
fn a_dead_owner_pid_cannot_drop_a_live_holder() {
    // AC4-HP: owner_pid is a reaped pid (ESRCH), yet the roster lists
    // the holder working under a live pid. The manifest lists.
    let root = tmp("verdict-live");
    let sess = "ffff6666-0000-4000-8000-000000000006";
    let mut child = std::process::Command::new("true")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let dead_pid = child.id();
    child.wait().unwrap();
    let m = write_org_manifest(&root, "x-live", sess, "2026-09-18T21:00:00Z");
    // write_org_manifest stamps owner_pid: 1; re-stamp with the reaped
    // pid so the test pins the exact false-dead shape the node reports.
    let body = fs::read_to_string(&m).unwrap().replacen(
        "owner_pid: 1",
        &format!("owner_pid: {dead_pid}"),
        1,
    );
    fs::write(&m, body).unwrap();
    let short = &sess[..8];
    let roster = || {
        crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
            crate::claude_roster::ClaudeAgentRow::new(short, Some("working"))
                .with_pid(Some(std::process::id())),
        ])
    };
    let out = org_vacancies(
        &root,
        &[],
        &roster,
        &|_| None,
        12 * 3600,
        chrono::Utc::now(),
    );
    assert_eq!(out.len(), 1, "the live holder stays listed: {out:?}");
    assert_eq!(out[0].manifest_session.as_deref(), Some(sess));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn an_unknown_roster_decides_nothing() {
    // AC3-ERR: a failed roster read must never read as death. Every
    // unheld, non-superseded manifest stays listed.
    let root = tmp("verdict-unknown");
    let sess = "aaaa7777-0000-4000-8000-000000000007";
    write_org_manifest(&root, "x-unk", sess, "2026-09-18T21:00:00Z");
    let out = org_vacancies(
        &root,
        &[],
        &no_verdict_roster,
        &|_| None,
        12 * 3600,
        chrono::Utc::now(),
    );
    assert_eq!(out.len(), 1, "unknown roster, candidate stays: {out:?}");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn manifest_and_registry_sessions_differ_is_split() {
    let root = tmp("split");
    let reg = registry_file(
        &root,
        &[row(
            "successor",
            "bbbb2222-0000-4000-8000-000000000002",
            Some("alpha"),
            AgentStatus::Idle,
        )],
    );
    write_manifest(
        &root,
        "alpha",
        "aaaa1111-0000-4000-8000-000000000001",
        "org",
    );
    let state = lead_state(&root, Some("alpha"), None, None, &reg);
    assert_eq!(state.split, Some(true));
    assert_eq!(
        state.manifest_session.as_deref(),
        Some("aaaa1111-0000-4000-8000-000000000001")
    );
    assert_eq!(
        state.registry_session.as_deref(),
        Some("bbbb2222-0000-4000-8000-000000000002")
    );
    // The mail_envelope join contract, on both liveness sides: a
    // dead twin never answers a live name, a live twin never answers
    // a terminal name, and a side that still matches two rows refuses.
    // The reversible word keeps its reader truth: an Orphaned twin with
    // a live pid stays live-kept and one with a reaped pid stays
    // terminal-kept, so the joins key on proof, not the word.
    let mut orphan_dead = row("lead", "s-3", None, AgentStatus::Orphaned);
    orphan_dead["pid"] = serde_json::json!(crate::row_verdict::reaped_pid());
    let mut quiet_live = row("quiet", "s-5", None, AgentStatus::Orphaned);
    quiet_live["pid"] = serde_json::json!(std::process::id());
    let dir = tmp("name-join");
    let rows = [
        row("successor", "s-1", None, AgentStatus::Live),
        row("successor", "s-2", None, AgentStatus::Exited),
        orphan_dead,
        row("lead", "s-4", None, AgentStatus::Exited),
        quiet_live,
    ];
    registry_file(&dir, &rows);
    let reg = crate::state::load_registry(&dir.join("registry.json")).unwrap();
    assert!(matches!(
        live_name_join(&reg.entries, "successor"),
        NameJoin::One(_)
    ));
    assert!(matches!(
        live_name_join(&reg.entries, "lead"),
        NameJoin::None
    ));
    assert!(matches!(
        terminal_name_join(&reg.entries, "successor"),
        NameJoin::One(_)
    ));
    assert!(matches!(
        terminal_name_join(&reg.entries, "lead"),
        NameJoin::Ambiguous
    ));
    assert!(matches!(
        terminal_name_join(&reg.entries, "quiet"),
        NameJoin::None
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_project_map_answers_unknown_not_no_team() {
    // The scan degrades to raw spellings when the map errs, so an empty
    // answer can be an alias miss. That must read as unknown, never as a
    // clean "no live teamed row".
    let root = tmp("nomap");
    let reg = registry_file(
        &root,
        &[row(
            "other-lead",
            "cccc3333-0000-4000-8000-000000000003",
            Some("gamma"),
            AgentStatus::Busy,
        )],
    );
    let projects: Result<std::collections::HashMap<String, String>, String> =
        Err("no work.workspaces in any candidate config.toml".to_string());
    let state = lead_state_with_projects(&root, Some("alpha"), None, None, &reg, &projects);
    assert_eq!(state.teamed, None);
    assert_eq!(state.live, None);
    let reason = state.unknown_reason.unwrap();
    assert!(
        reason.contains("project map unreadable"),
        "reason was {reason}"
    );
}

#[test]
fn unreadable_registry_answers_unknown_never_clean_false() {
    let root = tmp("unreadable");
    let bad = root.join("not-a-registry.json");
    fs::write(&bad, "{ this is not json").unwrap();
    let state = lead_state(&root, Some("alpha"), None, None, &bad);
    assert_eq!(state.live, None);
    assert_eq!(state.teamed, None);
    assert_eq!(state.split, None);
    let reason = state.unknown_reason.unwrap();
    assert!(reason.contains("registry"), "reason was {reason}");
}

#[test]
fn term_replace_without_reason_refuses_and_leaves_manifest_unchanged() {
    let root = tmp("term-noreason");
    let sid = "aaaa1111-0000-4000-8000-000000000001";
    write_manifest(&root, "alpha", sid, "pass");
    let events = root.join("events.jsonl");
    let declare = |term: &str, extra: Vec<String>| {
        let mut args = vec![
            "--scope".to_string(),
            "alpha".to_string(),
            "--term".to_string(),
            term.to_string(),
            "--root".to_string(),
            root.display().to_string(),
            "--events-path".to_string(),
            events.display().to_string(),
        ];
        args.extend(extra);
        run_lead_term(&args)
    };
    assert_eq!(declare("span:48h", vec![]), 0);
    assert_eq!(declare("span:120h", vec![]), 1);
    let content = std::fs::read_to_string(manifest_path(&root, "alpha").unwrap()).unwrap();
    assert!(
        content.lines().any(|l| l.trim() == "term: span:48h"),
        "extension without --reason must not touch the manifest: {content}"
    );
    assert_eq!(
        declare(
            "span:120h",
            vec![
                "--reason".to_string(),
                "overstayed; handing off soon".to_string()
            ],
        ),
        0
    );
    let content = std::fs::read_to_string(manifest_path(&root, "alpha").unwrap()).unwrap();
    assert!(content.lines().any(|l| l.trim() == "term: span:120h"));
    assert!(content
        .lines()
        .any(|l| l.trim() == "term_reason: overstayed; handing off soon"));
}

/// Arming refuses an id no transcript can match and writes nothing. A
/// re-arm replaces the session and fno_id in place and clears the
/// cancel signal. A disabled lead loop removes the manifest.
#[test]
fn arm_refuses_short_ids_rearms_in_place_and_disarms_when_off() {
    let root = tmp("arm-manifest");
    let spec = |session: &str| ManifestSpec {
        scope: "x-a".into(),
        harness_session_id: Some(session.into()),
        owner_cwd: Some("/repo".into()),
        ..Default::default()
    };
    let path = manifest_path(&root, "x-a").unwrap();
    for bogus in ["7c5dcf5d", "t-x1069-glm", ""] {
        let err = arm_manifest(&root, &spec(bogus), true).unwrap_err();
        assert!(
            err.contains("transcript basename") || err.contains("harness session id"),
            "{err}"
        );
    }
    assert!(!path.exists());
    let read =
        |p: &Path| crate::loopcheck::parse_lead_manifest(&fs::read_to_string(p).unwrap()).unwrap();
    let first = "11111111-1111-4111-8111-111111111111";
    let second = "22222222-2222-4222-8222-222222222222";
    let armed = arm_manifest(&root, &spec(first), true).unwrap().unwrap();
    let first_id = read(&armed).fno_id;
    fs::write(path.with_extension("cancelled"), "").unwrap();
    assert_eq!(
        arm_manifest(&root, &spec(second), true).unwrap(),
        Some(path.clone())
    );
    let rearmed = read(&path);
    assert_eq!(rearmed.harness_session_id.as_deref(), Some(second));
    assert_ne!(rearmed.fno_id, first_id);
    assert!(!path.with_extension("cancelled").exists());
    assert_eq!(arm_manifest(&root, &spec(second), false).unwrap(), None);
    assert!(!path.exists());
    let _ = fs::remove_dir_all(&root);
}
