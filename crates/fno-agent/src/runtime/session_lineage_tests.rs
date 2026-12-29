use super::*;
use crate::state::Lineage;

const ROOT: &str = "9e67b052-f948-4f5b-9496-ad4e753f42e7";
const PARENT: &str = "4f905ab6-2d91-478a-ad59-63ea6f1c9404";
const ME: &str = "aa1e9a89-aa4c-4814-92eb-de0460cd486e";
const LAUNCHER: &str = "6eb951c3-0c4e-4835-84ec-64f6720cd610";

/// One `derived-from` line in the shape claude 2.1.358 writes.
fn line(origins: &[(&str, Option<&str>)]) -> String {
    let sessions: Vec<_> = origins
        .iter()
        .map(|(via, id)| json!({"type": "claude_code_session", "id": id, "via": via}))
        .collect();
    format!(
        "{}\n",
        json!({"type": "derived-from", "v": 1, "sessionId": ME, "sessions": sessions})
    )
}

fn transcript(dir: &Path, id: &str, body: &str) -> PathBuf {
    let path = dir.join(format!("{id}.jsonl"));
    std::fs::write(&path, format!("{{\"type\":\"mode\"}}\n{body}")).unwrap();
    path
}

fn row(name: &str, session: &str) -> RegistryEntry {
    let mut e = RegistryEntry::new(Some(session.to_string()), Lineage::unproven("test fixture"));
    e.name = name.into();
    e.harness = Some("claude".into());
    e.claude_session_uuid = Some(session.into());
    e
}

#[test]
fn only_clear_continues_a_conversation_and_the_guard_reads_every_starter() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, Option<&str>, bool); 8] = [
        ("clear", Some(PARENT), true),
        ("fork", Some(PARENT), false),
        ("subprocess", Some(PARENT), false),
        ("launch", Some(LAUNCHER), false),
        ("resume", Some(PARENT), false),
        ("compact", Some(PARENT), false),
        ("clear", Some(ME), false),
        ("clear", None, false),
    ];
    for (via, id, continues) in cases {
        let path = transcript(dir.path(), ME, &line(&[(via, id)]));
        let want = if continues {
            vec![PARENT.to_string()]
        } else {
            vec![]
        };
        assert_eq!(continued_from(ME, &path), want, "{via} {id:?}");
    }
    // The ancestors list is a set; a repeated line adds nothing.
    let chain = line(&[("clear", Some(PARENT)), ("clear", Some(ROOT))]);
    let me = transcript(dir.path(), ME, &format!("{chain}{chain}"));
    assert_eq!(continued_from(ME, &me), vec![PARENT, ROOT]);

    // The guard follows sibling transcripts and every starter: a fork, and a
    // helper its owner launched, write in the owner's tree.
    let me = transcript(
        dir.path(),
        ME,
        &line(&[("launch", Some(LAUNCHER)), ("clear", Some(PARENT))]),
    );
    transcript(dir.path(), PARENT, &line(&[("fork", Some(ROOT))]));
    assert!(derives_from(&me, PARENT));
    assert!(derives_from(&me, ROOT));
    assert!(derives_from(&me, LAUNCHER));
    let resumed = transcript(dir.path(), ME, &line(&[("resume", Some(PARENT))]));
    assert!(!derives_from(&resumed, PARENT));
    assert!(!derives_from(&dir.path().join("missing.jsonl"), PARENT));
}

#[test]
fn a_parent_moves_only_when_one_row_holds_it_and_no_process_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = transcript(dir.path(), ME, &line(&[("clear", Some(PARENT))]));
    let held = vec![row("worker", PARENT)];
    let stopped = |_: &str| Some(false);
    assert_eq!(
        dead_held_parent(&held, ME, &path, &stopped).as_deref(),
        Some(PARENT)
    );
    for running in [Some(true), None] {
        let probe = move |_: &str| running;
        assert_eq!(
            dead_held_parent(&held, ME, &path, &probe),
            None,
            "{running:?}"
        );
    }
    let unknown = vec![row("other", ROOT)];
    assert_eq!(dead_held_parent(&unknown, ME, &path, &stopped), None);
    // A copy of a live lead stays a copy after the lead stops: the role stays.
    for via in ["fork", "subprocess", "launch"] {
        let copy = transcript(dir.path(), ME, &line(&[(via, Some(PARENT))]));
        assert_eq!(dead_held_parent(&held, ME, &copy, &stopped), None, "{via}");
    }
    // Two held ancestors are two candidate rows: nothing moves.
    let both = transcript(
        dir.path(),
        ME,
        &line(&[("clear", Some(PARENT)), ("clear", Some(ROOT))]),
    );
    let two = vec![row("a", PARENT), row("b", ROOT)];
    assert_eq!(dead_held_parent(&two, ME, &both, &stopped), None);
}

