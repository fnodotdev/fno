use super::*;
use std::io::Write;

/// One assistant transcript row whose sole content entry is a Bash
/// tool_use for `command`. Trims the real schema to the fields this
/// module actually reads.
fn bash_row(command: &str) -> String {
    serde_json::json!({
        "message": {
            "role": "assistant",
            "content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": command}}
            ]
        }
    })
    .to_string()
}

/// Build `<tmp>/<slug>/one.jsonl` holding `commands` (one row each) and
/// point both env overrides at it: FNO_CLAUDE_PROJECTS_DIR at `<tmp>`,
/// and the returned cwd is the one whose slug matches.
struct Fixture {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
}

fn write_fixture(commands: &[&str]) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let cwd = PathBuf::from("/fixture/project");
    let slug = claude_cwd_slug(&cwd);
    let project_dir = dir.path().join(&slug);
    std::fs::create_dir_all(&project_dir).expect("mkdir project dir");
    let mut f = std::fs::File::create(project_dir.join("one.jsonl")).expect("create transcript");
    for cmd in commands {
        writeln!(f, "{}", bash_row(cmd)).expect("write row");
    }
    std::env::set_var(crate::claude_drive::PROJECTS_DIR_ENV, dir.path());
    Fixture { _dir: dir, cwd }
}

/// Serializes env-var-mutating tests: `std::env::set_var` is process-wide,
/// so two of these racing in parallel `cargo test` threads would read
/// each other's projects dir.
static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

#[test]
fn the_three_command_fixture_matches_every_counted_share() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fx = write_fixture(&[
        "cd x && grep a b",
        "fno backlog get x-1",
        "cat <<EOF\nhi\nEOF",
    ]);
    let args = vec![
        "--days".to_string(),
        "365".to_string(),
        "--cwd".to_string(),
        fx.cwd.display().to_string(),
        "--json".to_string(),
    ];
    // Capture via the pure classify path instead of stdout: run once to
    // get the exit code, and separately re-derive counts the same way
    // main() does, so the assertions read the real computed shape.
    let rc = run_bash_census(&args);
    assert_eq!(rc, 0);

    let slug = claude_cwd_slug(&fx.cwd);
    let dir = crate::claude_drive::claude_projects_dir().join(&slug);
    let files = qualifying_files(&dir, 365);
    let mut census = Census {
        files: files.len(),
        ..Default::default()
    };
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        for line in text.lines() {
            for cmd in commands_in_line(line) {
                classify_one(&cmd, &mut census);
            }
        }
    }
    assert_eq!(census.calls, 3);
    assert_eq!(census.compound, 1);
    assert_eq!(census.leading_cd, 1);
    assert_eq!(census.heredoc, 1);
    assert_eq!(census.fno_commands.get("backlog get"), Some(&1));
}

#[test]
fn an_empty_window_exits_three() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var(crate::claude_drive::PROJECTS_DIR_ENV, dir.path());
    let args = vec!["--cwd".to_string(), "/nothing/here".to_string()];
    assert_eq!(run_bash_census(&args), 3);
}
