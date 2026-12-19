use super::*;

fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "claude-transcript-paths-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

const CONVO: &str = concat!(
    r#"{"type":"user","message":{"role":"user","content":"go"}}"#,
    "\n",
    r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#,
);
const STUB: &str = r#"{"type":"summary","summary":"a metadata-only stub"}"#;

fn plant(root: &Path, dir: &str, name: &str, body: &str) -> PathBuf {
    let dir = root.join(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

/// Pin an explicit mtime: CI filesystems can give two quick writes the
/// same timestamp, and the newest-write rules need a real ordering.
fn pin_mtime(p: &Path, secs: u64) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn full_uuid_and_short_prefix_resolve_across_project_dirs() {
    let root = tmp("uuid");
    let uuid = "d8996f9b-8854-4f22-8c28-c7819c6d0316";
    let canonical = plant(&root, "-repo", &format!("{uuid}.jsonl"), CONVO);
    // A worktree copy of the SAME session resolves to the same id; the
    // worktree copy carries the newest write, so it wins the shared-name
    // rule.
    let worktree = plant(&root, "-repo-worktrees-x", &format!("{uuid}.jsonl"), CONVO);
    pin_mtime(&canonical, 1_700_000_000);
    pin_mtime(&worktree, 1_700_000_100);
    assert_eq!(resolve_one(&root, uuid).unwrap(), worktree);
    assert_eq!(resolve_one(&root, "d8996f9b").unwrap(), worktree);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_conversational_copy_outranks_a_newer_stub() {
    let root = tmp("stub");
    let uuid = "d8996f9b-8854-4f22-8c28-c7819c6d0316";
    let real = plant(&root, "-repo", &format!("{uuid}.jsonl"), CONVO);
    // The stub carries the NEWER write, so newest-mtime alone would
    // pick it.
    let stub = plant(&root, "-repo-wt", &format!("{uuid}.jsonl"), STUB);
    pin_mtime(&real, 1_700_000_000);
    pin_mtime(&stub, 1_700_000_100);
    assert_eq!(resolve_one(&root, uuid).unwrap(), real);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_missing_store_answers_none_and_the_bridge_omits_unresolved_ids() {
    let root = tmp("missing");
    assert_eq!(resolve_one(&root.join("nope"), "d8996f9b"), None);
    let projects = root.join("projects");
    plant(
        &projects,
        "-repo",
        "d8996f9b-8854-4f22-8c28-c7819c6d0316.jsonl",
        CONVO,
    );
    // An empty id would match every transcript; it answers None.
    assert_eq!(resolve_one(&projects, ""), None);
    let paths = claude_transcript_paths(projects.clone());
    let out = paths(&["d8996f9b".to_string(), "ffffffff".to_string()]).unwrap();
    assert_eq!(out.len(), 1, "only the resolved id is present: {out:?}");
    assert!(out["d8996f9b"].ends_with("d8996f9b-8854-4f22-8c28-c7819c6d0316.jsonl"));
    assert!(paths(&[]).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
