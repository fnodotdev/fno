use super::*;
use crate::claims::test_env_lock;
use crate::paths::space_slug;
use std::fs;
use std::path::Path;

struct EnvGuard {
    home: PathBuf,
    spaces: Option<std::ffi::OsString>,
    state: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new(home: &Path) -> Self {
        let spaces = std::env::var_os("FNO_SPACES_DIR");
        let state = std::env::var_os("FNO_STATE_DIR");
        std::env::set_var("FNO_AGENT_HOME", home.join("agents-home"));
        std::env::set_var("FNO_SPACES_DIR", home.join("spaces"));
        // The durable spaces root ignores the per-process FNO_SPACES_DIR
        // pin, so the declared state root must name the same tree or the
        // journal mover refuses the destination.
        std::env::set_var("FNO_STATE_DIR", home);
        Self {
            home: home.to_path_buf(),
            spaces,
            state,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.spaces {
            Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
            None => std::env::remove_var("FNO_SPACES_DIR"),
        }
        match &self.state {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
        std::env::remove_var("FNO_AGENT_HOME");
        let _ = &self.home;
    }
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let status = std::process::Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-C", dir.to_str().unwrap()])
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(status.success(), "git init failed for {}", dir.display());
    let steps: &[&[&str]] = &[
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ];
    for args in steps {
        let status = std::process::Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(["-C", dir.to_str().unwrap()])
            .args(*args)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "git {args:?} failed for {}",
            dir.display()
        );
    }
}

#[test]
fn state_path_answers_space_paths_from_a_worktree() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("fno-state-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    init_repo(&repo);
    let wt = base.join("wt");
    let status = std::process::Command::new("git")
        .args([
            "-C",
            repo.to_str().unwrap(),
            "worktree",
            "add",
            "-b",
            "wt",
            wt.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "worktree add failed");

    let _env = EnvGuard::new(&base);
    let expected_slug = space_slug(&fs::canonicalize(&repo).unwrap());

    let events = resolve("events", &wt).unwrap();
    assert_eq!(
        events,
        base.join("spaces")
            .join(&expected_slug)
            .join("events.jsonl")
    );
    let manifest = resolve("target-state", &wt).unwrap();
    assert_eq!(
        manifest,
        base.join("spaces")
            .join(&expected_slug)
            .join("worktrees")
            .join("wt")
            .join("target-state.md")
    );
    let scratch = resolve("scratchpad", &wt).unwrap();
    assert!(scratch.starts_with(
        base.join("spaces")
            .join(&expected_slug)
            .join("worktrees")
            .join("wt")
    ));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn state_dir_door_answers_self_mapped_row_and_refuses_unknown_names() {
    let base = std::env::temp_dir().join(format!("fno-state-path-dir-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    // `locks` is the fixture row: like every dir row it is self-mapped
    // until a group slice retargets it, and it is not one of the five
    // folders the session probe counts spellings of.
    fs::create_dir_all(base.join("locks")).unwrap();
    fs::write(base.join("locks").join("s.json"), b"{}").unwrap();
    let root = base.to_str().unwrap().to_string();
    let dir_args = |rest: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = vec!["--root".to_string(), root.clone()];
        v.extend(rest.iter().map(|s| s.to_string()));
        v
    };
    // A self-mapped dir row answers the legacy folder.
    assert_eq!(
        dir_paths(&dir_args(&["locks"])).unwrap(),
        vec![base.join("locks")]
    );
    // --file rides the place_in ladder: the one sidecar there is wins.
    assert_eq!(
        dir_paths(&dir_args(&["locks", "--file", "s.json"])).unwrap(),
        vec![base.join("locks").join("s.json")]
    );
    // --children lists the folder, one path per line.
    assert_eq!(
        dir_paths(&dir_args(&["locks", "--children"])).unwrap(),
        vec![base.join("locks").join("s.json")]
    );
    // A name with no dir row is refused, exit 2: the door mints no new
    // top-level folder.
    assert!(dir_paths(&dir_args(&["no-such-folder"])).is_err());
    // A name the table carries with a non-dir kind is refused too.
    assert!(dir_paths(&dir_args(&["graph.json"])).is_err());
    assert!(dir_paths(&dir_args(&[])).is_err());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn state_dir_door_answers_bus_through_the_mail_ladder() {
    let _lock = test_env_lock();
    let base = std::env::temp_dir().join(format!("fno-state-path-bus-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", base.to_str().unwrap());
    let _bus = crate::claims::EnvVarGuard::unset("FNO_BUS_DIR");
    let args = |rest: &[&str]| -> Vec<String> { rest.iter().map(|s| s.to_string()).collect() };
    // Fresh root: the folded dir the db fold names, not the legacy one.
    assert_eq!(
        dir_paths(&args(&["bus"])).unwrap(),
        vec![base.join("db").join("mail").join("bus")]
    );
    // Migrated root: the folded log exists and answers.
    fs::create_dir_all(base.join("db/mail/bus")).unwrap();
    fs::write(base.join("db/mail/bus/messages.jsonl"), b"{}\n").unwrap();
    assert_eq!(
        dir_paths(&args(&["bus"])).unwrap(),
        vec![base.join("db").join("mail").join("bus")]
    );
    // Unmigrated root: a straggler log at the legacy spelling keeps
    // answering (the file-level read-old-as-fallback in place_in).
    fs::remove_dir_all(base.join("db")).unwrap();
    fs::create_dir_all(base.join("bus")).unwrap();
    fs::write(base.join("bus/messages.jsonl"), b"{}\n").unwrap();
    assert_eq!(dir_paths(&args(&["bus"])).unwrap(), vec![base.join("bus")]);
    // The env pin outranks the layout: the readers' FNO_BUS_DIR ladder.
    let custom = base.join("custom");
    fs::create_dir_all(&custom).unwrap();
    {
        let _pin = crate::claims::EnvVarGuard::set("FNO_BUS_DIR", custom.to_str().unwrap());
        assert_eq!(dir_paths(&args(&["bus"])).unwrap(), vec![custom]);
    }
    // A --root call stays a layout probe of that root, blind to the env.
    let probe = base.join("probe");
    fs::create_dir_all(probe.join("bus")).unwrap();
    assert_eq!(
        dir_paths(&args(&["bus", "--root", probe.to_str().unwrap()])).unwrap(),
        vec![probe.join("bus")]
    );
    // Ambient --file/--children need --root; the dir itself is the answer.
    assert!(dir_paths(&args(&["bus", "--file", "messages.jsonl"])).is_err());
    let _ = fs::remove_dir_all(&base);
}
