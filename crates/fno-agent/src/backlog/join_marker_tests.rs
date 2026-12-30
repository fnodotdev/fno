use super::*;

fn rows_for(session: &str) -> usize {
    crate::state::try_load_registry(&AgentsHome::shared_registry_json())
        .ok()
        .flatten()
        .map(|r| {
            r.entries
                .iter()
                .filter(|e| e.harness_session_id.as_deref() == Some(session))
                .count()
        })
        .unwrap_or(0)
}

struct EnvClear(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl EnvClear {
    fn new(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in keys {
            std::env::remove_var(k);
        }
        Self(saved)
    }
}
impl Drop for EnvClear {
    fn drop(&mut self) {
        for (k, v) in &self.0 {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[test]
fn session_join_writes_the_row_on_a_law_trigger_and_refuses_hook_context() {
    let _root = crate::paths::DeclaredRoot::declare("session-join");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    let sid = "0f1e2d3c-aaaa-bbbb-cccc-000000000001";

    // AC2: a hook's call writes nothing.
    std::env::set_var(HOOK_CONTEXT_ENV, "1");
    assert!(join(home.root(), "claude", sid, "command").is_err());
    assert!(!is_joined(home.root(), "claude", sid));
    assert_eq!(rows_for(sid), 0);
    std::env::remove_var(HOOK_CONTEXT_ENV);

    // AC1: a law trigger joins with one row and the marker; a second
    // join of the same word changes nothing.
    assert_eq!(
        join(home.root(), "claude", sid, "skill:review"),
        Ok(JoinOutcome::Joined)
    );
    assert!(is_joined(home.root(), "claude", sid));
    assert_eq!(rows_for(sid), 1);
    // A join is not a hold: the row carries no bus-only stamp, and it
    // has a birth date the orphan sweep can age.
    let row = crate::state::load_registry(&AgentsHome::shared_registry_json())
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.harness_session_id.as_deref() == Some(sid))
        .unwrap();
    assert_eq!(row.delivery_policy, None);
    assert!(!row.created_at.is_empty());
    assert_eq!(
        join(home.root(), "claude", sid, "skill:review"),
        Ok(JoinOutcome::AlreadyJoined)
    );
    assert_eq!(rows_for(sid), 1);

    assert!(marker_path(home.root(), "claude", "../x").is_none());
}

/// The law read over every marker word a carrier can stamp, plus the
/// absent case: only a /fno: skill other than using-fno, a prompt naming
/// one, /fno:fno-me, or spawn birth adopts (user law D2402). An absent,
/// legacy-empty or `command` marker is not a law cause.
#[test]
fn adoption_trigger_reads_the_trigger_word() {
    let _root = crate::paths::DeclaredRoot::declare("adoption-trigger");
    let home = AgentsHome::from_env();
    let root = home.root();
    std::fs::create_dir_all(root).unwrap();

    assert_eq!(adoption_trigger(root, "claude", "absent-sid"), None);
    write_marker(root, "claude", "legacy-sid", "").unwrap();
    assert_eq!(adoption_trigger(root, "claude", "legacy-sid"), None);
    write_marker(root, "claude", "cmd-sid", "command").unwrap();
    assert_eq!(adoption_trigger(root, "claude", "cmd-sid"), None);
    write_marker(root, "claude", "preamble-sid", "skill:using-fno").unwrap();
    assert_eq!(adoption_trigger(root, "claude", "preamble-sid"), None);

    write_marker(root, "claude", "skill-sid", "skill:review").unwrap();
    assert_eq!(
        adoption_trigger(root, "claude", "skill-sid"),
        Some("skill:review".to_string())
    );
    write_marker(root, "codex", "prompt-sid", "prompt:fix").unwrap();
    assert_eq!(
        adoption_trigger(root, "codex", "prompt-sid"),
        Some("prompt:fix".to_string())
    );
    write_marker(root, "claude", "fno-me-sid", "fno-me").unwrap();
    assert_eq!(
        adoption_trigger(root, "claude", "fno-me-sid"),
        Some("fno-me".to_string())
    );
    write_marker(root, "claude", "spawn-sid", "spawn").unwrap();
    assert_eq!(
        adoption_trigger(root, "claude", "spawn-sid"),
        Some("spawn".to_string())
    );
}

/// A bare-command join stamps the non-adopting default and mints no row;
/// a later law trigger escalates the marker and that escalation is the
/// moment the row lands; a later command can neither downgrade the word
/// nor duplicate the row.
#[test]
fn a_join_registers_only_on_a_law_trigger_and_escalates() {
    let _root = crate::paths::DeclaredRoot::declare("join-escalation");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    let sid = "0f1e2d3c-aaaa-bbbb-cccc-000000000002";

    assert_eq!(
        join(home.root(), "claude", sid, "command"),
        Ok(JoinOutcome::Joined)
    );
    assert!(is_joined(home.root(), "claude", sid));
    assert_eq!(rows_for(sid), 0, "a bare command is not a law cause");
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(word, "command");

    assert_eq!(
        join(home.root(), "claude", sid, "skill:review"),
        Ok(JoinOutcome::Joined)
    );
    assert_eq!(rows_for(sid), 1, "the escalation is when the row lands");
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(word, "skill:review");

    assert_eq!(
        join(home.root(), "claude", sid, "command"),
        Ok(JoinOutcome::AlreadyJoined)
    );
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(word, "skill:review", "a command never downgrades");
    assert_eq!(rows_for(sid), 1);

    // The law's second named trigger: /fno:fno-me adopts the same way,
    // from a bare-command marker.
    let sid2 = "0f1e2d3c-aaaa-bbbb-cccc-000000000003";
    assert_eq!(
        join(home.root(), "claude", sid2, "command"),
        Ok(JoinOutcome::Joined)
    );
    assert_eq!(
        join(home.root(), "claude", sid2, "fno-me"),
        Ok(JoinOutcome::Joined)
    );
    assert_eq!(rows_for(sid2), 1, "fno-me registers");
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid2).unwrap()).unwrap();
    assert_eq!(word, "fno-me");
}

/// Mail then Target: an ordinary adopting skill must not strand a later
/// Governed one at the old word (the join_marker.rs:122 bug this plan
/// fixes), the escalation registers no second row, and a later mail never
/// downgrades the marker back to Adopting.
#[test]
fn an_adopting_marker_escalates_to_a_governed_one_and_never_downgrades() {
    let _root = crate::paths::DeclaredRoot::declare("join-governed-escalation");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    let sid = "0f1e2d3c-aaaa-bbbb-cccc-000000000004";

    assert_eq!(
        join(home.root(), "claude", sid, "skill:mail"),
        Ok(JoinOutcome::Joined)
    );
    assert_eq!(rows_for(sid), 1, "the first adopting word registers");
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(word, "skill:mail");

    assert_eq!(
        join(home.root(), "claude", sid, "skill:target"),
        Ok(JoinOutcome::Joined),
        "a Governed word over an Adopting one escalates, not AlreadyJoined"
    );
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(
        word, "skill:target",
        "skill:mail then skill:target must not stay stuck at skill:mail"
    );
    assert_eq!(
        rows_for(sid),
        1,
        "the escalation to Governed registers no second row"
    );

    assert_eq!(
        join(home.root(), "claude", sid, "skill:mail"),
        Ok(JoinOutcome::AlreadyJoined)
    );
    let word = std::fs::read_to_string(marker_path(home.root(), "claude", sid).unwrap()).unwrap();
    assert_eq!(
        word, "skill:target",
        "a later mail never downgrades a Governed marker"
    );
    assert_eq!(rows_for(sid), 1);
}

#[test]
fn session_join_gates_the_preamble() {
    let _root = crate::paths::DeclaredRoot::declare("session-join-due");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    let root = home.root();
    let sid = "s-due";
    let dir = std::env::temp_dir().join(format!("sj-due-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let boundary = |epoch: i64| {
        let ts = chrono::DateTime::from_timestamp(epoch, 0)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let p = dir.join(format!("t-{epoch}.jsonl"));
        std::fs::write(
                &p,
                format!("{{\"type\":\"summary\",\"subtype\":\"compact_boundary\",\"timestamp\":\"{ts}\"}}\n"),
            )
            .unwrap();
        p
    };
    let t1 = boundary(1_000);

    // AC4: an unjoined session is never due, on a fresh machine too.
    assert!(!preamble_due(root, "codex", sid, Some(&t1), false));

    // AC3: joined, taught once, due once more after a newer boundary.
    write_marker(root, "codex", sid, "command").unwrap();
    assert!(preamble_due(root, "codex", sid, Some(&t1), true));
    assert!(!preamble_due(root, "codex", sid, Some(&t1), true));
    let t2 = boundary(2_000);
    assert!(preamble_due(root, "codex", sid, Some(&t2), true));
    assert!(!preamble_due(root, "codex", sid, Some(&t2), true));

    // The mail lesson keeps its own stamp.
    assert!(crate::mail_teach::teach_if_due_at(
        root,
        sid,
        Some(&t2),
        None,
        false
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fresh_machine_stays_quiet_and_claims_one_install_line() {
    let _root = crate::paths::DeclaredRoot::declare("fresh-window");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    let root = home.root();

    assert!(!preamble_due(root, "claude", "fresh-1", None, false));
    assert!(!quiet_hook(root), "a call outside a hook is never quieted");
    std::env::set_var(HOOK_CONTEXT_ENV, "1");
    assert!(quiet_hook(root));
    assert!(claim_install_line(root));
    assert!(!claim_install_line(root));

    // A joined marker for ANY harness ends the quiet for everyone.
    write_marker(root, "codex", "first-join", "command").unwrap();
    assert!(!quiet_hook(root));
}

#[test]
fn a_spawned_row_marks_at_birth_and_other_origins_write_nothing() {
    let _root = crate::paths::DeclaredRoot::declare("spawn-mark");
    let _env = EnvClear::new(&[HOOK_CONTEXT_ENV, "FNO_AGENT_SELF"]);
    let home = AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    let root = home.root();
    let sid = "0f1e2d3c-aaaa-bbbb-cccc-000000000002";

    // Admit arm: a row stamped origin "spawn" is marked the moment its
    // session id is known, and the word is the Adopting "spawn".
    mark_spawned_session(root, Some("spawn"), "codex", sid);
    assert!(is_joined(root, "codex", sid));
    let path = marker_path(root, "codex", sid).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "spawn");

    // Withhold arms: operator, adopted and None are rows fno did not
    // spawn (a person opened them), so nothing is written and no
    // session directory appears. An empty session id writes nothing.
    for (origin, suffix) in [
        (Some("operator"), "op"),
        (Some("adopted"), "ad"),
        (None, "none"),
    ] {
        let arm_sid = format!("{sid}-{suffix}");
        mark_spawned_session(root, origin, "codex", &arm_sid);
        assert!(!is_joined(root, "codex", &arm_sid));
        assert!(!root.join("sessions").join("codex").join(&arm_sid).exists());
    }
    mark_spawned_session(root, Some("spawn"), "codex", "");
    assert!(marker_path(root, "codex", "").is_none());
}
