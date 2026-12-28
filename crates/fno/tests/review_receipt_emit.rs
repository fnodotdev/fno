//! The review receipt through the real doors, in a temp git repo: `fno do
//! review read` records it and `fno doctor event emit` checks it. A stub
//! `fno-agent` supplies the session identity, and a transcript under the
//! rig's projects dir holds each read's output as a tool result.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const STUB: &str = "#!/bin/sh
if [ \"$1\" = \"attest\" ]; then
  printf '%s' '{\"harness\":\"claude\",\"attester_session_id\":\"s-test\",\"attester_witness\":\"process\",\"observed_model\":{\"kind\":\"unobserved\"}}'
  exit 0
fi
if [ \"$5\" = \"--files\" ]; then
  cat \"$(dirname \"$0\")/pr-files\"
  exit $?
fi
if [ \"$1\" = \"do\" ]; then
  cat \"$(dirname \"$0\")/pr-info\" || exit $?
  grep -q '\"error\"' \"$(dirname \"$0\")/pr-info\" && exit 4
  exit 0
fi
exit 1
";

/// Bare `Command::output` is barred by the clippy gate; spawn and wait.
fn collect(command: &mut Command) -> Output {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the command spawns")
        .wait_with_output()
        .expect("the command finishes")
}

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    journal: PathBuf,
}

impl Rig {
    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command
            .current_dir(&self.repo)
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com");
        let out = collect(&mut command);
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(&self, file: &str, text: &str) -> String {
        std::fs::write(self.repo.join(file), text).unwrap();
        self.git(&["add", file]);
        self.git(&["commit", "-m", file]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn fno(&self, args: &[&str]) -> Output {
        let stub = self.root.join("fno-agent-stub");
        let mut command = Command::new(env!("CARGO_BIN_EXE_fno"));
        command
            .current_dir(&self.repo)
            .args(args)
            .env("HOME", &self.root)
            .env("FNO_AGENT_BIN", &stub)
            .env("FNO_STATE_DIR", self.root.join("state"))
            .env("FNO_AGENT_HOME", self.root.join("agents"))
            .env("FNO_EVENTS_PATH", &self.journal)
            .env("FNO_CLAUDE_PROJECTS_DIR", self.root.join("projects"));
        collect(&mut command)
    }

    /// `fno do review read`, with its output recorded as a tool result in
    /// the session's transcript, the way a harness records what it showed.
    fn read(&self) -> Output {
        let out = self.fno(&["do", "review", "read"]);
        if out.status.success() {
            let dir = self.root.join("projects").join("p");
            std::fs::create_dir_all(&dir).unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            let line = serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": text}]}});
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("s-test.jsonl"))
                .unwrap();
            writeln!(file, "{line}").unwrap();
        }
        out
    }

    fn emit(&self, head: &str, branch: &str) -> Output {
        let data = format!(
            r#"{{"reviewer":"code-review","verdict":"pass","head_sha":"{head}","branch":"{branch}","session_id":"target-run","harness":"codex"}}"#
        );
        let journal = self.journal.to_string_lossy().to_string();
        self.fno(&[
            "doctor",
            "event",
            "emit",
            "-t",
            "review_attestation",
            "--source",
            "test",
            "--events",
            &journal,
            "--data",
            &data,
        ])
    }

    /// Rows the emit door committed. The journal path names the store; a
    /// journal outside the state root keeps its store beside it.
    fn rows(&self) -> usize {
        let store = fno::event_store::store_path(&self.journal);
        let Ok(conn) = rusqlite::Connection::open_with_flags(
            &store,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            return 0;
        };
        conn.query_row("SELECT count(*) FROM events", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|n| n as usize)
        .unwrap_or(0)
    }
}

impl Rig {
    /// The review rows in the trust store: type, head and session.
    fn trusted(&self) -> Vec<(String, String, String)> {
        let store = self.root.join("state/trust/trust.db");
        let conn = rusqlite::Connection::open(store).unwrap();
        let mut rows = conn
            .prepare("SELECT type, head_sha, session_id FROM reviews ORDER BY type")
            .unwrap();
        let rows = rows
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().unwrap();
    let stub = root.join("fno-agent-stub");
    std::fs::write(&stub, STUB).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(root.join("journal")).unwrap();
    let rig = Rig {
        journal: root.join("journal").join("events.jsonl"),
        repo,
        root,
        _tmp: tmp,
    };
    rig.git(&["init", "-b", "main"]);
    rig.commit("a.txt", "one\n");
    rig.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    rig.git(&["checkout", "-b", "feature/x"]);
    rig
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn refused(out: &Output, why: &str) {
    assert!(!out.status.success(), "emit should refuse: {why}");
    assert!(
        stderr(out).contains(why),
        "expected {why:?} in: {}",
        stderr(out)
    );
}

#[test]
fn the_emit_door_needs_a_receipt_for_this_head_and_branch() {
    let rig = rig();
    let first = rig.commit("b.txt", "two\n");

    refused(&rig.emit(&first, "feature/x"), "no receipt for this head");
    assert_eq!(rig.rows(), 0, "a refused emit writes no row");

    let read = rig.read();
    assert!(read.status.success(), "read failed: {}", stderr(&read));
    assert!(String::from_utf8_lossy(&read.stdout).contains("+two"));
    let ok = rig.emit(&first, "feature/x");
    assert!(ok.status.success(), "emit failed: {}", stderr(&ok));
    assert_eq!(rig.rows(), 1);
    let store = fno::event_store::store_path(&rig.journal);
    let conn = rusqlite::Connection::open(store).unwrap();
    let payload: String = conn
        .query_row("SELECT line FROM events LIMIT 1", [], |row| row.get(0))
        .unwrap();
    #[derive(serde::Deserialize)]
    struct ReadFile {
        path: String,
    }
    #[derive(serde::Deserialize)]
    struct ReviewIdentity {
        harness: String,
        session_id: String,
        read_files: Vec<ReadFile>,
    }
    #[derive(serde::Deserialize)]
    struct ReviewRow {
        data: ReviewIdentity,
    }
    let payload: ReviewRow = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload.data.harness, "claude");
    assert_eq!(payload.data.session_id, "target-run");
    let read: Vec<&str> = payload
        .data
        .read_files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(read, ["b.txt"], "the clean row names each file read");

    let stale = "0".repeat(40);
    refused(&rig.emit(&stale, "feature/x"), "head_sha");
    refused(&rig.emit(&first, "feature/other"), "branch");
    assert_eq!(rig.rows(), 1, "mismatched claims write no row");

    let second = rig.commit("c.txt", "three\n");
    refused(&rig.emit(&second, "feature/x"), "no receipt for this head");
    assert_eq!(rig.rows(), 1, "a new commit voids the old receipt");

    let row = |kind: &str| (kind.to_string(), first.clone(), "s-test".to_string());
    assert_eq!(
        rig.trusted(),
        [row("review_attestation"), row("review_receipt")],
        "both rows land in the trust store, and no refused emit does"
    );

    // A sandboxed worker may not write that store, and no daemon runs here.
    use std::os::unix::fs::PermissionsExt;
    let lock = rig.root.join("state/trust/write.lock");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o400)).unwrap();
    if std::fs::OpenOptions::new().append(true).open(&lock).is_ok() {
        return; // root ignores the mode
    }
    let read = rig.read();
    assert!(read.status.success(), "read failed: {}", stderr(&read));
    assert!(String::from_utf8_lossy(&read.stdout).contains("+three"));
    let hint = "Your lead can record it";
    assert!(stderr(&read).contains(hint), "{}", stderr(&read));
    let emit = rig.emit(&second, "feature/x");
    assert!(emit.status.success(), "emit failed: {}", stderr(&emit));
    assert_eq!(rig.rows(), 2);
    assert_eq!(rig.trusted().len(), 2, "nothing reached the store");
}

#[test]
fn a_prior_review_before_the_merge_base_does_not_expand_the_scope() {
    let rig = rig();
    let first = rig.commit("b.txt", "two\n");
    assert!(rig.read().status.success());
    let emitted = rig.emit(&first, "feature/x");
    assert!(emitted.status.success(), "{}", stderr(&emitted));
    rig.commit("main-change.txt", "upstream\n");
    rig.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let base = rig.git(&["rev-parse", "HEAD"]);
    rig.commit("c.txt", "three\n");
    let read = rig.read();
    assert!(read.status.success(), "{}", stderr(&read));
    assert!(stderr(&read).contains(&format!("base {base} files 1")));
    assert!(!String::from_utf8_lossy(&read.stdout).contains("upstream"));
    let head = rig.git(&["rev-parse", "HEAD"]);
    let emitted = rig.emit(&head, "feature/x");
    assert!(emitted.status.success(), "{}", stderr(&emitted));
    rig.commit("d.txt", "four\n");
    let delta = rig.read();
    assert!(delta.status.success(), "{}", stderr(&delta));
    assert!(stderr(&delta).contains(&format!("base {head} files 1")));
}

#[test]
fn a_stale_origin_head_never_sets_the_review_base() {
    let rig = rig();
    let old = rig.git(&["rev-parse", "HEAD"]);
    rig.git(&["checkout", "main"]);
    rig.commit("a.txt", "base advanced\n");
    let base = rig.git(&["rev-parse", "HEAD"]);
    rig.git(&["checkout", "feature/x"]);
    rig.git(&["merge", "--ff-only", "main"]);
    let head = rig.commit("b.txt", "feature only\n");
    let remote = rig.root.join("remote.git");
    rig.git(&["init", "--bare", remote.to_str().unwrap()]);
    rig.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    rig.git(&["push", "origin", "main", "main:release"]);
    rig.git(&[
        "--git-dir",
        remote.to_str().unwrap(),
        "symbolic-ref",
        "HEAD",
        "refs/heads/main",
    ]);
    rig.git(&["update-ref", "refs/remotes/origin/stale", &old]);
    rig.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/stale",
    ]);
    let info = rig.root.join("pr-info");
    for (payload, branch) in [
        (
            r#"{"pr":null,"error":"no pull request exists for the current branch"}"#,
            "origin/main",
        ),
        (r#"{"pr":42,"base_ref":"release"}"#, "origin/release"),
    ] {
        std::fs::write(&info, payload).unwrap();
        let read = rig.read();
        assert!(read.status.success(), "{}", stderr(&read));
        let diff = String::from_utf8_lossy(&read.stdout);
        assert!(diff.contains("+feature only"), "{diff}");
        assert!(!diff.contains("base advanced"), "{diff}");
        assert!(
            stderr(&read).contains(&format!("base {base} files 1"))
                && stderr(&read).contains(&format!("branch {branch}")),
            "{}",
            stderr(&read)
        );
        std::fs::remove_file(&info).unwrap();
        assert!(
            rig.emit(&head, "feature/x").status.success(),
            "emit must be offline"
        );
        let named = rig.fno(&["do", "review", "read", "--base"]);
        assert_eq!(
            String::from_utf8_lossy(&named.stdout).trim(),
            branch,
            "the receipt names the base offline: {}",
            stderr(&named)
        );
    }
    std::fs::write(&info, r#"{"pr":null,"error":"API unavailable"}"#).unwrap();
    let refused = rig.read();
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("GitHub did not answer"));
}

/// A replace ref makes git print other content than the commit holds.
#[test]
fn a_replaced_object_never_reaches_the_review_diff() {
    let rig = rig();
    let head = rig.commit("b.txt", "what the commit holds\n");
    let real = rig.git(&["rev-parse", "HEAD:b.txt"]);
    std::fs::write(rig.repo.join("b.txt"), "what the author shows\n").unwrap();
    let shown = rig.git(&["hash-object", "-w", "b.txt"]);
    rig.git(&["checkout", "b.txt"]);
    rig.git(&["replace", &real, &shown]);
    assert!(rig.git(&["show", &head]).contains("+what the author shows"));
    std::fs::write(
        rig.root.join("pr-info"),
        r#"{"pr":null,"error":"no pull request exists for the current branch"}"#,
    )
    .unwrap();
    let read = rig.fno(&["do", "review", "read"]);
    let diff = String::from_utf8_lossy(&read.stdout);
    assert!(
        diff.contains("+what the commit holds"),
        "{diff}{}",
        stderr(&read)
    );
}

/// A clone can hold a base that is not the PR's. GitHub's own file list for
/// the same head is the check, and only an answer that differs refuses.
#[test]
fn a_range_that_is_not_the_pr_is_refused() {
    let rig = rig();
    rig.commit("old.txt", "moved\n");
    rig.git(&["branch", "-f", "main", "HEAD"]);
    rig.git(&["mv", "old.txt", "new.txt"]);
    let head = rig.commit("b.txt", "feature\n");
    let remote = rig.root.join("remote.git");
    rig.git(&["init", "--bare", remote.to_str().unwrap()]);
    rig.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    rig.git(&["push", "origin", "main"]);
    let info = |sha: &str| format!(r#"{{"pr":42,"base_ref":"main","head_sha":"{sha}"}}"#);
    let files = |sha: &str, names: &str| {
        format!(r#"{{"pr":42,"head_sha":"{sha}","github_files":[{names}]}}"#)
    };
    let other = "0".repeat(40);
    let one = r#""b.txt""#;
    let read = |pr_info: &str, pr_files: Option<&str>| {
        std::fs::write(rig.root.join("pr-info"), pr_info).unwrap();
        let list = rig.root.join("pr-files");
        let _ = std::fs::remove_file(&list);
        if let Some(text) = pr_files {
            std::fs::write(list, text).unwrap();
        }
        rig.fno(&["do", "review", "read"])
    };

    let wrong = read(&info(&head), Some(&files(&head, one)));
    refused(&wrong, "changes 3 files and PR #42 changes 1 on GitHub");
    assert!(wrong.stdout.is_empty(), "a refused read serves no diff");
    refused(&rig.emit(&head, "feature/x"), "no receipt for this head");

    let renamed = files(&head, r#""b.txt","new.txt""#);
    for (tag, pr_info, pr_files) in [
        ("GitHub names a rename once", info(&head), Some(renamed)),
        (
            "the PR has another head",
            info(&other),
            Some(files(&other, one)),
        ),
        (
            "the PR moved between reads",
            info(&head),
            Some(files(&other, one)),
        ),
        ("GitHub served no list", info(&head), None),
    ] {
        let served = read(&pr_info, pr_files.as_deref());
        assert!(served.status.success(), "{tag}: {}", stderr(&served));
        let diff = String::from_utf8_lossy(&served.stdout);
        assert!(diff.contains("+feature"), "{tag}");
    }
}
