//! fno's own git store, for the diffs that a review reads and is measured by.
//!
//! Every worker shares the objects and refs of its repository, and a worker can
//! write its checkout's git config, hooks and attributes. So a review read runs
//! git here, in a bare store in `trust/`, which no worker is granted. The base
//! comes from the remote. The rest is copied out of the worker's object folder
//! through a pack, and git names each copy by its content: what came under
//! another object's name is missing here. No read has the worker's folder.
//!
//! The fetched base commits get their own repository, `bases.git` inside the
//! store, read through `objects/info/alternates`: git packs again what it
//! finds beside commits it fetches, and aborts on a folder that is not whole.

use crate::bounded_cmd::OutputBounded;
use crate::spawn::accounts::state::lock;
use fno_proto::capture::{Cut, Stream, KEEP_BYTES};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime};

const FETCH_SECS: u64 = 60;
const READ_SECS: u64 = 30;
/// The most that base64 fits in one reply frame.
const MAX_DIFF_BYTES: usize = 11 * 1024 * 1024;
/// Past either limit the store is deleted and fetched again.
const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STORE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long one process waits while another uses the store.
const LOCK_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ObjectsError {
    #[error("git {0} did not run: {1}")]
    Spawn(String, std::io::Error),
    #[error("git {0} gave no answer: {1}")]
    Git(String, String),
    #[error("a git object does not match its name: {0}")]
    Forged(String),
    #[error("the diff is {0} bytes, over the {1} byte limit")]
    TooLarge(usize, usize),
    #[error("the review store: {0}")]
    Store(String),
    #[error("another process holds the review store")]
    Busy,
    #[error("the time for this read is over")]
    Late,
}

#[derive(Debug)]
pub(crate) struct Diff {
    pub(crate) base: String,
    pub(crate) bytes: Vec<u8>,
}

/// What [`ObjectStore::copy_changes`] copies.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Changes {
    /// Folders only, which is all that a list of names reads.
    Names,
    Files,
}

pub(crate) struct ObjectStore<'a> {
    dir: PathBuf,
    remote: &'a str,
    until: Option<Instant>,
    /// One process at a time: a store past its limits is deleted.
    _lock: File,
}

/// Where the store of a state root is.
pub(crate) fn store_dir(root: &Path) -> PathBuf {
    root.join("trust/objects.git")
}

impl<'a> ObjectStore<'a> {
    /// `remote` is the URL prefix a repo name completes. After `until` every
    /// read is [`ObjectsError::Late`].
    pub(crate) fn open(
        root: &Path,
        remote: &'a str,
        until: Option<Instant>,
    ) -> Result<Self, ObjectsError> {
        let dir = store_dir(root);
        crate::live_store_fence::refuse_worktree_build_on_operator_store(&dir)
            .map_err(ObjectsError::Store)?;
        let wait = until.map_or(LOCK_WAIT, |until| {
            LOCK_WAIT.min(until.saturating_duration_since(Instant::now()))
        });
        let locked = lock(&dir, wait).map_err(|e| ObjectsError::Store(e.to_string()))?;
        let store = Self {
            dir,
            remote,
            until,
            _lock: locked.ok_or(ObjectsError::Busy)?,
        };
        // `objects/info/alternates` is the mark of a complete store: a store
        // from before the base repository, or one where a write stopped
        // between the two inits and the line below, holds no such file.
        let alternates = store.dir.join("objects/info/alternates");
        if store.dir.is_dir() && (store.is_spent() || !alternates.is_file()) {
            std::fs::remove_dir_all(&store.dir).map_err(|e| ObjectsError::Store(e.to_string()))?;
        }
        if !store.dir.join("HEAD").is_file() {
            store.read(&["init", "--quiet", "--bare"])?;
        }
        let bases = store.bases();
        if !bases.join("HEAD").is_file() {
            store.read_in(&bases, &["init", "--quiet", "--bare"])?;
        }
        // The line resolves against this file's own folder, and is written
        // only while absent: a store that holds it also holds both
        // repositories.
        if !alternates.is_file() {
            crate::spawn::accounts::state::write_atomic(&alternates, "../bases.git/objects\n")
                .map_err(|e| ObjectsError::Store(e.to_string()))?;
        }
        Ok(store)
    }

