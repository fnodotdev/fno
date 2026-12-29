//! What an automatic save of unfinished work holds: every tracked change, and
//! the untracked files that are work. A build or package folder is never work,
//! and neither is a pile of files over the limit. A merge that git aborted half
//! way leaves no marker, so an unstaged file equal to the default branch's or
//! the upstream's copy is left out too. A file that is left out stays on disk,
//! and the save's message counts it.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use fno_proto::git::Tree;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Real saves hold a few files. These bounds only stop a pile.
const MAX_FILES: usize = 500;
const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// `target` is not here: this repo has source folders of that name. Cargo tags
/// its output folders, so the tag finds them.
const PACKAGE_DIRS: [&str; 4] = ["node_modules", ".venv", "__pycache__", "site-packages"];
const CACHE_TAG: &str = "CACHEDIR.TAG";
/// How far back a source ref's reflog is read, for a ref that moved after the
/// merge failed.
const EARLIER_VALUES: &str = "10";

#[derive(Debug)]
pub(crate) struct Staged {
    /// One `git diff --name-status` line for each staged path.
    pub landed: Vec<String>,
    /// How many files stay on disk only, and why.
    pub left_out: Option<String>,
}

struct NewFile {
    path: PathBuf,
    size: u64,
    /// The worker had already staged it.
    staged: bool,
}

/// The files whose copies one commit of a source ref already holds.
struct Merged {
    name: String,
    sha: String,
    paths: Vec<PathBuf>,
}

/// Stage a save into `index`, or into the worktree's own index. None when git
/// fails: the caller then commits nothing.
pub(crate) fn stage(tree: &Tree, index: Option<&Path>) -> Option<Staged> {
    let top = &tree.top()?;
    // Read from the worktree's own index before any add: a file the worker
    // staged is theirs, whatever it equals.
    let by_worker = git(
        top,
        None,
        &["diff", "--cached", "--no-renames", "--name-only", "-z"],
    )?;
    let nested = top.nested_repos(index)?;
    let own = fno_proto::git::own_tree(&nested)?;
    let mut update = vec!["add", "--update", "--"];
    update.extend(own.iter().map(String::as_str));
    git(top, index, &update)?;

    let cached = ["diff", "--cached", "--no-renames"];
    let added = ["--name-only", "--diff-filter=A", "-z"];
    let staged = git(top, index, &[cached.as_slice(), &added].concat())?;
    let others = ["ls-files", "--others", "--exclude-standard", "-z"];
    let others = git(top, index, &others)?;
    let mut files = new_files(top.dir(), &staged, true);
    files.extend(new_files(top.dir(), &others, false));

    // git names a repository that is not tracked yet as a folder.
    let all = files.len();
    files.retain(|file| !file.path.as_os_str().as_bytes().ends_with(b"/"));
    let mut repos = all - files.len();
    if !nested.is_empty() {
        let moved = git(top, index, &["diff", "--name-only", "-z"])?;
        let moved = moved.split(|byte| *byte == 0).map(OsStr::from_bytes);
        repos += moved
            .filter(|path| nested.iter().any(|repo| repo.as_os_str() == *path))
            .count();
    }

    let (work, build, over) = choose(files);
    let add = work.iter().filter(|file| !file.staged);
    let unstage = build.iter().chain(&over).filter(|file| file.staged);
    on_paths(top, index, &["add"], add.map(|file| file.path.as_path()))?;
    let unstage = unstage.map(|file| file.path.as_path());
    on_paths(top, index, &["reset", "-q"], unstage)?;

    let all_staged = git(
        top,
        index,
        &[cached.as_slice(), &["--name-only", "-z"]].concat(),
    )?;
    let by_worker: HashSet<&[u8]> = names(&by_worker).collect();
    let open = names(&all_staged)
        .filter(|name| !by_worker.contains(name))
        .collect();
    let merged = merged_copies(top, index, open)?;
    let copies = merged
        .iter()
        .flat_map(|m| m.paths.iter().map(PathBuf::as_path));
    on_paths(top, index, &["reset", "-q"], copies)?;

    let landed = git(
        top,
        index,
        &[cached.as_slice(), &["--name-status"]].concat(),
    )?;
    Some(Staged {
        landed: String::from_utf8_lossy(&landed)
            .lines()
            .map(str::to_string)
            .collect(),
        left_out: left_out(build.len(), over.len(), repos, &merged),
    })
}

