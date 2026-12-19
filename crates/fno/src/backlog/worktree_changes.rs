//! What a worktree changed, and the one commit the mux makes from it: the
//! changed files with their diffs, the file list, and a commit of exactly the
//! files a person was shown. The mux's Changes view and the desktop app both
//! read through here. No paint and no mux types.

use crate::pr_diff::{self, DiffFile, FileStatus, RowKind};
use crate::process_admission::{output_bounded, std_command, std_spawn};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The bound on each git read. A commit has none: a killed git leaves
/// `index.lock` behind, and a hook may run for minutes.
const READ_SECS: u64 = 20;
/// The largest untracked file read for its preview.
const PREVIEW_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The working tree against `HEAD`, or the empty tree before a commit.
    Uncommitted,
    /// The working tree against the merge base with the remote's default
    /// branch, or `HEAD` when no remote base reads.
    Branch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesError {
    NotARepo(PathBuf),
    Gone(PathBuf),
    /// Files whose content is no longer what the person was shown.
    ChangedSince(Vec<String>),
    /// git ran and refused: its own words.
    Git(String),
}

impl std::fmt::Display for ChangesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChangesError::NotARepo(dir) => write!(f, "not a git repository: {}", dir.display()),
            ChangesError::Gone(dir) => write!(f, "the directory is gone: {}", dir.display()),
            ChangesError::ChangedSince(paths) => {
                write!(f, "changed since you saw it: {}", paths.join(", "))
            }
            ChangesError::Git(words) => f.write_str(words),
        }
    }
}

impl std::error::Error for ChangesError {}

/// One changed file: its parsed diff, and the mark that tells whether the
/// file still holds what this read saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub diff: DiffFile,
    pub untracked: bool,
    pub added: usize,
    pub removed: usize,
    /// Why the preview has no rows, or only the first part of them.
    pub note: Option<String>,
    seen: u64,
}

impl ChangedFile {
    /// A file with its rows counted and nothing read from disk.
    pub fn of(diff: DiffFile, untracked: bool) -> ChangedFile {
        let count = |kind| diff.rows.iter().filter(|r| r.kind == kind).count();
        ChangedFile {
            added: count(RowKind::Added),
            removed: count(RowKind::Removed),
            diff,
            untracked,
            note: None,
            seen: 0,
        }
    }

    pub fn path(&self) -> &str {
        &self.diff.new_path
    }

