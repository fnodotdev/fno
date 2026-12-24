//! The corpus the deleted `test_worktree_reapable.py` pinned, plus the
//! done-node arm's table. Real temp git repos throughout: the gate's job
//! is to be right about what git actually prints.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::fs;
use std::process::Command;
use std::time::Duration;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git ran");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn seed_repo(tmp: &Path) -> PathBuf {
    let wt = tmp.join("wt");
    fs::create_dir_all(&wt).unwrap();
    git(&wt, &["init", "-q", "-b", "main"]);
    git(&wt, &["config", "user.email", "t@example.com"]);
    git(&wt, &["config", "user.name", "t"]);
    fs::write(wt.join("keep.py"), "x = 1\n").unwrap();
    fs::write(wt.join("also.py"), "y = 2\n").unwrap();
    fs::write(wt.join(".gitignore"), "ignored/\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-qm", "seed"]);
    wt
}

fn linked_wt(tmp: &Path, repo: &Path, name: &str, branch: &str) -> PathBuf {
    let wt = tmp.join(name);
    git(
        repo,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch],
    );
    wt
}

fn backdate(wt: &Path, secs: u64) {
    let f = fs::OpenOptions::new()
        .write(true)
        .open(wt.join(".git"))
        .unwrap();
    let t = SystemTime::now()
        .checked_sub(Duration::from_secs(secs))
        .unwrap();
    f.set_times(fs::FileTimes::new().set_accessed(t).set_modified(t))
        .unwrap();
}

// -- AC1-HP: deletions are recoverable -----------------------------------

#[test]
fn porcelain_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::remove_file(repo.join("keep.py")).unwrap();
    fs::remove_file(repo.join("also.py")).unwrap();

    let v = reapable(repo.to_str().unwrap());

    assert!(v.reapable);
    assert_eq!(v.reason, "clean");
    assert_eq!(v.recoverable_deletions, 2);

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    git(&repo, &["rm", "-q", "keep.py"]);

    let v = reapable(repo.to_str().unwrap());

    assert!(v.reapable);
    assert_eq!(v.recoverable_deletions, 1);

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());

    let v = reapable(repo.to_str().unwrap());

    assert!(v.reapable);
    assert_eq!(v.reason, "clean");
    assert_eq!(v.recoverable_deletions, 0);

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::write(repo.join("keep.py"), "x = 999\n").unwrap();

    let v = reapable(repo.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "modified-tracked");
    assert!(v.detail.contains("keep.py"));

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::remove_file(repo.join("also.py")).unwrap();
    fs::write(repo.join("keep.py"), "x = 999\n").unwrap();

    let v = reapable(repo.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "modified-tracked");

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::write(repo.join("new.py"), "z = 3\n").unwrap();
    git(&repo, &["add", "new.py"]);

    let v = reapable(repo.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "modified-tracked");

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::write(repo.join("scratch.py"), "nope\n").unwrap();

    let v = reapable(repo.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "untracked");
    assert!(v.detail.contains("scratch.py"));

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::create_dir(repo.join("ignored")).unwrap();
    fs::write(repo.join("ignored").join("junk.bin"), "junk\n").unwrap();

    let v = reapable(repo.to_str().unwrap());

    assert!(v.reapable);
    assert_eq!(v.reason, "clean");

    for code in UNMERGED {
        let v = classify(&format!("{code} conflicted.py\n"), None);
        assert!(!v.reapable, "{code} must block");
        assert_eq!(v.reason, "unmerged");
    }

    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("not-a-repo");
    fs::create_dir(&plain).unwrap();

    let v = reapable(plain.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "probe-failed");

    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().join("gone");

    let v = reapable(gone.to_str().unwrap());

    assert!(!v.reapable);
    assert_eq!(v.reason, "probe-failed");

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::remove_file(repo.join("keep.py")).unwrap();

    let line = reapable(repo.to_str().unwrap()).line();

    assert!(line.starts_with("reapable=yes "));
    assert!(line.contains("reason=clean"));
    assert!(line.contains("recoverable_deletions=1"));
    assert!(!line.contains('\n'));

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::write(repo.join("scratch.py"), "nope\n").unwrap();

    let line = reapable(repo.to_str().unwrap()).line();

    assert!(line.starts_with("reapable=no "));
    assert!(line.contains("reason=untracked"));
    assert!(line.contains("detail=scratch.py"));

    let tmp = tempfile::tempdir().unwrap();
    let repo = seed_repo(tmp.path());
    fs::write(repo.join("two words.py"), "nope\n").unwrap();

    let line = reapable(repo.to_str().unwrap()).line();

    assert!(!line.contains('\n'));
    assert_eq!(line.matches("reapable=").count(), 1);

    let v = classify(" D a.py\nD  b.py\n D c.py\n", None);
    assert!(v.reapable);
    assert_eq!(v.recoverable_deletions, 3);

    let v = classify("", None);
    assert!(v.reapable);
    assert_eq!(v.recoverable_deletions, 0);
}

