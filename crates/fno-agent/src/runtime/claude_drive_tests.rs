use super::*;

fn tmpdir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "fno-drive-{}-{}-{}",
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

const UUID: &str = "a1b2c3d4-1111-2222-3333-444455556666";

#[test]
fn find_transcript_by_uuid_across_project_dirs() {
    let base = tmpdir("find");
    std::env::set_var(PROJECTS_DIR_ENV, &base);
    let proj = base.join("-Users-x-code-proj");
    std::fs::create_dir_all(&proj).unwrap();
    let t = proj.join(format!("{UUID}.jsonl"));
    std::fs::write(&t, b"{}\n").unwrap();

    assert_eq!(find_transcript(UUID), Some(t));
    assert_eq!(
        find_transcript("ffffffff-0000-0000-0000-000000000000"),
        None
    );
    assert_eq!(find_transcript("bad-uuid"), None);
    std::env::remove_var(PROJECTS_DIR_ENV);
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn projects_dirs_override_replaces_and_sandbox_appends() {
    let base = tmpdir("override");
    // SAFETY: single-key env write, restored below; the crate's other
    // env-scoped tests hold the same contract.
    unsafe { std::env::set_var(PROJECTS_DIR_ENV, &base) };
    assert_eq!(claude_projects_dirs(), vec![base.clone()]);
    unsafe { std::env::remove_var(PROJECTS_DIR_ENV) };
    std::fs::remove_dir_all(&base).ok();

    let state = tmpdir("state");
    // SAFETY: same contract as above, for the state root.
    let previous = std::env::var_os("FNO_STATE_DIR");
    unsafe { std::env::set_var("FNO_STATE_DIR", &state) };
    assert_eq!(
        claude_projects_dirs().len(),
        1,
        "no sandbox on disk yet: ambient only"
    );
    let sandbox = state.join("evals").join("claude-config").join("projects");
    std::fs::create_dir_all(&sandbox).unwrap();
    let dirs = claude_projects_dirs();
    assert_eq!(dirs.len(), 2);
    assert_eq!(dirs.get(1), Some(&sandbox));
    match previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    std::fs::remove_dir_all(&state).ok();
}