    /// The repository inside the store that holds the fetched base commits.
    fn bases(&self) -> PathBuf {
        self.dir.join("bases.git")
    }

    /// The diff a review at `head` must read: from the newest of `reviewed`
    /// between the merge base and `head`, else from the merge base with the
    /// repo's default branch.
    pub(crate) fn diff(
        &self,
        repo: &str,
        objects: &Path,
        head: &str,
        reviewed: &[String],
    ) -> Result<Diff, ObjectsError> {
        let tip = self.fetch_base(repo, None)?;
        self.copy_history(objects, &tip, head)?;
        let merge_base = self.merge_base(&tip, head)?;
        let within = |older: &str, newer: &str| {
            self.read(&["merge-base", "--is-ancestor", older, newer])
                .is_ok()
        };
        let base = reviewed
            .iter()
            .find(|prior| within(&merge_base, prior) && within(prior, head))
            .cloned()
            .unwrap_or(merge_base);
        let bytes = self.diff_of(objects, &base, head)?;
        if bytes.len() > MAX_DIFF_BYTES {
            return Err(ObjectsError::TooLarge(bytes.len(), MAX_DIFF_BYTES));
        }
        Ok(Diff { base, bytes })
    }

    /// The diff between two commits of the repository that has `objects`.
    pub(crate) fn diff_of(
        &self,
        objects: &Path,
        from: &str,
        to: &str,
    ) -> Result<Vec<u8>, ObjectsError> {
        self.copy(objects, [from, to].map(str::to_string).into())?;
        self.copy_changes(objects, from, to, Changes::Files)?;
        self.read(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--ignore-submodules=none",
            from,
            to,
        ])
    }

    pub(crate) fn merge_base(&self, base: &str, head: &str) -> Result<String, ObjectsError> {
        Ok(text(&self.read(&["merge-base", base, head])?))
    }

    /// Copy the commits of `head` that `base` does not have.
    pub(crate) fn copy_history(
        &self,
        objects: &Path,
        base: &str,
        head: &str,
    ) -> Result<(), ObjectsError> {
        let commits = self.list(objects, &["rev-list", head, "--not", base])?;
        let commits = text(&commits);
        self.copy(objects, commits.lines().map(str::to_string).collect())
    }

    /// Copy what git reads to compare two commits that are here already. The
    /// worker's folder says what differs. When it says too little, the read
    /// here misses an object and fails.
    pub(crate) fn copy_changes(
        &self,
        objects: &Path,
        from: &str,
        to: &str,
        what: Changes,
    ) -> Result<(), ObjectsError> {
        let mut ids = BTreeSet::new();
        for commit in [from, to] {
            let commit = text(&self.read(&["cat-file", "commit", commit])?);
            let tree = commit.lines().find_map(|line| line.strip_prefix("tree "));
            ids.extend(tree.map(str::to_string));
        }
        let args = [
            "diff-tree",
            "-r",
            "-t",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            from,
            to,
        ];
        let changed = self.list(objects, &args)?;
        for line in String::from_utf8_lossy(&changed).lines() {
            let mut fields = line.trim_start_matches(':').split_whitespace();
            let modes = [fields.next(), fields.next()];
            for (mode, id) in modes.into_iter().zip(fields) {
                let wanted = match mode {
                    // No such side, and the commit of a nested repository.
                    None | Some("000000" | "160000") => false,
                    Some("040000") => true,
                    Some(_) => what == Changes::Files,
                };
                if wanted {
                    ids.insert(id.to_string());
                }
            }
        }
        self.copy(objects, ids)
    }

    /// Copy the objects with these names. The pack carries content and no
    /// name, so git gives each copy the name its content has.
    fn copy(&self, objects: &Path, ids: BTreeSet<String>) -> Result<(), ObjectsError> {
        if ids.is_empty() {
            return Ok(());
        }
        let list: String = ids.iter().map(|id| format!("{id}\n")).collect();
        let list = list.as_bytes();
        let pack = self.feed(
            Some(objects),
            &["pack-objects", "--quiet", "--stdout"],
            list,
        )?;
        self.feed(None, &["unpack-objects", "-q"], &pack)?;
        let held = text(&self.feed(None, &["cat-file", "--batch-check"], list)?);
        match held.lines().find_map(|line| line.strip_suffix(" missing")) {
            Some(id) => Err(ObjectsError::Forged(id.to_string())),
            None => Ok(()),
        }
    }

    /// The commit that `branch` of `repo` names here. No fetch when the store
    /// holds `seen` already, the commit that the asker's repository has for
    /// the branch.
    pub(crate) fn base_with(
        &self,
        repo: &str,
        branch: &str,
        seen: &str,
    ) -> Result<String, ObjectsError> {
        let held = branch_ref(repo, branch);
        let has = ["merge-base", "--is-ancestor", seen, held.as_str()];
        if !seen.is_empty() && self.read_in(&self.bases(), &has).is_ok() {
            return self.ref_commit(&held);
        }
        self.fetch_base(repo, Some(branch))
    }

    /// Fetch `branch`, else the default branch, into the base repository and
    /// name the commit it holds here. Commits only: folders and files are
    /// copied from the worker.
    fn fetch_base(&self, repo: &str, branch: Option<&str>) -> Result<String, ObjectsError> {
        let (from, to) = match branch {
            None => ("HEAD".to_string(), format!("refs/bases/{repo}")),
            Some(name) => (format!("refs/heads/{name}"), branch_ref(repo, name)),
        };
        let bases = self.bases();
        let mut fetch = self.git(&bases, None);
        fetch
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(["-c", "fetch.unpackLimit=1", "-c", "credential.helper="])
            .args(["-c", "credential.helper=!gh auth git-credential"])
            .args(["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"])
            .arg("--filter=tree:0")
            .arg(format!("{}{repo}.git", self.remote))
            .arg(format!("+{from}:{to}"));
        let fetched = fetch.output_bounded(self.secs(FETCH_SECS)?);
        // This process holds the store, so a ref lock that is left here is from
        // a fetch that was stopped.
        std::fs::remove_file(bases.join(format!("{to}.lock"))).ok();
        succeeded("fetch", fetched)?;
        self.ref_commit(&to)
    }

    /// The commit that `name` names in the base repository.
    fn ref_commit(&self, name: &str) -> Result<String, ObjectsError> {
        Ok(text(&self.read_in(
            &self.bases(),
            &["rev-parse", "--verify", name],
        )?))
    }

    /// The stdout of one git command on this store alone.
    pub(crate) fn read(&self, args: &[&str]) -> Result<Vec<u8>, ObjectsError> {
        self.read_in(&self.dir, args)
    }

    /// [`ObjectStore::read`], in the repository at `dir`.
    fn read_in(&self, dir: &Path, args: &[&str]) -> Result<Vec<u8>, ObjectsError> {
        let secs = self.secs(READ_SECS)?;
        let output = self.git(dir, None).args(args).output_bounded(secs);
        succeeded(args.first().copied().unwrap_or_default(), output)
    }

    /// [`ObjectStore::read_in`], where git also finds what is in `objects`.
    /// Its answer only names what to copy.
    fn list(&self, objects: &Path, args: &[&str]) -> Result<Vec<u8>, ObjectsError> {
        let secs = self.secs(READ_SECS)?;
        let output = self
            .git(&self.dir, Some(objects))
            .args(args)
            .output_bounded(secs);
        succeeded(args.first().copied().unwrap_or_default(), output)
    }

    /// [`ObjectStore::read_in`] or [`ObjectStore::list`], for a command that
    /// reads `input`.
    fn feed(
        &self,
        objects: Option<&Path>,
        args: &[&str],
        input: &[u8],
    ) -> Result<Vec<u8>, ObjectsError> {
        let secs = self.secs(READ_SECS)?;
        let file = tempfile::tempfile().and_then(|mut file| {
            file.write_all(input)?;
            file.rewind()?;
            Ok(file)
        });
        let output = file.and_then(|file| {
            self.git(&self.dir, objects)
                .args(args)
                .output_bounded_from(file, secs)
        });
        succeeded(args.first().copied().unwrap_or_default(), output)
    }

    /// `most`, or what is left until the asker stops waiting.
    fn secs(&self, most: u64) -> Result<u64, ObjectsError> {
        let left = self.until.map_or(most, |until| {
            until.saturating_duration_since(Instant::now()).as_secs()
        });
        (left > 0).then(|| most.min(left)).ok_or(ObjectsError::Late)
    }

    fn is_spent(&self) -> bool {
        // Nothing rewrites HEAD after init, so its time is the store's age.
        let made = std::fs::metadata(self.dir.join("HEAD")).and_then(|meta| meta.modified());
        let age = made
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok());
        age.is_some_and(|age| age > MAX_STORE_AGE) || size_of(&self.dir) > MAX_STORE_BYTES
    }

    /// Git with no config but ours, in the repository at `dir`. Each
    /// repository's HEAD names a branch that is never made, so no version of
    /// git reads attributes from a tree.
    fn git(&self, dir: &Path, objects: Option<&Path>) -> Command {
        // The store is fno's own, so nothing here needs the common settings.
        let mut command = fno_proto::git::git_in(dir.parent().unwrap_or(dir));
        command.env_clear();
        for key in [
            "HOME",
            "PATH",
            "GH_TOKEN",
            "GH_CONFIG_DIR",
            "XDG_CONFIG_HOME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        if let Some(objects) = objects {
            // Git searches this variable before `objects/info/alternates`,
            // so the fetched base copies come first, then the worker's
            // folder.
            let bases = self.bases().join("objects");
            command.env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                format!("{}:{}", bases.display(), objects.display()),
            );
        }
        command
            .arg("--git-dir")
            .arg(dir)
            .args(["-c", "core.attributesFile=/dev/null"])
            // Both are caches beside the objects, and git trusts them unread.
            .args(["-c", "core.commitGraph=false"])
            .args(["-c", "core.multiPackIndex=false"]);
        command
    }
}