/// Of the `open` paths (staged by this save, not by the worker), those whose
/// index entry is the one a source commit has, where that commit is not in HEAD
/// and changed the path since it forked from HEAD. The sources are the default
/// branch (local and remote) and the branch's own upstream, never every branch:
/// a sibling can hold the user's file and be deleted later.
fn merged_copies(
    top: &Tree,
    index: Option<&Path>,
    mut open: HashSet<&[u8]>,
) -> Option<Vec<Merged>> {
    let mut merged = Vec::new();
    if open.is_empty() {
        return Some(merged);
    }
    for (name, sha) in sources(top, index)? {
        if open.is_empty() {
            break;
        }
        // No merge base: nothing shows this commit was merged, so keep the files.
        let Some(base) = merge_base(top, index, "HEAD", &sha) else {
            continue;
        };
        if base == sha {
            continue;
        }
        let diff = ["diff", "--no-renames", "--name-only", "-z"];
        let changed = git(
            top,
            index,
            &[diff.as_slice(), &[base.as_str(), sha.as_str()]].concat(),
        )?;
        let differs = git(
            top,
            index,
            &[diff.as_slice(), &["--cached", sha.as_str()]].concat(),
        )?;
        let differs: HashSet<&[u8]> = names(&differs).collect();
        let mut paths = Vec::new();
        for path in names(&changed) {
            if !differs.contains(path) && open.remove(path) {
                paths.push(PathBuf::from(OsStr::from_bytes(path)));
            }
        }
        if !paths.is_empty() {
            merged.push(Merged { name, sha, paths });
        }
    }
    Some(merged)
}

/// `(ref, commit)` for each source: the current tips first, then the earlier
/// values the reflog holds. An earlier value counts only while the tip still
/// contains it, so the named ref keeps its bytes.
fn sources(top: &Tree, index: Option<&Path>) -> Option<Vec<(String, String)>> {
    let default = crate::canonical_check::default_branch(top.dir());
    let local = format!("refs/heads/{default}");
    let remote = format!("refs/remotes/origin/{default}");
    let heads = [
        "for-each-ref",
        "--format=%(HEAD)%00%(upstream)",
        "refs/heads",
    ];
    let heads = String::from_utf8(git(top, index, &heads)?).ok()?;
    let upstream = heads
        .lines()
        .find_map(|line| line.strip_prefix("*\0"))
        .filter(|name| !name.is_empty());

    let mut list = vec!["for-each-ref", "--format=%(refname)%00%(objectname)"];
    list.extend([local.as_str(), remote.as_str()]);
    list.extend(upstream);
    let tips = String::from_utf8(git(top, index, &list)?).ok()?;
    let tips: Vec<(&str, &str)> = tips.lines().filter_map(|l| l.split_once('\0')).collect();

    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (name, tip) in &tips {
        if seen.insert(tip.to_string()) {
            found.push((name.to_string(), tip.to_string()));
        }
    }
    for (name, tip) in &tips {
        let log = ["log", "-g", "--no-show-signature", "--format=%H", "-n"];
        // No readable reflog means no earlier values: those files stay in the save.
        let Some(log) = git(
            top,
            index,
            &[log.as_slice(), &[EARLIER_VALUES, *name, "--"]].concat(),
        ) else {
            continue;
        };
        for sha in String::from_utf8(log).ok()?.lines() {
            // Marked seen only once accepted: another ref's tip can hold it.
            if !seen.contains(sha)
                && merge_base(top, index, sha, tip).as_deref() == Some(sha)
                && seen.insert(sha.to_string())
            {
                found.push((name.to_string(), sha.to_string()));
            }
        }
    }
    Some(found)
}

fn merge_base(top: &Tree, index: Option<&Path>, a: &str, b: &str) -> Option<String> {
    let out = git(top, index, &["merge-base", a, b])?;
    Some(String::from_utf8(out).ok()?.trim().to_string())
}

