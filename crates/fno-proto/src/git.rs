//! The one way fno starts git. Every crate that runs git takes its command from
//! here, so all of them read a repository under the same settings.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The settings travel in the environment, so an argument list stays as its
/// caller wrote it. git older than 2.31 does not read them there.
const SETTINGS: [(&str, &str); 4] = [
    ("core.fsmonitor", "false"),
    ("safe.bareRepository", "explicit"),
    ("diff.ignoreSubmodules", "dirty"),
    ("fetch.recurseSubmodules", "false"),
];

/// The variables that name a repository in place of the working directory.
const REPOSITORY: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// `git` with `dir` as its working directory.
///
/// `status` and `diff` do not report uncommitted work in a nested repository.
/// A caller that is about to delete a tree asks [`nested_repos`] too, and one
/// that stages a whole tree names it with [`own_tree`].
pub fn git_in(dir: impl AsRef<Path>) -> Command {
    let mut git = Command::new("git");
    git.current_dir(dir.as_ref());
    settle(&mut git, dir.as_ref(), &|name| std::env::var_os(name));
    git
}

/// `git -C <dir>`: the working directory stays the caller's, so a folder that
/// is gone is an answer from git and not a failed start.
pub fn git_at(dir: impl AsRef<Path>) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir.as_ref());
    settle(&mut git, dir.as_ref(), &|name| std::env::var_os(name));
    git
}

/// `git -C <dir>` where the environment names no other repository, for a caller
/// that a git hook can start: git hands a hook these variables.
pub fn git_only_at(dir: impl AsRef<Path>) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir.as_ref());
    for name in REPOSITORY {
        git.env_remove(name);
    }
    settle(&mut git, dir.as_ref(), &|name| {
        std::env::var_os(name).filter(|_| !REPOSITORY.contains(&name))
    });
    git
}

/// `<program> <args>` in `dir`, for a runner that takes any program. git gets
/// its settings here, and so does gh, which starts git itself.
pub fn tool_in(
    program: impl AsRef<OsStr>,
    args: &[impl AsRef<OsStr>],
    dir: impl AsRef<Path>,
) -> Command {
    tool(program.as_ref(), args, dir.as_ref(), &|name| {
        std::env::var_os(name)
    })
}

/// [`tool_in`] for a runner that holds the program and its arguments as one list.
pub fn argv_in(argv: &[impl AsRef<OsStr>], dir: impl AsRef<Path>) -> Command {
    match argv.split_first() {
        Some((program, args)) => tool_in(program, args, dir),
        None => tool_in("", argv, dir),
    }
}

fn tool(
    program: &OsStr,
    args: &[impl AsRef<OsStr>],
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Command {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir);
    let name = Path::new(program).file_name();
    if name.is_some_and(|name| name == "git" || name == "gh") {
        let at = match args {
            [flag, at, ..] if flag.as_ref() == "-C" => dir.join(at.as_ref()),
            _ => dir.to_path_buf(),
        };
        settle(&mut command, &at, env);
    }
    command
}

