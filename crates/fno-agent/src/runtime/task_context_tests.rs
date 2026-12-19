use super::*;
use serde_json::json;

fn source(path: &str, body: &str) -> SourceRef {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    SourceRef {
        path: path.to_string(),
        content_revision: "b48ba4b8c".to_string(),
        content_digest: format!("{:x}", hasher.finalize()),
        byte_size: body.len() as u64,
    }
}

fn binding(sources: Vec<SourceRef>) -> TaskContextBinding {
    TaskContextBinding {
        version: BINDING_VERSION,
        node: "x-aaaa".to_string(),
        attempt: "20260912T052218Z-cl63988-4133dc".to_string(),
        harness: "claude".to_string(),
        session: "850a419a".to_string(),
        worktree: "/wt/x-aaaa".to_string(),
        plan_path: "plans/20260907-task-context.md".to_string(),
        plan_digest: "a".repeat(64),
        bundle_reference: Some("roles/fno-archer.md".to_string()),
        bundle_digest: Some("b".repeat(64)),
        required_constraints: vec!["Do not widen scope beyond the plan".to_string()],
        source_bytes: sources.iter().map(|s| s.byte_size).sum(),
        required_sources: sources,
        payload_bytes: 512,
        stage: Stage::Prepared,
    }
}

#[test]
fn prepare_rows() {
    let b = binding(vec![source("PLAN.md", "plan bytes\n")]);
    b.validate().expect("valid");
    let digest = b.digest().expect("digest");
    assert_eq!(digest.len(), 64);
    // Deterministic: same binding, same digest.
    assert_eq!(digest, b.digest().expect("digest"));

    let body = "plan bytes\n";
    let b = binding(vec![source("PLAN.md", body)]);
    assert_eq!(b.source_bytes, body.len() as u64);
    assert_eq!(b.payload_bytes, 512);
    assert_ne!(b.source_bytes, b.payload_bytes);

    let mut b = binding(vec![source("PLAN.md", "plan bytes\n")]);
    b.source_bytes = 999;
    assert_eq!(
        b.validate().unwrap_err(),
        "source_bytes_mismatch: 11 != declared 999"
    );

    let b = binding(vec![source("PLAN.md", "plan bytes\n")]);
    let mut value = serde_json::to_value(&b).expect("serialize");
    value["binding_digest"] = json!(format!("{:0>64}", "0"));
    let err = BoundBinding::load(&value).unwrap_err();
    assert_eq!(err, "binding_digest_mismatch");

    let mut b = binding(vec![]);
    b.version = 99;
    assert!(b.validate().unwrap_err().starts_with("unsupported_version"));

    for path in ["/etc/passwd", "../outside/PLAN.md", "docs/../../escape"] {
        let mut b = binding(vec![source(path, "x\n")]);
        b.source_bytes = 2;
        let err = b.validate().unwrap_err();
        assert!(
            err.starts_with("malformed_binding: source path must be worktree-relative"),
            "{path}: {err}"
        );
    }
    // A relative path inside the worktree still validates.
    binding(vec![source("docs/PLAN.md", "plan bytes\n")])
        .validate()
        .expect("relative path ok");
}

fn write_source(root: &Path, rel: &str, body: &str) {
    let full = root.join(rel);
    std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
    std::fs::write(full, body).expect("write");
}

/// The stored shape: the binding plus its stamped digest. Revalidation
/// always sees a PREPARED binding, never a bare one.
fn bound_value(b: &TaskContextBinding) -> Value {
    let mut v = serde_json::to_value(b).expect("s");
    v["binding_digest"] = json!(b.digest().expect("d"));
    v
}

