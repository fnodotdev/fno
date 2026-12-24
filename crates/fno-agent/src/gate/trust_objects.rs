//! The daemon's own git store, for the diffs it serves to a bounded worker.
//!
//! A worker can write its checkout's git config, hooks and attributes, so the
//! daemon never runs git there. It reads the worker's objects as an alternate
//! of a bare store in `trust/`, which no worker is granted.

use crate::bounded_cmd::OutputBounded;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

const FETCH_SECS: u64 = 60;
const READ_SECS: u64 = 30;
/// The most that base64 fits in one reply frame.
const MAX_DIFF_BYTES: usize = 11 * 1024 * 1024;
/// Past either limit the store is deleted and fetched again.
const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STORE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub(crate) enum ObjectsError {
    #[error("git {0} did not run: {1}")]
    Spawn(&'static str, std::io::Error),
    #[error("git {0} gave no answer: {1}")]
    Git(&'static str, String),
    #[error("a git object does not match its name: {0}")]
    Forged(String),
    #[error("the diff is {0} bytes, over the {MAX_DIFF_BYTES} byte limit")]
    TooLarge(usize),
}

#[derive(Debug)]
pub(crate) struct Diff {
    pub(crate) base: String,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) struct ObjectStore<'a> {
    dir: PathBuf,
    remote: &'a str,
}

impl<'a> ObjectStore<'a> {
    /// `remote` is the URL prefix a repo name completes.
    pub(crate) fn new(root: &Path, remote: &'a str) -> Self {
        Self {
            dir: root.join("trust/objects.git"),
            remote,
        }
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
        self.fetch_base(repo)?;
        let read = |step, args: &[&str]| {
            run(
                step,
                self.git(Some(objects)).arg(step).args(args),
                READ_SECS,
            )
        };
        let tip = format!("refs/bases/{repo}");
        let merge_base = String::from_utf8_lossy(&read("merge-base", &[&tip, head])?.stdout)
            .trim()
            .to_string();
        // The worker's folder also answers for ancestry. Our own copy of the
        // default branch must hold the base too.
        let ours = ["--is-ancestor", merge_base.as_str(), tip.as_str()];
        run(
            "merge-base",
            self.git(None).arg("merge-base").args(ours),
            READ_SECS,
        )?;
        let within =
            |older: &str, newer: &str| read("merge-base", &["--is-ancestor", older, newer]).is_ok();
        let base = reviewed
            .iter()
            .find(|prior| within(&merge_base, prior) && within(prior, head))
            .cloned()
            .unwrap_or(merge_base);
        // The worker can plant a file under another object's name. Git reports
        // the mismatch on stderr, and for a blob it still exits 0.
        let checked = read(
            "rev-list",
            &[
                "--objects",
                "--verify-objects",
                "--quiet",
                "--no-walk",
                &base,
                head,
            ],
        )?;
        let mut said = std::str::from_utf8(&checked.stderr).unwrap_or("?").lines();
        if let Some(line) = said.find(|line| !line.starts_with("warning:")) {
            return Err(ObjectsError::Forged(line.to_string()));
        }
        let bytes = read(
            "diff",
            &[
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--ignore-submodules=none",
                &base,
                head,
            ],
        )?
        .stdout;
        if bytes.len() > MAX_DIFF_BYTES {
            return Err(ObjectsError::TooLarge(bytes.len()));
        }
        Ok(Diff { base, bytes })
    }

    /// The default branch's commits, without trees or files: those come from
    /// the worker and are checked by hash.
    fn fetch_base(&self, repo: &str) -> Result<(), ObjectsError> {
        if self.is_spent() {
            std::fs::remove_dir_all(&self.dir).map_err(|e| ObjectsError::Spawn("clean", e))?;
        }
        if !self.dir.join("HEAD").is_file() {
            run(
                "init",
                self.git(None).args(["init", "--quiet", "--bare"]),
                READ_SECS,
            )?;
        }
        let mut fetch = self.git(None);
        fetch
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(["-c", "fetch.unpackLimit=1", "-c", "credential.helper="])
            .args(["-c", "credential.helper=!gh auth git-credential"])
            .args(["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"])
            .arg("--filter=tree:0")
            .arg(format!("{}{repo}.git", self.remote))
            .arg(format!("+HEAD:refs/bases/{repo}"));
        run("fetch", &mut fetch, FETCH_SECS).map(drop)
    }

    fn is_spent(&self) -> bool {
        // Nothing rewrites HEAD after init, so its time is the store's age.
        let made = std::fs::metadata(self.dir.join("HEAD")).and_then(|meta| meta.modified());
        let age = made
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok());
        age.is_some_and(|age| age > MAX_STORE_AGE) || size_of(&self.dir) > MAX_STORE_BYTES
    }

    /// Git with no config but ours. The store's HEAD names a branch that is
    /// never made, so no version of git reads attributes from a tree.
    fn git(&self, objects: Option<&Path>) -> Command {
        // The store is fno's own, so nothing here needs the common settings.
        let mut command = fno_proto::git::git_in(".");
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
            command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        }
        command
            .arg("--git-dir")
            .arg(&self.dir)
            .args(["-c", "core.attributesFile=/dev/null"])
            // Both are caches beside the objects, and git trusts them unread.
            .args(["-c", "core.commitGraph=false"])
            .args(["-c", "core.multiPackIndex=false"]);
        command
    }
}

fn run(step: &'static str, command: &mut Command, secs: u64) -> Result<Output, ObjectsError> {
    let output = command
        .output_bounded(secs)
        .map_err(|error| ObjectsError::Spawn(step, error))?;
    if !output.status.success() {
        return Err(ObjectsError::Git(step, last_line(&output.stderr)));
    }
    Ok(output)
}

fn last_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.trim().lines().last().unwrap_or("no reason given");
    line.chars().take(300).collect()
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
