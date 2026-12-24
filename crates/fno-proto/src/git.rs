//! The one way fno starts git. Every crate that runs git takes its command from
//! here, so all of them read a repository under the same settings.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The settings travel in the environment, so an argument list stays as its
/// caller wrote it. git older than 2.31 does not read them there.
const SETTINGS: [(&str, &str); 3] = [
    ("core.fsmonitor", "false"),
    ("safe.bareRepository", "explicit"),
    ("diff.ignoreSubmodules", "dirty"),
];

/// `git` with `dir` as its working directory.
///
/// `status` and `diff` do not report uncommitted work in a nested repository.
/// A caller that is about to delete a tree asks [`nested_repos`] too, and one
/// that stages a whole tree names it with [`own_tree`].
pub fn git_in(dir: impl AsRef<Path>) -> Command {
    command(dir.as_ref(), &|name| std::env::var_os(name))
}

fn command(dir: &Path, env: &dyn Fn(&str) -> Option<OsString>) -> Command {
    let mut git = Command::new("git");
    git.current_dir(dir);
    // A worker's environment can hold settings of its own, so these come after.
    let held: usize = env("GIT_CONFIG_COUNT")
        .and_then(|count| count.to_str()?.trim().parse().ok())
        .unwrap_or(0);
    for (n, (key, value)) in SETTINGS.iter().enumerate() {
        git.env(format!("GIT_CONFIG_KEY_{}", held + n), key);
        git.env(format!("GIT_CONFIG_VALUE_{}", held + n), value);
    }
    git.env("GIT_CONFIG_COUNT", (held + SETTINGS.len()).to_string());
    if env("GIT_DIR").is_none() {
        let home = env("HOME").map(PathBuf::from);
        if let Some(root) = bare_root(dir, home.as_deref()) {
            git.env("GIT_DIR", root);
        }
    }
    git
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
            return None;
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

    /// Exit code and stdout of `git <args>` in `dir`.
    fn read(mut git: Command, home: &Path, args: &str) -> (Option<i32>, String) {
        for (name, value) in worker(home) {
            // The count is the one that the constructor raised.
            if !git.get_envs().any(|(set, _)| set == name) {
                git.env(name, value);
            }
        }
        let child = git
            .args(args.split(' '))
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
                let mut plain = Command::new("git");
                plain.current_dir(&dir);
                let plain = read(plain, &home, args);
                let ours = read(command(&dir, &env), &home, args);
                assert_eq!(ours, plain, "{folder}: {args}");
            }
        }
    }
}
