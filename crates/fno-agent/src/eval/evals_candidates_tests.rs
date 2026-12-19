use super::*;

fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| (e.path(), std::fs::read(e.path()).unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn mine_ranks_every_source_scrubs_quotes_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let reaction = |label: &str, call: &str, turn: &str| {
        json!({
            "_meta": {"source": "rule", "kind": "reaction", "session": "s1", "turn": turn},
            "questions": {"reaction": {"label": label}},
            "state": {"assistant": "a", "proposed_call": call},
        })
    };
    let corpus = [
        reaction("reject", "Bash: rm -rf build", "t1"),
        reaction("reject", "Bash: rm -rf build", "t2"),
        reaction("interrupt", "Bash: sleep 9", "t3"),
        reaction("approve", "Bash: cargo fmt", "t4"),
    ]
    .map(|r| r.to_string())
    .join("\n");
    std::fs::write(tmp.path().join("train.jsonl"), corpus).unwrap();
    let log = tmp.path().join("seed-s2.log");
    std::fs::write(
            &log,
            "2026-10-13T09:02:42Z | S1 | target-postmortem | p.md | DonePRGreen\n\
             2026-10-13T09:02:42Z | S2 | insights-tag | r.md:1 | - \"mail me at a@b.co\" (x1, 01a0, signal=repeated_correction) #agent-correction\n",
        )
        .unwrap();
    let store = tempfile::tempdir().unwrap();
    let events = store.path().join("events.jsonl");
    crate::event_store::append_envelope(
            &events,
            &json!({"ts": "2026-11-01T00:00:00Z", "type": "agent_corrected", "source": "daemon",
                    "session_id": "s1", "data": {"correction_id": "corr:9", "corrected_by": "user",
                    "kind": "correct", "quote": "no, the other lane", "quote_status": "kept", "session_id": "s1", "rule_version": "v1"}})
            .to_string(),
            Some("corr:9"),
        )
        .unwrap();
    let labels = tmp.path().join("rows.jsonl");
    std::fs::write(
        &labels,
        json!({"id": "p1", "claim": "the writer runs daily", "record": "r", "plan": "p.md",
                   "node": "n-1", "label": "contradicts", "overruled_by": "revert"})
        .to_string(),
    )
    .unwrap();
    let plan = "---\ntitle: \"Old idea\"\nclaims: n-1\nurls:\n  - https://github.com/o/r/pull/77\n---\nbody\n";
    std::fs::write(tmp.path().join("20261001-n-1.md"), plan).unwrap();
    std::fs::write(
        tmp.path().join("20261002-n-2.md"),
        "---\nstatus: ready\n---\n",
    )
    .unwrap();

    let before = snapshot(tmp.path());
    let rows = mine(&Sources {
        corpus: tmp.path().to_path_buf(),
        seed: log,
        events,
        plan_labels: labels,
        repo: tmp.path().to_path_buf(),
        plans: Some(tmp.path().to_path_buf()),
        superseded: BTreeSet::from(["n-1".to_string()]),
    });
    assert_eq!(before, snapshot(tmp.path()), "the miner writes nothing");

    let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "correction",
            "correction",
            "plan",
            "plan-label",
            "reaction-reject",
            "reaction-approve"
        ],
        "ranked by score, the duplicate reject and the interrupt gone"
    );
    assert!(rows[0].quote.contains("[email]"), "{}", rows[0].quote);
    assert_eq!(rows[1].source_ref, "corr:9");
    assert_eq!(rows[2].source_ref, "20261001-n-1.md node=n-1 pr=77");
}