/// Give `command`, which works on the repository at `dir`, the settings.
fn settle(command: &mut Command, dir: &Path, env: &dyn Fn(&str) -> Option<OsString>) {
    let shared = SETTINGS.map(|(key, value)| (OsString::from(key), value));
    // A tree can name a value for one nested repository, and that one wins over
    // the shared setting. So each of them gets the shared value by its name.
    let named = nested_names(dir, env).into_iter().map(|name| {
        let mut key = OsString::from("submodule.");
        key.push(name);
        key.push(".ignore");
        (key, "dirty")
    });
    // A worker's environment can hold settings of its own, so these come after.
    let mut count: usize = env("GIT_CONFIG_COUNT")
        .and_then(|count| count.to_str()?.trim().parse().ok())
        .unwrap_or(0);
    for (key, value) in shared.into_iter().chain(named) {
        command.env(format!("GIT_CONFIG_KEY_{count}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{count}"), value);
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
    if env("GIT_DIR").is_none() {
        let home = env("HOME").map(PathBuf::from);
        if let Some(root) = bare_root(dir, home.as_deref()) {
            command.env("GIT_DIR", root);
        }
    }
}

/// The names under which the tree at `dir` describes nested repositories. Most
/// trees have none, and then this reads their index and starts nothing.
fn nested_names(dir: &Path, env: &dyn Fn(&str) -> Option<OsString>) -> BTreeSet<OsString> {
    let mut names = BTreeSet::new();
    let top = dir.canonicalize().ok().and_then(|dir| {
        let top = dir.ancestors().find(|dir| dir.join(".git").exists());
        top.map(Path::to_path_buf)
    });
    let top = top.unwrap_or_else(|| dir.to_path_buf());
    let git_dir = env("GIT_DIR").map(|git_dir| dir.join(git_dir));
    let index = env("GIT_INDEX_FILE")
        .map(|index| dir.join(index))
        .or_else(|| Some(git_dir.or_else(|| git_dir_of(&top))?.join("index")));
    let Some(index) = index else {
        return names;
    };
    if !lists_a_repository(&index) {
        return names;
    }
    let file = top.join(".gitmodules").into_os_string();
    for source in [
        ["--file".into(), file],
        ["--blob".into(), ":.gitmodules".into()],
        ["--blob".into(), "HEAD:.gitmodules".into()],
    ] {
        let read = Command::new("git")
            .arg("-C")
            .arg(&top)
            .arg("config")
            .args(source)
            .args(["-z", "--name-only", "--get-regexp", r"^submodule\."])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|child| child.wait_with_output());
        let keys = read.map(|out| out.stdout).unwrap_or_default();
        names.extend(keys.split(|byte| *byte == 0).filter_map(|key| {
            let key = key.strip_prefix(b"submodule.")?;
            let end = key.iter().rposition(|byte| *byte == b'.')?;
            Some(as_path(key.get(..end)?).into_os_string())
        }));
    }
    names
}

/// Whether the index file can list a nested repository. It looks for the mode
/// of one, so a yes can be wrong and a no is not. git can keep the entries in a
/// second file beside the index, and that answers yes too.
fn lists_a_repository(index: &Path) -> bool {
    let entries = std::fs::read(index).unwrap_or_default();
    if entries.windows(4).any(|mode| mode == [0, 0, 0xE0, 0]) {
        return true;
    }
    let beside = index.parent().and_then(|folder| folder.read_dir().ok());
    beside.into_iter().flatten().flatten().any(|file| {
        let name = file.file_name();
        name.as_encoded_bytes().starts_with(b"sharedindex.")
    })
}

/// The git directory that `folder` has or points to.
fn git_dir_of(folder: &Path) -> Option<PathBuf> {
    let git = folder.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let text = std::fs::read_to_string(git).ok()?;
    Some(folder.join(text.strip_prefix("gitdir:")?.trim()))
}

/// The bare repository that `dir` is in, which git reads under these settings
/// only by name. A layout inside another repository's tree is not one: git
/// refuses it. A `.git` in the home folder or above it does not count as such a
/// tree, because people keep their settings files in one.
fn bare_root(dir: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    let home = home.and_then(|home| home.canonicalize().ok());
    let mut root = None;
    for folder in dir.ancestors() {
        if home.as_deref() == Some(folder) {
            break;
        }
        if folder.join(".git").exists() {
            // A folder can hold its bare repository and a `.git` file that
            // points to it. That is the same repository and not another tree.
            let points_to = git_dir_of(folder).and_then(|dir| dir.canonicalize().ok());
            if root.is_none() || points_to != root {
                return None;
            }
        }
        if root.is_none() && is_bare_layout(folder) {
            root = Some(folder.to_path_buf());
        }
    }
    root
}

fn is_bare_layout(folder: &Path) -> bool {
    folder.join("HEAD").is_file() && folder.join("objects").is_dir() && folder.join("refs").is_dir()
}

/// The nested repositories that the index of the tree at `dir` names and that
/// are checked out, as paths below the top. `None` when git gives no answer.
/// `index` is an index file other than the tree's own.
pub fn nested_repos(dir: &Path, index: Option<&Path>) -> Option<Vec<PathBuf>> {
    let run = |args: &[&str]| {
        let mut git = git_in(dir);
        if let Some(index) = index {
            git.env("GIT_INDEX_FILE", index);
        }
        let out = git
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|child| child.wait_with_output())
            .ok()?;
        out.status.success().then_some(out.stdout)
    };
    let top = run(&["rev-parse", "--show-toplevel"])?;
    let top = as_path(top.trim_ascii_end());
    let index = run(&["ls-files", "--stage", "--full-name", "-z", ":/"])?;
    Some(
        index
            .split(|byte| *byte == 0)
            .filter(|entry| entry.starts_with(b"160000 "))
            .filter_map(|entry| entry.splitn(2, |byte| *byte == b'\t').nth(1))
            .map(as_path)
            .filter(|path| top.join(path).join(".git").exists())
            .collect(),
    )
}