#[test]
fn a_succession_keeps_the_row_and_its_role_and_drops_the_fresh_mint() {
    let mut worker = row("lead-fno", PARENT);
    worker.role_scope = Some("fno".into());
    worker.short_id = "9e67b052".into();
    worker.pid = Some(34367);
    worker.related_session_id = Some(ME.into());
    let mut minted = row("cc-aa1e9a89", ME);
    minted.start_source = Some("clear".into());
    let mut entries = vec![worker, minted];

    let moved = succeed(&mut entries, PARENT, ME).expect("moved");
    assert_eq!(entries.len(), 1);
    assert_eq!(moved.name, "lead-fno");
    assert_eq!(moved.harness_session_id.as_deref(), Some(ME));
    assert_eq!(moved.claude_session_uuid.as_deref(), Some(ME));
    assert_eq!(moved.predecessor_session_ids, vec![PARENT.to_string()]);
    assert_eq!(moved.role_scope.as_deref(), Some("fno"));
    assert_eq!(moved.related_session_id, None);
    assert_eq!(
        (moved.short_id.as_str(), moved.pid),
        ("9e67b052", Some(34367))
    );

    // A row the successor did not just mint by `/clear` already names it:
    // a resumed session's own row, or one with work. Nothing moves.
    let mut owned = row("other", ME);
    owned.node = Some("x-1".into());
    let resumed = row("resumed", ME);
    for holder in [owned, resumed] {
        let mut entries = vec![row("w", PARENT), holder];
        assert!(succeed(&mut entries, PARENT, ME).is_none());
        assert_eq!(entries.len(), 2);
    }
}

#[test]
fn a_succession_repoints_the_target_manifest_and_its_claim() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("target-state.md");
    std::fs::write(
        &manifest,
        format!(
            "---\nharness: claude\nharness_session_id: {PARENT}\nclaude_session_id: {PARENT}\n\
             ---\ntarget_claim_holder: \"target-session:{PARENT}\"\ngraph_node_id: x-lineage\n"
        ),
    )
    .unwrap();
    let elsewhere = dir.path().join("other.md");
    std::fs::write(
        &elsewhere,
        format!("---\nharness_session_id: {ROOT}\n---\n"),
    )
    .unwrap();
    let missing = dir.path().join("gone").join("target-state.md");
    let claims = tempfile::tempdir().unwrap();
    let opts = crate::claims::AcquireOpts {
        root: Some(claims.path().to_path_buf()),
        pid: Some(std::process::id()),
        ..Default::default()
    };
    let holder = format!("target-session:{PARENT}");
    assert!(matches!(
        crate::claims::acquire("node:x-lineage", &holder, opts),
        crate::claims::AcquireOutcome::Acquired(_)
    ));

    let manifests = [manifest.clone(), elsewhere.clone(), missing.clone()];
    let errors = repoint_targets(&manifests, PARENT, ME, Some(34367), Some(claims.path()));

    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(
        text.contains(&format!("harness_session_id: {ME}")),
        "{text}"
    );
    assert!(text.contains(&format!("\"target-session:{ME}\"")), "{text}");
    assert!(!text.contains(PARENT), "{text}");
    assert!(std::fs::read_to_string(&elsewhere).unwrap().contains(ROOT));
    let path = crate::claims::claim_path("node:x-lineage", Some(claims.path())).unwrap();
    let claim = crate::claim_store::read_at_path(&path)
        .unwrap()
        .expect("claim");
    assert_eq!(claim.holder, format!("target-session:{ME}"));
    assert_eq!(claim.session_id.as_deref(), Some(ME));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors.iter().all(|e| e.contains("gone")), "{errors:?}");
}
