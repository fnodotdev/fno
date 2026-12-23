//! Commit facts for every worktree of one repo, in one git call for each fact.
//! Hundreds of worktrees at three git calls each outran the sweeps that ask.

use crate::bounded_cmd::{output_with_timeout_stdin, LOCAL_SECS};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The heads of a repo's worktrees. A head git cannot read has no age and no
/// count: it is absent, never zero.
pub(crate) struct Heads {
    by_path: HashMap<String, String>,
    ages: HashMap<String, String>,
}

fn git_with_input(repo: &Path, args: &[&str], input: &str) -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(repo);
    let out = output_with_timeout_stdin(cmd, LOCAL_SECS, input).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Heads {
    /// `listing` is the text of `git worktree list --porcelain`.
    pub(crate) fn read(repo: &Path, listing: &str) -> Heads {
        let mut by_path = HashMap::new();
        let mut path = "";
        for line in listing.lines() {
            if let Some(rest) = line.strip_prefix("worktree ") {
                path = rest;
            } else if let Some(sha) = line.strip_prefix("HEAD ") {
                by_path.insert(path.to_string(), sha.to_string());
            }
        }
        // One missing commit fails a whole `rev-list`, so this read, which
        // skips it, also decides which heads `beyond` may ask about.
        let args = [
            "log",
            "--no-walk=unsorted",
            "--ignore-missing",
            "--stdin",
            "--format=%H %cr",
        ];
        let shas: Vec<&str> = by_path.values().map(String::as_str).collect();
        let text = git_with_input(repo, &args, &(shas.join("\n") + "\n")).unwrap_or_default();
        let ages = text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(sha, age)| (sha.to_string(), age.to_string()))
            .collect();
        Heads { by_path, ages }
    }

    /// `git log -1 --format=%cr` for the worktree at `path`.
    pub(crate) fn age(&self, path: &str) -> Option<&str> {
        self.ages.get(self.by_path.get(path)?).map(String::as_str)
    }

    /// For each worktree path, the commits its head has that `base` cannot
    /// reach: `git rev-list --count HEAD --not <base>`.
    pub(crate) fn beyond(&self, repo: &Path, base: &str) -> HashMap<String, i64> {
        let shas: Vec<&str> = self.ages.keys().map(String::as_str).collect();
        if shas.is_empty() {
            return HashMap::new();
        }
        let args = ["rev-list", "--parents", "--stdin", "--not", base];
        let Some(text) = git_with_input(repo, &args, &(shas.join("\n") + "\n")) else {
            return HashMap::new();
        };
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        for line in text.lines() {
            let mut shas = line.split(' ');
            if let Some(commit) = shas.next() {
                parents.insert(commit, shas.collect());
            }
        }
        let count = |head: &str| {
            let mut seen: HashSet<&str> = HashSet::new();
            let mut queue = vec![head];
            while let Some(commit) = queue.pop() {
                if let Some((&commit, up)) = parents.get_key_value(commit) {
                    if seen.insert(commit) {
                        queue.extend(up);
                    }
                }
            }
            seen.len() as i64
        };
        self.by_path
            .iter()
            .filter(|(_, sha)| self.ages.contains_key(*sha))
            .map(|(path, sha)| (path.clone(), count(sha)))
            .collect()
    }
}

#[cfg(test)]
#[path = "heads_tests.rs"]
mod tests;
