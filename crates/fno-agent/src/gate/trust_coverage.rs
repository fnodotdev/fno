//! The git facts that make a review count for a head, read from fno's own store
//! ([`crate::trust_objects`]).
//!
//! The local repository answers first. Only its yes makes a review count, so
//! only a yes is asked here, and then this answer is the one that counts. An
//! answer is remembered beside the store. With no answer the head reads as not
//! measured. A bounded worker cannot write the store, so it asks the daemon.

use crate::review_freshness::{measure, Freshness};
use crate::trust_broker::{Ask, AskError};
use crate::trust_objects::{store_dir, Changes, ObjectStore, ObjectsError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The one host a base is fetched from.
const HOST: &str = "github.com";

/// Why the store gave nothing.
#[derive(Debug, thiserror::Error)]
pub enum NotRead {
    #[error("git named no object folder")]
    NoObjects,
    #[error("there is no state root")]
    NoStateRoot,
    #[error(transparent)]
    Store(#[from] ObjectsError),
    #[error(transparent)]
    Daemon(#[from] AskError),
}

/// One question about two commits. The answer never changes for one base.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    /// `github.com/<owner>/<name>`.
    repo: String,
    /// The branch the PR merges into, and the commit the asker's repository
    /// has for it. The commit is only a name for the answer: the store reads
    /// its own base.
    base: String,
    base_seen: String,
    head: String,
    about: About,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum About {
    /// The commits of the head since its merge base.
    Commits,
    /// Whether a review at another commit still describes the head.
    Review { at: String, cap: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Known {
    Commits(Commits),
    Review(Freshness),
}

/// The commits of a head since its merge base, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commits {
    pub(crate) merge_base: String,
    pub(crate) since: Vec<String>,
}

pub(crate) fn is_github_repo(repo: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    let part = |p: &str| p.chars().all(plain) && !p.is_empty() && !p.starts_with(['.', '-']);
    let parts: Vec<&str> = repo.split('/').collect();
    matches!(parts.as_slice(), [HOST, owner, name] if part(owner) && part(name))
}

impl Question {
    /// `None` where the local repository is the one to answer: its remote is
    /// not on GitHub, or the head is not a full commit id.
    fn new(cwd: &Path, base_ref: &str, head: &str, about: About) -> Option<Self> {
        // A unit test asks the store it made, and never the network.
        if cfg!(test) {
            return None;
        }
        let seen = format!("refs/remotes/{base_ref}");
        let question = Self {
            repo: crate::finalize::repo_identity_from_git_remote(cwd)?,
            base: base_ref.strip_prefix("origin/")?.to_string(),
            base_seen: crate::pr_worktree::ref_from_files(cwd, &seen).unwrap_or_default(),
            head: head.to_string(),
            about,
        };
        question.is_plain().then_some(question)
    }

    pub(crate) fn commits(cwd: &Path, base_ref: &str, head: &str) -> Option<Self> {
        Self::new(cwd, base_ref, head, About::Commits)
    }

    pub(crate) fn review(
        cwd: &Path,
        base_ref: &str,
        at: &str,
        head: &str,
        cap: usize,
    ) -> Option<Self> {
        let at = at.to_string();
        Self::new(cwd, base_ref, head, About::Review { at, cap })
    }

    /// Whether every part is what it is called, so none reads as a git option,
    /// a second ref or a path.
    pub(crate) fn is_plain(&self) -> bool {
        let plain = |c: char| c.is_ascii_alphanumeric() || "_.-/".contains(c);
        let is_branch = self.base.chars().all(plain)
            && !self.base.contains("..")
            && self
                .base
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with(['.', '-']));
        let ids = match &self.about {
            About::Commits => [&self.head, &self.head],
            About::Review { at, .. } => [&self.head, at],
        };
        is_github_repo(&self.repo)
            && is_branch
            && ids
                .into_iter()
                .all(|id| crate::pr_worktree::is_full_oid(id))
            && (self.base_seen.is_empty() || crate::pr_worktree::is_full_oid(&self.base_seen))
    }

    fn memory(&self, root: &Path) -> PathBuf {
        let name = serde_json::to_vec(self).unwrap_or_default();
        let name = blake3::hash(&name).to_hex();
        store_dir(root).join("fno-answers").join(name.as_str())
    }

    fn remembered_in(&self, root: &Path) -> Option<Known> {
        let text = std::fs::read_to_string(self.memory(root)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The answer of an earlier process: one file read, no git and no network.
    pub(crate) fn remembered(&self, cwd: &Path) -> Option<Known> {
        self.remembered_in(&crate::agents_config::state_dir(cwd)?)
    }

    /// Ask the store, or the daemon where this process may not write it.
    /// `None` is not measured, and the reason is on stderr.
    pub(crate) fn ask(&self, cwd: &Path) -> Option<Known> {
        let answer = self.answer_at(cwd);
        if let Err(why) = &answer {
            let short = self.head.get(..9).unwrap_or(&self.head);
            eprintln!("coverage: the review of {short} is not measured: {why}");
        }
        answer.ok()
    }

    fn answer_at(&self, cwd: &Path) -> Result<Known, NotRead> {
        let objects = object_folder(cwd)?;
        if crate::trust_store::is_bounded() {
            let question = self.clone();
            return Ok(Ask::Covered { question, objects }.read_known()?);
        }
        let root = crate::agents_config::state_dir(cwd).ok_or(NotRead::NoStateRoot)?;
        Ok(self.answer(&root, "https://", &objects)?)
    }

    /// Answer from the store under `root`, and remember it.
    pub(crate) fn answer(
        &self,
        root: &Path,
        remote: &str,
        objects: &Path,
    ) -> Result<Known, ObjectsError> {
        if let Some(known) = self.remembered_in(root) {
            return Ok(known);
        }
        let store = ObjectStore::open(root, remote)?;
        let base = store.base_with(&self.repo, &self.base, &self.base_seen)?;
        store.copy_history(objects, &base, &self.head)?;
        let known = match &self.about {
            About::Commits => {
                let merge_base = store.merge_base(&base, &self.head)?;
                let range = format!("{merge_base}..{}", self.head);
                let since = store.read(&["rev-list", "--ancestry-path", "--reverse", &range])?;
                let since = String::from_utf8_lossy(&since);
                let since = since.lines().map(str::to_string).collect();
                Known::Commits(Commits { merge_base, since })
            }
            About::Review { at, cap } => {
                store.copy_history(objects, &base, at)?;
                let copy = |what| {
                    for commit in [at, &self.head] {
                        let from = store.merge_base(&base, commit)?;
                        store.copy_changes(objects, &from, commit, what)?;
                    }
                    Ok::<(), ObjectsError>(())
                };
                let read = |args: &[&str]| store.read(args).ok();
                let compare = || measure(&read, &base, at, &self.head, *cap);
                copy(Changes::Names)?;
                store.copy_changes(objects, at, &self.head, Changes::Names)?;
                let mut verdict = compare();
                // Only a count of changed lines reads files. A folder names
                // each file by its content, and a partial clone has no file
                // that its own git did not read.
                if verdict == Freshness::Stale {
                    copy(Changes::Files)?;
                    verdict = compare();
                }
                Known::Review(verdict)
            }
        };
        // A failed read is stale too, so that answer is asked again.
        if known == Known::Review(Freshness::Stale) {
            return Ok(known);
        }
        let kept = serde_json::to_string(&known).unwrap_or_default();
        crate::spawn::accounts::state::write_atomic(&self.memory(root), &kept).ok();
        Ok(known)
    }
}

/// The diff between two commits of the repository at `cwd`, from the store.
/// `None` where the local repository is the one to answer.
pub fn diff_between(cwd: &Path, from: &str, to: &str) -> Option<Result<Vec<u8>, NotRead>> {
    let repo = crate::finalize::repo_identity_from_git_remote(cwd)?;
    if !is_github_repo(&repo) || crate::trust_store::is_bounded() {
        return None;
    }
    let read = || -> Result<Vec<u8>, NotRead> {
        let objects = object_folder(cwd)?;
        let root = crate::agents_config::state_dir(cwd).ok_or(NotRead::NoStateRoot)?;
        Ok(ObjectStore::open(&root, "https://")?.diff_of(&objects, from, to)?)
    };
    Some(read())
}

fn object_folder(cwd: &Path) -> Result<PathBuf, NotRead> {
    let common = crate::git_paths::common_dir(cwd).ok_or(NotRead::NoObjects)?;
    Ok(common.join("objects"))
}

#[cfg(test)]
#[path = "trust_coverage_tests.rs"]
mod tests;
