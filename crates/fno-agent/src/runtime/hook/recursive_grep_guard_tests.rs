use super::*;
use serde_json::json;
use std::fs;

fn repo(dir: &Path) {
    fs::create_dir_all(dir.join(".git")).unwrap();
}

fn make_cache(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
}

/// A repo shaped like this one: nested worktree caches, a crate cache,
/// and untagged `target` source directories that must never read as one.
fn tagged_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path());
    make_cache(
        &tmp.path()
            .join("nested/worktrees/wt/crates/fno-agent/target"),
    );
    make_cache(&tmp.path().join("crates/fno/target"));
    for source in ["cli/src/fno/target", "skills/target", "tests/target"] {
        fs::create_dir_all(tmp.path().join(source)).unwrap();
    }
    tmp
}

#[test]
fn denies_each_recursive_grep_over_a_confirmed_cache() {
    let tmp = tagged_repo();
    for cmd in [
        "grep -rn ownership_defect cli/src/fno/ crates/ scripts/ tests/",
        "grep -r -l -E _clear_completion_fields crates",
        "grep -R token .",
        "grep --recursive token .",
        "grep --dereference-recursive token .",
        "/usr/bin/grep -rn token crates/",
        "grep -nr token .",
        "grep -rn token /tmp",
        "cd cli && grep -rn token .",
        "echo hi\ngrep -rn token crates/",
        "case $x in y) grep -rn token .;; esac",
        "cat list | grep -r token",
        "bash -c 'grep -rn token .'",
        "sudo -u me grep -rn token crates/",
        "caffeinate -t 3600 grep -rn token .",
        "FOO=1 grep -rn token .",
        "timeout 300 grep -rn token crates/",
        "grep -rn token .  # scoped to source, should be fine",
        "cat > f.txt <<'EOF'\nhello\nEOF\ngrep -rn token .",
    ] {
        assert!(decide(cmd, tmp.path()).is_some(), "should refuse: {cmd:?}");
    }
}

#[test]
fn allows_benign_commands_over_a_confirmed_cache() {
    let tmp = tagged_repo();
    for cmd in [
        "rg -n token .",
        "grep -n token crates/",
        "grep -e -r file.txt",
        "grep -- -r file.txt",
        "grep -fr patterns.txt files/",
        "grep -m5r token files/",
        "echo grep -r",
        "find . -name '*.py' | xargs grep -r token",
        "case $x in y|yes) echo pick;; esac",
        "grep -rn 'unterminated .",
    ] {
        assert!(decide(cmd, tmp.path()).is_none(), "should allow: {cmd:?}");
    }
}

#[test]
fn a_bare_target_basename_is_not_a_cache() {
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path());
    for source in ["cli/src/fno/target", "crates/target", "tests/target"] {
        fs::create_dir_all(tmp.path().join(source)).unwrap();
    }
    assert!(decide("grep -rn token crates/", tmp.path()).is_none());
}

#[cfg(unix)]
#[test]
fn a_symlink_counts_only_when_it_resolves_inside_the_repository() {
    use std::os::unix::fs::symlink;
    let inside = tempfile::tempdir().unwrap();
    repo(inside.path());
    make_cache(&inside.path().join(".cache-store/wt-target"));
    symlink(
        inside.path().join(".cache-store/wt-target"),
        inside.path().join("target-link"),
    )
    .unwrap();
    assert!(decide("grep -rn token .", inside.path()).is_some());

    let root = tempfile::tempdir().unwrap();
    repo(root.path());
    let external = tempfile::tempdir().unwrap();
    make_cache(&external.path().join("target"));
    symlink(
        external.path().join("target"),
        root.path().join("target-link"),
    )
    .unwrap();
    assert!(decide("grep -rn token .", root.path()).is_none());
}

#[test]
fn the_repo_root_itself_carrying_the_marker_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path());
    make_cache(tmp.path());
    assert!(decide("grep -rn token .", tmp.path()).is_some());
}

#[test]
fn a_nested_directory_resolves_to_its_repository_root() {
    let tmp = tagged_repo();
    let nested = tmp.path().join("cli/src/fno");
    assert!(decide("grep -rn token .", &nested).is_some());
}

#[test]
fn other_tools_and_blank_input_allow() {
    assert!(judge(&Value::Null).is_none());
    assert!(
        judge(&json!({"tool_name": "Read", "tool_input": {"command": "grep -r x ."}})).is_none()
    );
    assert!(judge(&json!({"tool_name": "Bash", "tool_input": {"command": "  "}})).is_none());
}