/// git prints a path as raw bytes on unix, and as UTF-8 elsewhere.
fn as_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// The pathspecs that keep nested repositories out of a command on the whole
/// tree. Without one there are none: a tree with no tracked file refuses a spec.
/// `None` when a path is not UTF-8, because staging without it is another tree.
pub fn own_tree(nested: &[PathBuf]) -> Option<Vec<String>> {
    if nested.is_empty() {
        return Some(Vec::new());
    }
    let exclude = |path: &PathBuf| Some(format!(":(top,exclude,literal){}", path.to_str()?));
    std::iter::once(Some(":/".to_string()))
        .chain(nested.iter().map(exclude))
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// The environment of a worker: a home folder, and one git setting.
    fn worker(home: &Path) -> [(&'static str, OsString); 4] {
        [
            ("HOME", home.into()),
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", "user.name".into()),
            ("GIT_CONFIG_VALUE_0", "worker".into()),
        ]
    }

    /// Exit code and stdout of `git`.
    fn read(mut git: Command, home: &Path) -> (Option<i32>, String) {
        for (name, value) in worker(home) {
            // The count is the one that the constructor raised.
            if !git.get_envs().any(|(set, _)| set == name) {
                git.env(name, value);
            }
        }
        let child = git
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    }

    /// Ordinary and bare repositories, and the worktrees of both, read as they
    /// do with plain git. So do the settings that a worker already carries.
    #[test]
    fn git_in_reads_repositories_and_worktrees_as_plain_git_does() {
        let base = std::env::temp_dir().join(format!("fno-git-in-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(&base).unwrap();
        let scratch = Scratch(base.canonicalize().unwrap());
        let made = Command::new("/bin/sh")
            .arg("-ec")
            .arg(
                r#"
                git init -q -b main seed; cd seed; echo a > a; git add a; git commit -qm a
                git worktree add -q ../linked -b linked 2>/dev/null; echo b > a; cd ..
                git clone -q --bare seed main.git
                git -C main.git worktree add -q ../beside -b beside 2>/dev/null
                git -C main.git worktree add -q inside -b inside 2>/dev/null
                mkdir folder; git clone -q --bare seed folder/.bare
                echo 'gitdir: ./.bare' > folder/.git
                mkdir home; git init -q home; git clone -q --bare seed home/own.git
                "#,
            )
            .current_dir(&scratch.0)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .status()
            .unwrap();
        assert!(made.success());

        let home = scratch.0.join("home");
        let env = |name: &str| {
            let held = worker(&home).into_iter().find(|(set, _)| *set == name);
            held.map(|(_, value)| value)
        };
        for folder in [
            "seed",
            "linked",
            "main.git",
            "main.git/refs",
            "main.git/inside",
            "beside",
            "folder",
            "folder/.bare",
            "home/own.git",
        ] {
            let dir = scratch.0.join(folder);
            for args in [
                "rev-parse --is-bare-repository",
                "rev-parse --path-format=absolute --git-common-dir",
                "rev-parse --show-toplevel",
                "worktree list --porcelain",
                "log -1 --format=%s",
                "status --porcelain",
                "diff --stat",
                "config --get remote.origin.url",
                "config --get user.name",
            ] {
                let args: Vec<&str> = args.split(' ').collect();
                let mut plain = Command::new("git");
                plain.current_dir(&dir).args(&args);
                let plain = read(plain, &home);
                let git = OsStr::new("git");
                let ours = read(tool(git, &args, &dir, &env), &home);
                assert_eq!(ours, plain, "{folder}: {args:?}");
                // The same from outside, with the folder in the arguments.
                let at: Vec<&str> = ["-C", folder].iter().chain(&args).copied().collect();
                let ours = read(tool(git, &at, &scratch.0, &env), &home);
                assert_eq!(ours, plain, "-C {folder}: {args:?}");
            }
        }
    }
}