// -- AC1-EDGE: modified tracked content blocks ---------------------------

// -- AC1-ERR: untracked non-ignored content blocks ------------------------

// -- Conflicts are never recoverable, even when both sides deleted -------

// -- Probe failure fails CLOSED -------------------------------------------

// -- The receipt line the bash and rust callers parse ---------------------

// -- Pure classify: the contract the equivalence test pins ----------------

// -- The merge check: the rm door's half of the third bucket --------------

fn commit_in(wt: &Path, msg: &str) {
    git(
        wt,
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            msg,
        ],
    );
}

// -- an unborn worktree is not a finished tree ----------------------------

// -- the done-node arm -----------------------------------------------------

fn value_row(id: &str, status: &str) -> serde_json::Value {
    serde_json::json!({ "id": id, "status": status })
}

/// A linked tree with a manifest naming `id`, aged past the grace window,
/// holding one untracked file.
fn done_node_fixture(tmp: &Path, id: &str) -> PathBuf {
    let repo = seed_repo(tmp);
    let wt = linked_wt(tmp, &repo, "fixture", &format!("feature/{id}"));
    backdate(&wt, 49 * 3600);
    // Ignore the manifest dir the way every real repo ignores .fno/, so
    // the untracked count below counts only the scratch file.
    fs::write(wt.join(".gitignore"), ".fno/\nignored/\n").unwrap();
    git(&wt, &["add", ".gitignore"]);
    commit_in(&wt, "ignore fno state");
    fs::create_dir_all(wt.join(".fno")).unwrap();
    fs::write(
        wt.join(".fno").join("target-state.md"),
        format!("graph_node_id: {id}\n"),
    )
    .unwrap();
    fs::write(wt.join("scratch.py"), "nope\n").unwrap();
    wt
}

/// Injected external truth: rows stand in for the graph store, claims for
/// the claims root.
struct FakeReaders {
    rows: Vec<serde_json::Value>,
    claims: Vec<String>,
}

impl FakeReaders {
    /// Run the gate with this fixture's truth. The closures live in this
    /// frame beside the struct they feed, so the borrows compile.
    fn reap(&self, wt: &str, done_node: bool) -> Verdict {
        let read_rows = || Some(std::sync::Arc::new(self.rows.clone()));
        let claim_live = |id: &str| self.claims.iter().any(|c| c == id);
        let session_live = |_: &str| false;
        let readers = DoneNodeReaders {
            read_rows: &read_rows,
            claim_live: &claim_live,
            session_live: &session_live,
        };
        reapable_opts_with(wt, false, done_node, &readers)
    }

    /// Arm a hand-built porcelain through the arm with the same injected
    /// truth, for a state git cannot be talked into printing here.
    fn reap_arm(&self, wt: &Path, porcelain: &str) -> Verdict {
        let read_rows = || Some(std::sync::Arc::new(self.rows.clone()));
        let claim_live = |id: &str| self.claims.iter().any(|c| c == id);
        let session_live = |_: &str| false;
        let readers = DoneNodeReaders {
            read_rows: &read_rows,
            claim_live: &claim_live,
            session_live: &session_live,
        };
        let discount = |_: &str| false;
        let base = classify(porcelain, Some(&discount));
        done_node_arm(wt, porcelain, base, &discount, &readers)
    }
}

