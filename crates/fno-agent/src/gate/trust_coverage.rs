//! The git facts that make a review count for a head, read from fno's own store
//! ([`crate::trust_objects`]).
//!
//! The local repository answers first. Only its yes makes a review count, so
//! only a yes is asked here, and then this answer is the one that counts. An
//! answer is remembered beside the store under the merge bases it was read
//! from, so it stays when the base branch moves. With no answer the head reads
//! as not measured. A bounded worker cannot write the store, so it asks the
//! daemon.

use crate::review_freshness::{measure, Freshness, Read};
use crate::trust_broker::{Ask, AskError};
use crate::trust_objects::{store_dir, Changes, ObjectStore, ObjectsError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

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

/// One question about two commits. The answer never changes for the same merge
/// bases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    /// `github.com/<owner>/<name>`.
    repo: String,
    /// The branch the PR merges into.
    base: String,
    /// The commit the asker's repository has for it. The store fetches a base
    /// that does not have it.
    base_seen: String,
    /// The merge bases as the asker's repository has them. They only find an
    /// answer: the store saves it under its own.
    from: Vec<String>,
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
            from: Vec::new(),
            head: head.to_string(),
            about,
        };
        question.is_plain().then_some(question)
    }

    /// `merge_base` is the one of `head`.
    pub(crate) fn commits(
        cwd: &Path,
        base_ref: &str,
        merge_base: &str,
        head: &str,
    ) -> Option<Self> {
        let mut question = Self::new(cwd, base_ref, head, About::Commits)?;
        question.from = vec![merge_base.to_string()];
        Some(question)
    }

    /// `read` reads the asker's repository.
    pub(crate) fn review(
        cwd: &Path,
        read: &Read,
        base_ref: &str,
        at: &str,
        head: &str,
        cap: usize,
    ) -> Option<Self> {
        let about = About::Review {
            at: at.to_string(),
            cap,
        };
        let mut question = Self::new(cwd, base_ref, head, about)?;
        let merge_base = |commit| read(&["merge-base", base_ref, commit]);
        // Without them no answer is found, and the store is asked.
        let from = [at, head].into_iter().map_while(merge_base);
        question.from = from
            .map(|id| String::from_utf8_lossy(&id).trim().to_string())
            .collect();
        Some(question)
    }

    pub(crate) fn repo(&self) -> &str {
        &self.repo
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
            && self
                .from
                .iter()
                .all(|id| crate::pr_worktree::is_full_oid(id))
    }

    /// Where the answer is that was read from the merge bases `from`.
    fn memory(&self, root: &Path) -> PathBuf {
        let base_seen = String::new();
        let name = Self {
            base_seen,
            ..self.clone()
        };
        let name = serde_json::to_vec(&name).unwrap_or_default();
        let name = blake3::hash(&name).to_hex();
        store_dir(root).join("fno-answers").join(name.as_str())
    }

    fn remembered_in(&self, root: &Path) -> Option<Known> {
        let text = std::fs::read_to_string(self.memory(root)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The answer of an earlier process, from one file.
    pub(crate) fn remembered(&self, cwd: &Path) -> Option<Known> {
        self.remembered_in(&crate::agents_config::state_dir(cwd)?)
    }

    /// Ask the store, or the daemon where this process may not write it.
    /// `None` is not measured, and the reason is on stderr. After `until`
    /// nobody waits for the answer.
    pub(crate) fn ask(&self, cwd: &Path, until: Option<Instant>) -> Option<Known> {
        let answer = self.answer_at(cwd, until);
        if let Err(why) = &answer {
            let short = self.head.get(..9).unwrap_or(&self.head);
            eprintln!("coverage: the review of {short} is not measured: {why}");
        }
        answer.ok()
    }

    fn answer_at(&self, cwd: &Path, until: Option<Instant>) -> Result<Known, NotRead> {
        let objects = object_folder(cwd)?;
        if crate::trust_store::is_bounded() {
            let env = |name: &str| std::env::var(name).ok();
            let session = crate::spawn_context::resolve_attester_identity(&env).0;
            let branch = crate::finalize::git_capture(cwd, &["branch", "--show-current"]);
            let ask = Ask::Covered {
                session: session.unwrap_or_default(),
                branch: branch.unwrap_or_default(),
                question: self.clone(),
                objects,
            };
            return Ok(ask.read_known(until)?);
        }
        let root = crate::agents_config::state_dir(cwd).ok_or(NotRead::NoStateRoot)?;
        Ok(self.answer(&root, "https://", &objects, until)?)
    }

    /// Answer from the store under `root`, and remember it.
    pub(crate) fn answer(
        &self,
        root: &Path,
        remote: &str,
        objects: &Path,
        until: Option<Instant>,
    ) -> Result<Known, ObjectsError> {
        if let Some(known) = self.remembered_in(root) {
            return Ok(known);
        }
        let store = ObjectStore::open(root, remote, until)?;
        let base = store.base_with(&self.repo, &self.base, &self.base_seen)?;
        let reviewed = match &self.about {
            About::Commits => None,
            About::Review { at, .. } => Some(at),
        };
        let mut found = self.clone();
        found.from.clear();
        for commit in reviewed.into_iter().chain([&self.head]) {
            store.copy_history(objects, &base, commit)?;
            found.from.push(store.merge_base(&base, commit)?);
        }
        if let Some(known) = found.remembered_in(root) {
            return Ok(known);
        }
        let known = match &self.about {
            About::Commits => {
                let merge_base = found.from.concat();
                let range = format!("{merge_base}..{}", self.head);
                let since = store.read(&["rev-list", "--ancestry-path", "--reverse", &range])?;
                let since = String::from_utf8_lossy(&since);
                let since = since.lines().map(str::to_string).collect();
                Known::Commits(Commits { merge_base, since })
            }
            About::Review { at, cap } => {
                let copy = |what| {
                    for (from, commit) in found.from.iter().zip([at, &self.head]) {
                        store.copy_changes(objects, from, commit, what)?;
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
        crate::spawn::accounts::state::write_atomic(&found.memory(root), &kept).ok();
        Ok(known)
    }
}

/// The diff between two commits of the repository at `cwd` and the names of its
/// files, from the store. `None` where the local repository is the one to
/// answer.
pub fn diff_between(
    cwd: &Path,
    from: &str,
    to: &str,
) -> Option<Result<(Vec<u8>, Vec<u8>), NotRead>> {
    let repo = crate::finalize::repo_identity_from_git_remote(cwd)?;
    if !is_github_repo(&repo) || crate::trust_store::is_bounded() {
        return None;
    }
    let read = || -> Result<(Vec<u8>, Vec<u8>), NotRead> {
        let objects = object_folder(cwd)?;
        let root = crate::agents_config::state_dir(cwd).ok_or(NotRead::NoStateRoot)?;
        let store = ObjectStore::open(&root, "https://", None)?;
        let diff = store.diff_of(&objects, from, to)?;
        Ok((diff, store.read(&["diff", "--name-only", from, to])?))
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