/// The names in a `-z` listing.
fn names(listing: &[u8]) -> impl Iterator<Item = &[u8]> {
    listing
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

fn left_out(build: usize, over: usize, repos: usize, merged: &[Merged]) -> Option<String> {
    let mut notes = Vec::new();
    if build + over + repos > 0 {
        notes.push(format!(
            "Left out, still on disk: {build} file(s) in build or package folders, \
             {repos} nested repository(ies), \
             {over} new file(s) over the limit of {MAX_FILES} files and {} MB.",
            MAX_BYTES / (1024 * 1024)
        ));
    }
    notes.extend(merged.iter().map(merged_note));
    (!notes.is_empty()).then(|| notes.join("\n"))
}

fn merged_note(merged: &Merged) -> String {
    let count = merged.paths.len();
    let mut shown: Vec<String> = merged
        .paths
        .iter()
        .take(20)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if count > shown.len() {
        shown.push(format!("+{} more", count - shown.len()));
    }
    format!(
        "Left out, not changed on disk: {count} file(s) equal to {} at {}, already in that \
         commit: {}. A later merge stops on them until they are moved or restored.",
        merged.name,
        merged.sha,
        shown.join("; ")
    )
}

/// Sort new files into work, build output, and work over the limit. The
/// smallest go first, so a source file is never lost to a large artifact.
fn choose(files: Vec<NewFile>) -> (Vec<NewFile>, Vec<NewFile>, Vec<NewFile>) {
    let tagged: HashSet<PathBuf> = files
        .iter()
        .filter(|file| file.path.file_name() == Some(OsStr::new(CACHE_TAG)))
        .filter_map(|file| file.path.parent())
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect();
    let (build, mut work): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|file| in_build_folder(&file.path, &tagged));
    work.sort_by_key(|file| file.size);
    let mut bytes = 0u64;
    let fits = work
        .iter()
        .take(MAX_FILES)
        .take_while(|file| {
            bytes = bytes.saturating_add(file.size);
            bytes <= MAX_BYTES
        })
        .count();
    let over = work.split_off(fits);
    (work, build, over)
}

fn in_build_folder(path: &Path, tagged: &HashSet<PathBuf>) -> bool {
    path.ancestors().skip(1).any(|dir| {
        let name = dir.file_name().and_then(OsStr::to_str).unwrap_or_default();
        name.starts_with(".cargo-") || PACKAGE_DIRS.contains(&name) || tagged.contains(dir)
    })
}

fn new_files(top: &Path, listing: &[u8], staged: bool) -> Vec<NewFile> {
    listing
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| {
            let path = PathBuf::from(OsStr::from_bytes(name));
            let size = std::fs::symlink_metadata(top.join(&path)).map_or(0, |meta| meta.len());
            NewFile { path, size, staged }
        })
        .collect()
}

/// Run a git command on paths given in a file: thousands of names do not fit in
/// an argument list, and a name with `*` in it is not a pattern.
fn on_paths<'a>(
    top: &Tree,
    index: Option<&Path>,
    command: &[&str],
    files: impl Iterator<Item = &'a Path>,
) -> Option<()> {
    let mut names: Vec<u8> = Vec::new();
    for file in files {
        names.extend_from_slice(file.as_os_str().as_bytes());
        names.push(0);
    }
    if names.is_empty() {
        return Some(());
    }
    let mut list = tempfile::NamedTempFile::new().ok()?;
    list.write_all(&names).ok()?;
    let from = format!("--pathspec-from-file={}", list.path().display());
    let mut args = vec!["--literal-pathspecs"];
    args.extend(command);
    args.extend([from.as_str(), "--pathspec-file-nul"]);
    git(top, index, &args).map(|_| ())
}

/// Nobody is present when a save runs, so no hook runs either.
fn git(tree: &Tree, index: Option<&Path>, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = match index {
        Some(index) => tree.git_on_index(index),
        None => tree.git(),
    };
    cmd.args(["-c", crate::git_paths::NO_HOOKS]).args(args);
    let out = cmd.output_bounded(LOCAL_SECS).ok()?;
    out.status.success().then_some(out.stdout)
}

#[cfg(test)]
#[path = "wip_stage_tests.rs"]
mod tests;
