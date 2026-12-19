use super::*;
use std::fs;
use tempfile::TempDir;

const UUID: &str = "0123abcd-1111-2222-3333-444455556666";

fn roots(tmp: &TempDir) -> Roots {
    Roots {
        projects_root: Some(tmp.path().join("projects")),
        codex_sessions_dir: Some(tmp.path().join("codex")),
        opencode_db: Some(tmp.path().join("opencode.db")),
    }
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn degenerate_inputs_name_their_reason() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    assert_eq!(
        resolve_transcript("claude", "", "/x", &r).reason,
        Some("missing-input")
    );
    assert_eq!(
        resolve_transcript("claude", UUID, "", &r).reason,
        Some("missing-input")
    );
    assert_eq!(
        resolve_transcript("gemini", UUID, "/x", &r).reason,
        Some("harness-not-supported")
    );
    assert_eq!(
        resolve_transcript("claude", UUID, "/x", &r).reason,
        Some("not-found")
    );
    assert_eq!(
        resolve_transcript("codex", UUID, "", &r).reason,
        Some("not-found")
    );
    assert_eq!(
        resolve_transcript("opencode", "ses_1", "", &r).reason,
        Some("not-found")
    );
}

#[test]
fn claude_searches_every_project_dir_and_skips_dotted_stems() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    let real = tmp.path().join(format!("projects/-wt/{UUID}.jsonl"));
    write(&real, "{\"type\":\"user\"}\n");
    write(
        &tmp.path()
            .join(format!("projects/-wt/{UUID}.orphaned-1.jsonl")),
        "{}\n",
    );
    let rt = resolve_transcript("claude", UUID, "/canonical", &r);
    assert_eq!((rt.resolved, rt.ambiguous), (true, false));
    assert_eq!(rt.path.as_deref(), Some(real.as_path()));
    // An 8-hex prefix resolves the same file.
    assert_eq!(
        resolve_transcript("claude", &UUID[..8], "/x", &r).path,
        rt.path
    );
}

#[test]
fn a_prefix_matching_two_sessions_is_ambiguous() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    write(&tmp.path().join("projects/-a/0123abcd-aaaa.jsonl"), "{}\n");
    write(&tmp.path().join("projects/-b/0123abcd-bbbb.jsonl"), "{}\n");
    let rt = resolve_transcript("claude", "0123abcd", "/x", &r);
    assert!(rt.resolved && rt.ambiguous);
    assert!(rt.path.unwrap().ends_with("-a/0123abcd-aaaa.jsonl"));
}

#[test]
fn a_copied_session_prefers_the_copy_with_conversation_over_a_newer_stub() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    let real = tmp.path().join(format!("projects/-canon/{UUID}.jsonl"));
    write(&real, "{\"type\":\"assistant\"}\n");
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(
        &tmp.path().join(format!("projects/-wt/{UUID}.jsonl")),
        "{\"type\":\"last-prompt\"}\n",
    );
    let rt = resolve_transcript("claude", UUID, "/x", &r);
    assert_eq!(rt.path.as_deref(), Some(real.as_path()));
    assert!(!rt.ambiguous);
}

#[test]
fn codex_matches_the_filename_then_the_session_meta_line() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    let named = tmp
        .path()
        .join(format!("codex/2026/11/rollout-1-{UUID}.jsonl"));
    write(&named, "{}\n");
    assert_eq!(resolve_transcript("codex", UUID, "", &r).path, Some(named));
    let by_meta = tmp.path().join("codex/2026/11/rollout-2-turn.jsonl");
    write(
        &by_meta,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"sess-xyz\"}}\n",
    );
    let rt = resolve_transcript("codex", "sess-xyz", "", &r);
    assert_eq!((rt.path, rt.kind), (Some(by_meta), "jsonl"));
}

#[test]
fn opencode_probes_the_store_read_only() {
    let tmp = TempDir::new().unwrap();
    let r = roots(&tmp);
    let db = tmp.path().join("opencode.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE session (id TEXT); INSERT INTO session VALUES ('ses_Ab');")
        .unwrap();
    drop(conn);
    let rt = resolve_transcript("opencode", "ses_Ab", "", &r);
    assert_eq!((rt.resolved, rt.kind), (true, "opencode-db"));
    // Ids are never case-folded.
    assert_eq!(
        resolve_transcript("opencode", "ses_ab", "", &r).reason,
        Some("not-found")
    );
}

#[test]
fn the_receipt_keeps_the_python_field_set() {
    let rt = miss("not-found");
    let v = receipt("claude", UUID, "", &rt);
    assert_eq!(v["cwd"], Value::Null);
    assert_eq!(v["reason"], "not-found");
    assert_eq!(v["kind"], "jsonl");
    assert_eq!(v["transcript_path"], Value::Null);
}
