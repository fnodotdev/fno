use super::*;
use crate::state::MuxRef;
use crate::AgentStatus;

fn codex_pane() -> RegistryEntry {
    let mut entry = RegistryEntry {
        name: "lead-delivery".to_string(),
        cwd: "/repo".to_string(),
        status: AgentStatus::Live,
        created_at: "2026-09-20T00:00:00Z".to_string(),
        ..Default::default()
    };
    entry.harness = Some("codex".to_string());
    entry.harness_session_id = Some("01a09bcd-8b5f-7391-83f8-d9ed91b00ac5".to_string());
    entry.substrate = Some("pane".to_string());
    entry.host_mode = Some("exec".to_string());
    entry.short_id = "leaddeli".to_string();
    entry.mux = Some(MuxRef {
        session: "fno".to_string(),
        pane_id: 2313,
    });
    entry.pid = Some(63890);
    entry.pid_start_time = Some(1234);
    entry
}

#[test]
fn the_flip_produces_a_row_the_codex_thread_reader_recognises() {
    let mut entry = codex_pane();
    let session_id = entry.harness_session_id.clone();
    to_codex_thread(&mut entry);
    // The four facts `is_codex_thread_entry` keys on.
    assert_eq!(entry.harness_name(), "codex");
    assert_eq!(
        entry.host_mode_or_default(),
        crate::state::HOST_MODE_INTERACTIVE
    );
    assert!(entry.short_id.is_empty(), "a thread row has no short id");
    assert!(entry.mux.is_none(), "a thread row holds no mux ref");
    // The session id is the rollout the resume addresses; losing it is
    // losing the conversation.
    assert_eq!(entry.harness_session_id, session_id);
    // A thread owns no process: a leftover pane pid would have the
    // liveness ladder probing a process that is already gone.
    assert_eq!(entry.pid, None);
    assert_eq!(entry.pid_start_time, None);
}

#[test]
fn a_rollback_leaves_fields_the_conversion_never_touched_alone() {
    // The snapshot is deliberately narrow: a whole-row restore would
    // undo state that legitimately moved while the conversion ran.
    let mut entry = codex_pane();
    let snapshot = RowSnapshot::of(&entry);
    to_codex_thread(&mut entry);
    entry.node = Some("x-node".to_string());
    entry.model = Some("gpt-5.6-luna".to_string());
    snapshot.restore(&mut entry);
    assert_eq!(entry.node.as_deref(), Some("x-node"));
    assert_eq!(entry.model.as_deref(), Some("gpt-5.6-luna"));
}