#[test]
fn a_list_reads_the_backlog_once_and_answers_like_single_checks() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let done = done_node_fixture(one.path(), "x-abc123");
    let open = done_node_fixture(two.path(), "x-def456");
    let gone = one.path().join("gone");
    let fakes = FakeReaders {
        rows: vec![
            value_row("x-abc123", "done"),
            value_row("x-def456", "ready"),
        ],
        claims: vec![],
    };
    let reads = std::cell::Cell::new(0);
    let read_rows = || {
        reads.set(reads.get() + 1);
        Some(std::sync::Arc::new(fakes.rows.clone()))
    };
    let readers = DoneNodeReaders {
        read_rows: &read_rows,
        claim_live: &|_: &str| false,
        session_live: &|_: &str| false,
    };
    let paths: Vec<String> = [&done, &open, &gone, &done]
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut lines = Vec::new();
    judge_all(paths.iter().cloned(), false, true, &readers, &mut |line| {
        lines.push(line);
        true
    });

    let single: Vec<String> = paths
        .iter()
        .map(|p| format!("{p}\t{}", receipt_line(p, &fakes.reap(p, true))))
        .collect();
    assert_eq!(lines, single);
    assert_eq!(reads.get(), 1);
    assert!(single
        .iter()
        .any(|line| line.contains("reapable=yes reason=done-node")));

    // A reader that went away ends the list.
    let mut seen = 0;
    judge_all(paths.into_iter(), false, true, &readers, &mut |_| {
        seen += 1;
        false
    });
    assert_eq!(seen, 1);
}

