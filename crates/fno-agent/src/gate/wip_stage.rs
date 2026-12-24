//! What an automatic save of unfinished work holds: every tracked change, and
//! the untracked files that are work. A build or package folder is never work,
//! and neither is a pile of files over the limit. A file that is left out stays
//! on disk, and the save's message counts it.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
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

/// Stage a save into `index`, or into the worktree's own index. None when git
/// fails: the caller then commits nothing.
pub(crate) fn stage(cwd: &Path, index: Option<&Path>) -> Option<Staged> {
    let top = git(cwd, index, &["rev-parse", "--show-toplevel"])?;
    let top = Path::new(OsStr::from_bytes(top.trim_ascii_end()));
    if let Some(why) = fno_proto::git::cannot_stage(top) {
        eprintln!("save: {why}");
        return None;
    }
    let nested = fno_proto::git::nested_repos(top, index)?;
    let own = fno_proto::git::own_tree(&nested)?;
    let mut update = vec!["add", "--update", "--"];
    update.extend(own.iter().map(String::as_str));
    git(top, index, &update)?;

    let cached = ["diff", "--cached", "--no-renames"];
    let added = ["--name-only", "--diff-filter=A", "-z"];
    let staged = git(top, index, &[cached.as_slice(), &added].concat())?;
    let others = ["ls-files", "--others", "--exclude-standard", "-z"];
    let others = git(top, index, &others)?;
    let mut files = new_files(top, &staged, true);
    files.extend(new_files(top, &others, false));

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
    on_paths(top, index, &["add"], add)?;
    on_paths(top, index, &["reset", "-q"], unstage)?;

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
        left_out: left_out(build.len(), over.len(), repos),
    })
}

fn left_out(build: usize, over: usize, repos: usize) -> Option<String> {
    (build + over + repos > 0).then(|| {
        format!(
            "Left out, still on disk: {build} file(s) in build or package folders, \
             {repos} nested repository(ies), \
             {over} new file(s) over the limit of {MAX_FILES} files and {} MB.",
            MAX_BYTES / (1024 * 1024)
        )
    })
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
    top: &Path,
    index: Option<&Path>,
    command: &[&str],
    files: impl Iterator<Item = &'a NewFile>,
) -> Option<()> {
    let mut names: Vec<u8> = Vec::new();
    for file in files {
        names.extend_from_slice(file.path.as_os_str().as_bytes());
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
fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = match index {
        Some(index) => fno_proto::git::git_on_index(dir, index),
        None => fno_proto::git::git_in(dir),
    };
    cmd.args(["-c", crate::git_paths::NO_HOOKS]).args(args);
    let out = cmd.output_bounded(LOCAL_SECS).ok()?;
    out.status.success().then_some(out.stdout)
}

#[cfg(test)]
#[path = "wip_stage_tests.rs"]
mod tests;
