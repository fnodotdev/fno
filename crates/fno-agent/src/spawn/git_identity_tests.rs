use super::*;
use crate::bounded_cmd::OutputBounded;

fn git(dir: &Path, args: &[&str], extra: &[(&str, &str)]) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output_bounded(LOCAL_SECS).unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo_with_local_identity(email: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"], &[]);
    git(dir.path(), &["config", "user.name", "Local Op"], &[]);
    git(dir.path(), &["config", "user.email", email], &[]);
    dir
}

fn email_of(pairs: &[(&'static str, String)]) -> Option<String> {
    pairs
        .iter()
        .find(|(k, _)| *k == "GIT_AUTHOR_EMAIL")
        .map(|(_, v)| v.clone())
}

#[test]
fn the_pairs_commit_under_an_isolated_global_config() {
    let read = |key: &str| match key {
        "user.name" => Some("Op Erator".to_string()),
        "user.email" => Some("op@example.com".to_string()),
        _ => None,
    };
    let pairs = pairs_from(&read);
    assert_eq!(pairs.len(), 4);
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"], &[]);
    let extra: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    git(
        dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "x"],
        &extra,
    );
    let who = git(
        dir.path(),
        &["log", "-1", "--format=%an <%ae>|%cn <%ce>"],
        &[],
    );
    assert_eq!(who, "Op Erator <op@example.com>|Op Erator <op@example.com>");
    let no_email = |key: &str| (key == "user.name").then(|| "Op".to_string());
    assert!(pairs_from(&no_email).is_empty());
}

#[test]
fn the_identity_is_read_in_the_worker_checkout_not_the_spawner_cwd() {
    let worker = repo_with_local_identity("worker-local@example.com");
    assert_eq!(
        email_of(&pairs_for(worker.path())).as_deref(),
        Some("worker-local@example.com")
    );
}

#[test]
fn a_one_shot_launch_carries_the_identity_of_its_own_cwd() {
    let worker = repo_with_local_identity("lane@example.com");
    let mut cmd = Command::new("true");
    cmd.current_dir(worker.path());
    stamp(&mut cmd);
    let carried = cmd
        .get_envs()
        .find(|(k, _)| *k == "GIT_COMMITTER_EMAIL")
        .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
    assert_eq!(carried.as_deref(), Some("lane@example.com"));
}

#[test]
fn the_bg_settings_carrier_reads_the_worker_cwd() {
    let worker = repo_with_local_identity("bg@example.com");
    let pairs = super::super::claude_ask::worker_identity_env("w", worker.path());
    assert_eq!(email_of(&pairs).as_deref(), Some("bg@example.com"));
}

#[test]
fn the_pane_wrapper_carries_the_overlay_identity() {
    let worker = repo_with_local_identity("pane@example.com");
    let overlay = overlay_for(worker.path());
    let (_, pairs) =
        super::super::pane_spawn::env_wrap::mesh_env_pairs("w", "codex", None, &[], &overlay);
    assert!(pairs.contains(&"GIT_AUTHOR_EMAIL=pane@example.com".to_string()));
    assert!(pairs.contains(&"GIT_COMMITTER_NAME=Local Op".to_string()));
}

#[test]
fn a_key_the_launch_already_carries_is_not_overwritten() {
    let worker = repo_with_local_identity("lane@example.com");
    let mut cmd = Command::new("true");
    cmd.current_dir(worker.path());
    cmd.env("GIT_AUTHOR_EMAIL", "explicit@example.com");
    stamp(&mut cmd);
    let env = |key: &str| {
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(key))
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    };
    assert_eq!(
        env("GIT_AUTHOR_EMAIL").as_deref(),
        Some("explicit@example.com")
    );
    assert_eq!(
        env("GIT_COMMITTER_EMAIL").as_deref(),
        Some("lane@example.com")
    );
}

#[test]
fn a_stamped_parent_without_a_global_identity_is_overridden_per_checkout() {
    let repo_b = repo_with_local_identity("b@example.com");
    let stamped_parent = |key: &str| match key {
        "FNO_GIT_IDENTITY_STAMPED" => Some("1".to_string()),
        "GIT_AUTHOR_EMAIL" => Some("a@example.com".to_string()),
        _ => None,
    };
    let operator_export =
        |key: &str| (key == "GIT_AUTHOR_EMAIL").then(|| "op@example.com".to_string());
    let carried = |cmd: &Command| {
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("GIT_AUTHOR_EMAIL"))
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    };
    let mut child = Command::new("true");
    child.current_dir(repo_b.path());
    stamp_with(&mut child, &stamped_parent);
    assert_eq!(carried(&child).as_deref(), Some("b@example.com"));
    let mut kept = Command::new("true");
    kept.current_dir(repo_b.path());
    stamp_with(&mut kept, &operator_export);
    assert_eq!(carried(&kept), None);
}
