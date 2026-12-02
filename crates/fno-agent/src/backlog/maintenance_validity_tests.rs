use super::*;

// 2026-07-12T00:00:00Z

fn packet(id: &str, items: &[(&str, &str)]) -> EvidencePacket {
    EvidencePacket {
        node_id: id.into(),
        fingerprint: format!("fp-{id}"),
        title: "t".into(),
        details: "d".into(),
        project: None,
        cwd: None,
        age_days: 90,
        items: items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        unavailable: Vec::new(),
    }
}

#[test]
fn contained_paths_never_escape_the_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("in.py"), "x").unwrap();
    let root = dir.path().to_string_lossy().into_owned();
    assert!(contained_path_exists(&root, "in.py"));
    assert!(!contained_path_exists(&root, "nope.py"));
    assert!(!contained_path_exists(&root, "../../etc/passwd"));
    assert!(!contained_path_exists(&root, "/etc/passwd"));
    for bad in ["../../etc/passwd", "/etc/passwd", "..", "a/../../b"] {
        assert_eq!(read_merged_region(&root, bad, Some(&json!(1))), "");
    }
}

#[test]
fn validation_downgrades_every_unsafe_verdict() {
    let pkt = packet(
        "ab-x",
        &[
            ("graph:title-match:ab-new", "done"),
            ("path:a/b.py", "missing"),
        ],
    );
    let row = |raw: Value| validate_row(Some(&raw), &pkt);
    let ok = row(
        json!({"classification": "supersede", "confidence": 0.9, "rationale": "dup",
                            "evidence_ids": ["graph:title-match:ab-new"], "target": "ab-new"}),
    );
    assert_eq!(ok.classification, "supersede");
    assert_eq!(
        ok.command.as_deref(),
        Some(
            "fno backlog supersede ab-new --replaces ab-x --reason 'validity sweep: superseded \
                 by ab-new' --covers 'validity sweep: ab-new carries the whole of ab-x' \
                 --cause '<what ab-x was for>' --surface <path>"
        )
    );
    for bad in [
        json!({"classification": "supersede", "confidence": 0.9, "rationale": "r",
                   "evidence_ids": ["graph:title-match:ab-new"], "target": "525"}),
        json!({"classification": "promote", "confidence": 0.9, "rationale": "r", "evidence_ids": []}),
        json!({"classification": "promote", "confidence": 0.2, "rationale": "r", "evidence_ids": ["path:a/b.py"]}),
        json!({"classification": "delete"}),
    ] {
        let r = row(bad);
        assert_eq!(
            (r.classification.as_str(), r.command),
            ("needs-human", None)
        );
    }
    let keep = row(
        json!({"classification": "keep", "confidence": 0.8, "rationale": "r",
                              "evidence_ids": ["path:a/b.py", "git:__import__('os')"]}),
    );
    assert_eq!(keep.evidence_ids, ["path:a/b.py"]);
    assert_eq!(validate_row(None, &pkt).classification, "needs-human");
    assert_eq!(render_command("keep", "ab-x", None), None);
}