#[test]
fn done_node_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(v.reapable, "line was: {}", v.line());
    assert_eq!(v.reason, "done-node");
    assert_eq!(v.evidence.as_deref(), Some("node:x-abc123"));
    assert_eq!(v.untracked, 1);
    assert!(!v.detached);
    assert!(v
        .line()
        .contains("evidence=node:x-abc123 untracked=1 detached=no"));

    // d-79e0186b: the tree's own session holds it even when the node
    // reads done and the claim is gone - the incident's reap freed exactly
    // this shape (lapsed claim, live worker, tree deleted).
    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    fs::create_dir_all(wt.join(".fno")).unwrap();
    fs::write(
        wt.join(".fno").join("target-state.md"),
        "session_id: \"sess-live-1\"\ngraph_node_id: x-abc123\n",
    )
    .unwrap();
    let read_rows = || Some(std::sync::Arc::new(vec![value_row("x-abc123", "done")]));
    let claim_live = |_: &str| false;
    let session_live = |s: &str| s == "sess-live-1";
    let readers = DoneNodeReaders {
        read_rows: &read_rows,
        claim_live: &claim_live,
        session_live: &session_live,
    };
    let v = reapable_opts_with(wt.to_str().unwrap(), false, true, &readers);
    assert!(!v.reapable);
    assert_eq!(v.reason, "session-live");

    // A finished session holds nothing: the same tree with the door
    // answering not-live still reads done-node, so fleet rows keep
    // reaping aggressively (rev-2 scope).
    let session_live = |_: &str| false;
    let readers = DoneNodeReaders {
        read_rows: &read_rows,
        claim_live: &claim_live,
        session_live: &session_live,
    };
    let v = reapable_opts_with(wt.to_str().unwrap(), false, true, &readers);
    assert!(v.reapable, "line was: {}", v.line());
    assert_eq!(v.reason, "done-node");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), false);

    assert!(!v.reapable);
    assert_eq!(v.reason, "untracked");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    write_prune_cfg(&wt, "balanced");
    fs::write(wt.join("keep.py"), "x = 999\n").unwrap();
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(!v.reapable);
    assert_eq!(v.reason, "modified-tracked");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    write_prune_cfg(&wt, "aggressive");
    fs::write(wt.join("keep.py"), "x = 999\n").unwrap();
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(v.reapable, "line was: {}", v.line());
    assert_eq!(v.reason, "done-node");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    write_prune_cfg(&wt, "aggressive");
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    // Git prints by path, so an edited file can come before the conflict.
    let porcelain = " M also.py\nUU conflicted.py\n";
    let v = fakes.reap_arm(wt.as_path(), porcelain);

    assert!(!v.reapable);
    assert_eq!(v.reason, "unmerged");

    assert!(machine_checkout(&crate::paths::last_green_dir()));
    let history = crate::evals::history_path();
    let gate = history.parent().unwrap().join("evals-gate");
    assert!(machine_checkout(&gate.join("ref-main")));
    assert!(!machine_checkout(&gate.join("other")));
    assert!(!machine_checkout(&wt));

    use crate::agents_config::{worktree_prune_done, WorktreePruneDone};
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("wt");
    fs::create_dir_all(&wt).unwrap();
    write_prune_cfg(&wt, "aggressive");
    assert_eq!(worktree_prune_done(&wt), WorktreePruneDone::Aggressive);
    // A malformed value in the HIGHEST candidate must degrade, never fall
    // through to a lower tier that may say otherwise.
    write_prune_cfg(&wt, "fast");
    assert_eq!(worktree_prune_done(&wt), WorktreePruneDone::Balanced);
    write_prune_cfg(&wt, "balanced");
    assert_eq!(worktree_prune_done(&wt), WorktreePruneDone::Balanced);

    for (status, reason) in [
        ("in_progress", "node-open"),
        ("in_review", "node-open"),
        ("deferred", "untracked"),
        ("blocked", "untracked"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let wt = done_node_fixture(tmp.path(), "x-abc123");
        let fakes = FakeReaders {
            rows: vec![value_row("x-abc123", status)],
            claims: vec![],
        };

        let v = fakes.reap(wt.to_str().unwrap(), true);

        assert!(!v.reapable, "status {status} must not reap");
        assert_eq!(v.reason, reason, "status {status}");
    }

    // A parked worker's tree can be clean and hold no commit yet. The claim
    // keeps it in every state; without one, only a deferred node lets it go.
    for (status, claimed, reason) in [
        ("deferred", true, "claim-live"),
        ("in_progress", true, "claim-live"),
        ("in_progress", false, "node-open"),
        ("deferred", false, "clean"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let wt = done_node_fixture(tmp.path(), "x-abc123");
        fs::remove_file(wt.join("scratch.py")).unwrap();
        let fakes = FakeReaders {
            rows: vec![value_row("x-abc123", status)],
            claims: claimed
                .then(|| "x-abc123".to_string())
                .into_iter()
                .collect(),
        };

        let v = fakes.reap(wt.to_str().unwrap(), true);

        assert_eq!(v.reason, reason, "status {status} claimed {claimed}");
        assert_eq!(v.reapable, reason == "clean");
    }

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "superseded")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(v.reapable, "line was: {}", v.line());
    assert_eq!(v.reason, "done-node");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    backdate(&wt, 20 * 60);
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(!v.reapable);
    assert_eq!(v.reason, "done-grace");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    backdate(&wt, 31 * 60);
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(v.reapable, "line was: {}", v.line());
    assert_eq!(v.reason, "done-node");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let fakes = FakeReaders {
        rows: vec![value_row("x-abc123", "done")],
        claims: vec!["x-abc123".to_string()],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(!v.reapable);
    assert_eq!(v.reason, "claim-live");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let fakes = FakeReaders {
        rows: vec![value_row("x-other1", "done")],
        claims: vec![],
    };

    let v = fakes.reap(wt.to_str().unwrap(), true);

    assert!(!v.reapable);
    assert_eq!(v.reason, "node-unknown");

    let tmp = tempfile::tempdir().unwrap();
    let wt = done_node_fixture(tmp.path(), "x-abc123");
    let readers = DoneNodeReaders {
        read_rows: &|| None,
        claim_live: &|_: &str| false,
        session_live: &|_: &str| false,
    };

    let v = reapable_opts_with(wt.to_str().unwrap(), false, true, &readers);

    assert!(!v.reapable);
    assert_eq!(v.reason, "node-unknown");
}

/// Pin `worktree.prune_done` in the fixture's own `.fno/config.toml` -
/// the first config candidate for a tmp path, so a test never reads the
/// operator's global file.
fn write_prune_cfg(wt: &Path, value: &str) {
    fs::create_dir_all(wt.join(".fno")).unwrap();
    fs::write(
        wt.join(".fno").join("config.toml"),
        format!("[worktree]\nprune_done = \"{value}\"\n"),
    )
    .unwrap();
}