#[test]
fn revalidate_rows() {
    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path().to_string_lossy().to_string();
    write_source(dir.path(), "docs/PLAN.md", "plan bytes\n");
    let mut b = binding(vec![source("docs/PLAN.md", "plan bytes\n")]);
    b.worktree = root.clone();
    // The caller's live HEAD is NOT consulted: only content decides.
    let verdict = revalidate_request(&json!({
        "binding": bound_value(&b),
        "expect": {"node": "x-aaaa", "attempt": b.attempt, "session": b.session},
        "root": root,
    }));
    assert_eq!(verdict["ok"], json!(true), "{verdict}");
    assert_eq!(verdict["checked_sources"], json!(1));

    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path().to_string_lossy().to_string();
    write_source(dir.path(), "docs/PLAN.md", "plan bytes\n");
    let mut b = binding(vec![
        source("docs/PLAN.md", "plan bytes\n"),
        source("docs/GONE.md", "gone\n"),
    ]);
    b.worktree = root.clone();
    let expect = json!({"node": "x-aaaa", "attempt": b.attempt, "session": b.session});
    let value = bound_value(&b);
    assert_eq!(
        revalidate_request(&json!({"binding": value, "expect": expect, "root": root}))["reason"],
        json!("missing_source: docs/GONE.md")
    );

    write_source(dir.path(), "docs/PLAN.md", "CHANGED bytes\n");
    let value2 = bound_value(&b);
    assert_eq!(
        revalidate_request(&json!({"binding": value2, "expect": expect, "root": root}))["reason"],
        json!("stale_source: docs/PLAN.md")
    );

    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path().to_string_lossy().to_string();
    let mut b = binding(vec![]);
    b.worktree = root.clone();
    let wrong_attempt = json!({
        "binding": bound_value(&b),
        "expect": {"node": "x-aaaa", "attempt": "OTHER", "session": b.session},
        "root": root,
    });
    assert!(revalidate_request(&wrong_attempt)["reason"]
        .as_str()
        .unwrap()
        .starts_with("wrong_attempt"));
    let foreign = json!({
        "binding": bound_value(&b),
        "expect": {"node": "x-aaaa", "attempt": b.attempt, "session": "someone-else"},
        "root": root,
    });
    assert!(revalidate_request(&foreign)["reason"]
        .as_str()
        .unwrap()
        .starts_with("foreign_session"));

    let dir = tempfile::tempdir().expect("tmp");
    let other = tempfile::tempdir().expect("tmp");
    write_source(dir.path(), "docs/PLAN.md", "plan bytes\n");
    // Same bytes, same names - but staged in a DIFFERENT worktree root.
    write_source(other.path(), "docs/PLAN.md", "plan bytes\n");
    let mut b = binding(vec![source("docs/PLAN.md", "plan bytes\n")]);
    b.worktree = dir.path().to_string_lossy().to_string();
    let verdict = revalidate_request(&json!({
        "binding": bound_value(&b),
        "expect": {"node": "x-aaaa"},
        "root": other.path().to_string_lossy(),
    }));
    assert!(verdict["reason"]
        .as_str()
        .unwrap()
        .starts_with("wrong_worktree"));
}

#[test]
fn gate_rows() {
    let verdict = gate_request(&json!({"node": "x-aaaa", "root": "/wt", "env": {}}));
    assert_eq!(verdict["ok"], json!(true));
    assert_eq!(verdict["declared"], json!(false));

    let verdict = gate_request(&json!({
        "node": "x-aaaa",
        "root": "/wt",
        "env": {"FNO_TASK_CONTEXT_FILE": "/nonexistent/gone.json"},
    }));
    assert_eq!(verdict["ok"], json!(false));
    assert_eq!(verdict["reason"], json!("context_binding_unreadable"));

    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path().to_string_lossy().to_string();
    write_source(dir.path(), "docs/PLAN.md", "plan bytes\n");
    let mut b = binding(vec![source("docs/PLAN.md", "plan bytes\n")]);
    b.worktree = root.clone();
    let binding_file = dir.path().join("task-context-x-aaaa.json");
    std::fs::write(
        &binding_file,
        serde_json::to_string(&bound_value(&b)).expect("serialize"),
    )
    .expect("write");
    let gate_on = |node: &str| {
        gate_request(&json!({
            "node": node,
            "root": root,
            "env": {"FNO_TASK_CONTEXT_FILE": binding_file.to_string_lossy()},
        }))
    };
    // Unchanged sources pass and carry the native answer.
    let ok = gate_on("x-aaaa");
    assert_eq!(ok["ok"], json!(true));
    assert_eq!(ok["declared"], json!(true));
    assert_eq!(ok["answer"]["ok"], json!(true));
    assert_eq!(ok["answer"]["checked_sources"], json!(1));
    // A changed source refuses with the context_ prefix + full detail.
    write_source(dir.path(), "docs/PLAN.md", "CHANGED bytes\n");
    let stale = gate_on("x-aaaa");
    assert_eq!(stale["ok"], json!(false));
    assert_eq!(stale["reason"], json!("context_stale_source"));
    assert!(stale["detail"].as_str().unwrap().contains("stale_source"));
    // A wrong node refuses by name; the detail carries the full answer.
    let wrong = gate_on("x-other");
    assert_eq!(wrong["reason"], json!("context_wrong_node"));

    let dir = tempfile::tempdir().expect("tmp");
    let b = binding(vec![source("PLAN.md", "plan bytes\n")]);
    let mut b = serde_json::to_value(&b).expect("serialize");
    b["worktree"] = json!(dir.path().to_string_lossy());
    let out = dir.path().join("nested/slot.json");
    let answer = prepare_request(&json!({"binding": b, "out": out.to_string_lossy()}));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(&out).expect("the bound file exists"))
            .expect("the bound file parses");
    assert_eq!(
        stored["binding_digest"], answer["binding_digest"],
        "the file carries the stamped digest"
    );
    // The digest re-verifies over the file's own binding: what landed on
    // disk is a loadable bound binding, not just a lookalike.
    assert!(BoundBinding::load(&stored).is_ok());
}