/// Flat, so a branch that is gone does not block one under its name.
fn branch_ref(repo: &str, branch: &str) -> String {
    format!("refs/branches/{repo}/{}", branch.replace('/', "%"))
}

fn succeeded(step: &str, output: std::io::Result<Output>) -> Result<Vec<u8>, ObjectsError> {
    let step = step.to_string();
    match output {
        Err(error) => match fno_proto::capture::cut_of(&error).map(|cut| cut.cut) {
            Some(Cut::Overflow {
                stream: Stream::Stdout,
            }) => Err(ObjectsError::TooLarge(KEEP_BYTES, KEEP_BYTES)),
            _ => Err(ObjectsError::Spawn(step, error)),
        },
        Ok(output) if !output.status.success() => Err(ObjectsError::Git(
            step,
            reason(&String::from_utf8_lossy(&output.stderr)),
        )),
        Ok(output) => Ok(output.stdout),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// The first `fatal:`, `error:` or `BUG:` line of one git run's stderr, then
/// the last line when it says something new. With none of those, the last
/// line. With nothing at all, "no reason given". Each line is cut at 300
/// chars.
fn reason(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.trim().lines().collect();
    let cut = |line: &str| line.chars().take(300).collect::<String>();
    let first = lines.iter().find(|line| {
        line.starts_with("fatal:") || line.starts_with("error:") || line.starts_with("BUG:")
    });
    let last = lines.last();
    match (first, last) {
        (Some(first), Some(last)) if first != last => format!("{}; {}", cut(first), cut(last)),
        (Some(first), _) => cut(first),
        (None, Some(last)) => cut(last),
        (None, None) => "no reason given".to_string(),
    }
}

fn size_of(dir: &Path) -> u64 {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => size_of(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}