    /// Every path this file has: a rename has both sides.
    fn paths(&self) -> Vec<&str> {
        let mut out = vec![self.path()];
        if self.diff.old_path != self.diff.new_path {
            out.push(&self.diff.old_path);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// The repository's top directory; every path is relative to it.
    pub top: PathBuf,
    pub branch: String,
    pub files: Vec<ChangedFile>,
}

impl Changes {
    pub fn totals(&self) -> (usize, usize) {
        self.files
            .iter()
            .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub sha: String,
    pub subject: String,
    pub files: usize,
}

/// A git command in `dir`. It sheds the repository overrides a hook exports,
/// so the directory alone names the repository.
fn git(dir: &Path, args: &[&str]) -> Command {
    let mut command = std_command("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}

/// What a failed git said: stderr, else stdout, where a hook may print.
fn words(out: &Output) -> String {
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    let (err, text) = (said(&out.stderr), said(&out.stdout));
    match (err.is_empty(), text.is_empty()) {
        (false, true) => err,
        (false, false) => format!("{err}\n{text}"),
        (true, false) => text,
        (true, true) => format!("git failed: {}", out.status),
    }
}

/// A bounded git run. It takes no lock an agent's own git is waiting for, and
/// its words come in one language. A commit sets neither: both would reach the
/// repository's hooks.
fn read_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, ChangesError> {
    let mut command = git(dir, args);
    command.env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C");
    let out = output_bounded(&mut command, READ_SECS)
        .map_err(|e| ChangesError::Git(format!("git did not run: {e}")))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(ChangesError::Git(words(&out)))
    }
}

/// The first line git prints, or `None` when it fails or prints nothing.
fn line(dir: &Path, args: &[&str]) -> Option<String> {
    let out = read_bytes(dir, args).ok()?;
    let text = String::from_utf8_lossy(&out);
    let first = text.lines().next()?.to_string();
    (!first.is_empty()).then_some(first)
}

fn top(dir: &Path) -> Result<PathBuf, ChangesError> {
    if !dir.is_dir() {
        return Err(ChangesError::Gone(dir.to_path_buf()));
    }
    match read_bytes(dir, &["rev-parse", "--show-toplevel"]) {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out);
            Ok(PathBuf::from(text.trim_end_matches('\n')))
        }
        Err(ChangesError::Git(said)) if said.contains("not a git repository") => {
            Err(ChangesError::NotARepo(dir.to_path_buf()))
        }
        Err(e) => Err(e),
    }
}

fn base(dir: &Path, scope: Scope) -> String {
    if line(dir, &["rev-parse", "--verify", "-q", "HEAD"]).is_none() {
        let empty = ["hash-object", "-t", "tree", "/dev/null"];
        return line(dir, &empty).unwrap_or_else(|| "HEAD".into());
    }
    let branched = || {
        let up = line(dir, &["rev-parse", "--abbrev-ref", "origin/HEAD"])?;
        line(dir, &["merge-base", "HEAD", &up])
    };
    match scope {
        Scope::Uncommitted => None,
        Scope::Branch => branched(),
    }
    .unwrap_or_else(|| "HEAD".into())
}

/// `git diff` of tracked files in this scope, in the caller's own format.
pub fn diff_text(dir: &Path, scope: Scope, format: &[&str]) -> Result<String, ChangesError> {
    top(dir)?;
    let base = base(dir, scope);
    let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
    args.extend(format);
    args.push(&base);
    read_bytes(dir, &args).map(|out| String::from_utf8_lossy(&out).into_owned())
}

fn hash(of: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// A file too large to show is marked by its size and time instead.
fn stat_mark(path: &Path) -> u64 {
    let meta = std::fs::symlink_metadata(path).ok();
    hash(meta.map(|m| (m.len(), m.modified().ok())))
}

/// One entry of `git diff --raw -z`.
struct Raw {
    status: u8,
    old: String,
    new: String,
}

/// Split `--patch-with-raw -z` output into its raw entries and the patch.
/// Both come from one git run, so a file an agent writes meanwhile cannot put
/// one file's rows under another file's name.
fn split_raw(out: &str) -> (Vec<Raw>, &str) {
    let mut entries = Vec::new();
    let mut rest = out;
    while let Some((meta, tail)) = rest.strip_prefix(':').and_then(|r| r.split_once('\0')) {
        let status = meta
            .rsplit(' ')
            .next()
            .and_then(|s| s.bytes().next())
            .unwrap_or(b'M');
        let Some((old, tail)) = tail.split_once('\0') else {
            break;
        };
        let (new, tail) = match status {
            b'R' | b'C' => tail.split_once('\0').unwrap_or((old, tail)),
            _ => (old, tail),
        };
        entries.push(Raw {
            status,
            old: old.to_string(),
            new: new.to_string(),
        });
        rest = tail;
    }
    (entries, rest.strip_prefix('\0').unwrap_or(rest))
}

/// The patch, one piece per `diff --git` header. Every line inside a hunk
/// carries a marker, so a header is the only line that starts this way.
fn patch_pieces(patch: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = patch;
    while !rest.is_empty() {
        let next = rest.find("\ndiff --git ").map_or(rest.len(), |at| at + 1);
        let (piece, tail) = rest.split_at(next);
        pieces.push(piece);
        rest = tail;
    }
    pieces.retain(|piece| piece.starts_with("diff --git "));
    pieces
}

fn tracked(top: &Path, base: &str) -> Result<Vec<ChangedFile>, ChangesError> {
    let out = read_bytes(
        top,
        &[
            "diff",
            "--patch-with-raw",
            "-z",
            "-U3",
            "-M",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
        ],
    )?;
    let text = String::from_utf8_lossy(&out);
    let (entries, patch) = split_raw(&text);
    let mut pieces = patch_pieces(patch).into_iter();
    let mut files: Vec<ChangedFile> = Vec::new();
    for entry in entries {
        // A change of type prints as a delete and an add; an unmerged entry
        // prints no diff of its own.
        let count = match entry.status {
            b'T' => 2,
            b'U' => 0,
            _ => 1,
        };
        let own: Vec<&str> = pieces.by_ref().take(count).collect();
        let mut status = match entry.status {
            b'A' => FileStatus::Added,
            b'D' => FileStatus::Deleted,
            b'R' => FileStatus::Renamed,
            _ => FileStatus::Modified,
        };
        let mut rows = Vec::new();
        let mut note = None;
        for piece in &own {
            let parsed = pr_diff::parse(piece);
            if parsed.truncated {
                note = Some("first part only: the diff is too large".to_string());
            }
            for file in parsed.files {
                if file.status == FileStatus::Binary {
                    note = Some("a binary file: no preview".into());
                    if status == FileStatus::Modified {
                        status = FileStatus::Binary;
                    }
                }
                rows.extend(file.rows);
            }
        }
        if rows.is_empty() && note.is_none() {
            note = Some(match (entry.status, own.is_empty()) {
                (b'U', _) => "a merge conflict git has not recorded a side for".into(),
                (_, true) => "the diff is too large to show".into(),
                (b'R', _) => format!("renamed from {}, with no other change", entry.old),
                _ => "no text changed: the mode or an empty file".into(),
            });
        }
        let seen = match own.is_empty() {
            true => stat_mark(&top.join(&entry.new)),
            false => hash(&own),
        };
        // An unmerged path has one entry per side.
        if files.iter().any(|f| f.path() == entry.new) {
            continue;
        }
        let diff = DiffFile {
            old_path: entry.old,
            new_path: entry.new,
            status,
            rows,
        };
        files.push(ChangedFile {
            note,
            seen,
            ..ChangedFile::of(diff, false)
        });
    }
    Ok(files)
}

/// An untracked file as a diff of added rows, the shape git gives a new file.
fn untracked(top: &Path, path: String) -> ChangedFile {
    let full = top.join(&path);
    let meta = std::fs::symlink_metadata(&full).ok();
    let link = meta.as_ref().is_some_and(|m| m.is_symlink());
    let small = meta
        .as_ref()
        .is_some_and(|m| m.is_file() && m.len() <= PREVIEW_BYTES);
    let body = if link {
        let target = std::fs::read_link(&full).ok();
        target.map(|t| t.to_string_lossy().into_owned().into_bytes())
    } else if small {
        std::fs::read(&full).ok()
    } else {
        None
    };
    let mut status = FileStatus::Added;
    let (rows, note, seen) = match body {
        None => (
            Vec::new(),
            Some("too large to show".to_string()),
            stat_mark(&full),
        ),
        Some(body) if body.contains(&0) => {
            status = FileStatus::Binary;
            let note = "a binary file: no preview".to_string();
            (Vec::new(), Some(note), hash(&body))
        }
        Some(body) => {
            let text = String::from_utf8_lossy(&body);
            let count = text.lines().count();
            let patch: String = text.lines().map(|l| format!("+{l}\n")).collect();
            let head = format!("diff --git a/x b/x\n@@ -0,0 +1,{count} @@\n");
            let parsed = pr_diff::parse(&(head + &patch));
            let note = match (count, parsed.truncated) {
                (0, _) => Some("an empty file".to_string()),
                (_, true) => Some("first part only: the file is too large".to_string()),
                _ => None,
            };
            let rows = parsed.files.into_iter().flat_map(|f| f.rows).collect();
            (rows, note, hash(&body))
        }
    };
    let diff = DiffFile {
        old_path: path.clone(),
        new_path: path,
        status,
        rows,
    };
    ChangedFile {
        note,
        seen,
        ..ChangedFile::of(diff, true)
    }
}

fn paths(dir: &Path, args: &[&str]) -> Result<Vec<String>, ChangesError> {
    let out = read_bytes(dir, args)?;
    let mut all: Vec<String> = out
        .split(|b| *b == 0)
        .map(|p| String::from_utf8_lossy(p).into_owned())
        // A trailing slash is a nested repository, which is not a file here.
        .filter(|p| !p.is_empty() && !p.ends_with('/'))
        .collect();
    all.sort();
    all.dedup();
    Ok(all)
}

/// The changed files of the worktree `dir` sits in.
pub fn read(dir: &Path, scope: Scope) -> Result<Changes, ChangesError> {
    let top = top(dir)?;
    let branch = line(&top, &["symbolic-ref", "--short", "-q", "HEAD"])
        .unwrap_or_else(|| "detached HEAD".into());
    let mut files = tracked(&top, &base(&top, scope))?;
    for path in paths(&top, &["ls-files", "-z", "-o", "--exclude-standard"])? {
        // A file dropped from the index but still on disk is already listed.
        if !files.iter().any(|f| f.paths().contains(&path.as_str())) {
            files.push(untracked(&top, path));
        }
    }
    files.sort_by(|a, b| a.path().cmp(b.path()));
    Ok(Changes { top, branch, files })
}

/// Every tracked and untracked file, without what git ignores.
pub fn files(dir: &Path) -> Result<Vec<String>, ChangesError> {
    let top = top(dir)?;
    paths(&top, &["ls-files", "-z", "-co", "--exclude-standard"])
}

/// A path git may not read as a pattern. The global switch for this is an
/// environment variable, and it would reach the repository's hooks.
fn literal(path: &str) -> String {
    format!(":(literal){path}")
}

/// git with no terminal and the message on stdin. `setsid` takes the terminal
/// away, so a hook or a signing prompt cannot read the mux's keys.
fn run_commit(top: &Path, paths: &[String], message: &str) -> std::io::Result<Output> {
    use std::os::unix::process::CommandExt;
    let mut command = git(top, &["commit", "--only", "-F", "-", "--"]);
    command
        .args(paths)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: setsid is async-signal-safe and touches no state of ours.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = std_spawn(&mut command)?;
    if let Some(mut stdin) = child.stdin.take() {
        // A git that refuses early closes the pipe; its own words say why.
        stdin.write_all(message.as_bytes()).ok();
    }
    child.wait_with_output()
}

/// Commit exactly `shown`, the files a person marked, as they were shown.
/// Other staged files stay staged. Blocking, and as long as the repo's hooks.
pub fn commit(dir: &Path, message: &str, shown: &[ChangedFile]) -> Result<Committed, ChangesError> {
    let now = read(dir, Scope::Uncommitted)?;
    let moved: Vec<String> = shown
        .iter()
        .filter(|s| {
            !now.files
                .iter()
                .any(|n| n.path() == s.path() && n.seen == s.seen && n.untracked == s.untracked)
        })
        .map(|s| s.path().to_string())
        .collect();
    if !moved.is_empty() {
        return Err(ChangesError::ChangedSince(moved));
    }
    let fresh: Vec<String> = shown
        .iter()
        .filter(|f| f.untracked)
        .map(|f| literal(f.path()))
        .collect();
    let on_fresh = |call: &[&str]| {
        let args = call.iter().copied().chain(fresh.iter().map(String::as_str));
        read_bytes(&now.top, &args.collect::<Vec<_>>())
    };
    // Take the new files back out of the index, and say so when that fails.
    let refused = |said: String| {
        if fresh.is_empty() {
            return ChangesError::Git(said);
        }
        match on_fresh(&["reset", "-q", "--"]) {
            Ok(_) => ChangesError::Git(said),
            Err(e) => ChangesError::Git(format!("{said}\nthe new files are still staged: {e}")),
        }
    };
    if !fresh.is_empty() {
        // Intent only, so a refused commit leaves no content staged.
        on_fresh(&["add", "-N", "--"])?;
    }
    let paths = shown.iter().flat_map(ChangedFile::paths);
    let paths: Vec<String> = paths.map(literal).collect();
    let out = match run_commit(&now.top, &paths, message) {
        Ok(out) => out,
        Err(e) => return Err(refused(format!("git did not run: {e}"))),
    };
    if !out.status.success() {
        return Err(refused(words(&out)));
    }
    let said = line(&now.top, &["log", "-1", "--format=%h %s"]).unwrap_or_default();
    let (sha, subject) = said.split_once(' ').unwrap_or((said.as_str(), ""));
    Ok(Committed {
        sha: sha.to_string(),
        subject: subject.to_string(),
        files: shown.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) -> String {
        String::from_utf8(read_bytes(dir, args).unwrap()).unwrap()
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]);
        for (key, value) in [
            ("user.email", "t@t"),
            ("user.name", "t"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", ".git/hooks"),
        ] {
            run(dir.path(), &["config", key, value]);
        }
        dir
    }

    fn write(dir: &Path, path: &str, body: &str) {
        std::fs::write(dir.join(path), body).unwrap();
    }

    fn marked(changes: &Changes, paths: &[&str]) -> Vec<ChangedFile> {
        let wanted = |f: &&ChangedFile| paths.contains(&f.path());
        changes.files.iter().filter(wanted).cloned().collect()
    }

    /// Three changed files, and a fourth that someone else staged.
    fn dirty() -> tempfile::TempDir {
        let dir = repo();
        let at = dir.path();
        for path in ["a.txt", "b.txt"] {
            write(at, path, "one\n");
        }
        run(at, &["add", "."]);
        run(at, &["commit", "-qm", "seed"]);
        write(at, "a.txt", "one\ntwo\n");
        write(at, "b.txt", "other\n");
        write(at, "new file.txt", "fresh\n");
        write(at, "*.txt", "named like a pattern\n");
        write(at, "staged.txt", "theirs\n");
        run(at, &["add", "staged.txt"]);
        dir
    }

    #[test]
    fn a_marked_commit_lands_only_the_shown_files() {
        let dir = dirty();
        let at = dir.path();
        let seen = read(at, Scope::Uncommitted).unwrap();
        assert_eq!(seen.files.len(), 5);
        let shown = marked(&seen, &["a.txt", "*.txt"]);
        let done = commit(at, "two of them\n", &shown).unwrap();
        assert_eq!((done.files, done.subject.as_str()), (2, "two of them"));
        let landed = run(at, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(landed, "*.txt\na.txt\n");
        let left = run(at, &["status", "--porcelain"]);
        assert_eq!(left, " M b.txt\nA  staged.txt\n?? \"new file.txt\"\n");
    }

    #[test]
    fn a_refused_commit_writes_nothing_and_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dirty();
        let at = dir.path();
        let before = run(at, &["status", "--porcelain"]);
        let head = run(at, &["rev-parse", "HEAD"]);
        let shown = read(at, Scope::Uncommitted).unwrap().files;
        write(at, "new file.txt", "an agent wrote here\n");
        assert_eq!(
            commit(at, "m", &shown),
            Err(ChangesError::ChangedSince(vec!["new file.txt".into()]))
        );

        let hook = at.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho the hook says no\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shown = marked(
            &read(at, Scope::Uncommitted).unwrap(),
            &["a.txt", "new file.txt"],
        );
        let refused = commit(at, "m", &shown).unwrap_err().to_string();
        assert!(refused.contains("the hook says no"), "{refused}");
        assert_eq!(run(at, &["rev-parse", "HEAD"]), head);
        assert_eq!(run(at, &["status", "--porcelain"]), before);
    }

    #[test]
    fn every_kind_of_change_is_listed_once() {
        let dir = repo();
        let at = dir.path();
        write(at, "sp ace.txt", "one\ntwo\nthree\nfour\n");
        run(at, &["add", "."]);
        let listed = |scope| -> Vec<(String, FileStatus, bool)> {
            let files = read(at, scope).unwrap().files;
            files
                .iter()
                .map(|f| (f.path().to_string(), f.diff.status, f.untracked))
                .collect()
        };
        let new = |path: &str, loose| (path.to_string(), FileStatus::Added, loose);
        assert_eq!(listed(Scope::Uncommitted), [new("sp ace.txt", false)]);

        write(at, "kind", "a file\n");
        run(at, &["add", "."]);
        run(at, &["commit", "-qm", "seed"]);
        run(at, &["mv", "sp ace.txt", "moved.txt"]);
        std::fs::remove_file(at.join("kind")).unwrap();
        std::os::unix::fs::symlink("moved.txt", at.join("kind")).unwrap();
        write(at, "loose\tname", "x\n");
        let changes = read(at, Scope::Uncommitted).unwrap();
        assert_eq!(
            listed(Scope::Branch),
            [
                ("kind".to_string(), FileStatus::Modified, false),
                new("loose\tname", true),
                ("moved.txt".to_string(), FileStatus::Renamed, false),
            ]
        );
        assert_eq!(
            changes.totals(),
            (2, 1),
            "the link, its old text, the new file"
        );
        let moved = marked(&changes, &["moved.txt"]);
        let sides: Vec<_> = moved.iter().flat_map(ChangedFile::paths).collect();
        assert_eq!(sides, ["moved.txt", "sp ace.txt"]);
        commit(at, "move", &moved).unwrap();
        let landed = run(at, &["show", "--name-status", "-M", "--format=", "HEAD"]);
        assert_eq!(landed, "R100\tsp ace.txt\tmoved.txt\n");
        assert_eq!(files(at).unwrap(), ["kind", "loose\tname", "moved.txt"]);
    }

    #[test]
    fn a_directory_with_no_worktree_says_which_kind() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_path_buf();
        let read = |at: &Path| read(at, Scope::Uncommitted).unwrap_err();
        assert_eq!(read(&at), ChangesError::NotARepo(at.clone()));
        let gone = at.join("gone");
        assert_eq!(read(&gone), ChangesError::Gone(gone));
    }
}
