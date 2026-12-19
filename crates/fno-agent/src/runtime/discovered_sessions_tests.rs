use super::*;

fn candidate(agent: &str, sid: &str) -> Candidate {
    Candidate {
        session_id: sid.to_string(),
        short_id: crate::identity::canonical_handle(sid),
        agent: agent.to_string(),
        ..Candidate::default()
    }
}

#[test]
fn identity_is_harness_and_id_never_the_id_alone() {
    let mut claude = candidate("claude", "ABCDEF01-x");
    claude.cwd = String::new();
    let mut upper = candidate("claude", "abcdef01-X");
    upper.cwd = "/repo".to_string();
    upper.name = Some("named".to_string());
    let codex = candidate("codex", "abcdef01-x");
    let live = dedup_candidates(vec![claude, upper, codex]);
    assert_eq!(live.len(), 2);
    assert_eq!(live[0].session_id, "ABCDEF01-x");
    assert_eq!(live[0].cwd, "/repo");
    assert_eq!(live[0].name.as_deref(), Some("named"));
    assert_eq!(live[1].agent, "codex");
}

#[test]
fn socket_pid_read_is_reused_inside_the_ttl_and_redone_after_it() {
    let t0 = Instant::now();
    let mut slot = None;
    let first = socket_pids_through(&mut slot, t0, || vec![("abcdef01".to_string(), 7)]);
    let reused = socket_pids_through(&mut slot, t0 + Duration::from_secs(1), || {
        panic!("a read inside the TTL must reuse the cached map")
    });
    assert_eq!(first, reused);
    let after = socket_pids_through(&mut slot, t0 + SOCKET_PIDS_TTL, || {
        vec![("abcdef01".to_string(), 9)]
    });
    assert_eq!(after, vec![("abcdef01".to_string(), 9)]);
}
