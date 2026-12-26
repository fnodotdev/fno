//! The one way fno starts git. Every crate that runs git takes its command from
//! here, so all of them read a repository under the same settings.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

mod inner;
use inner::{Linked, Refusal};

/// The settings travel in the environment, so an argument list stays as its
/// caller wrote it. git older than 2.31 does not read them there.
const SETTINGS: [(&str, &str); 8] = [
    ("core.fsmonitor", "false"),
    ("safe.bareRepository", "explicit"),
    ("diff.ignoreSubmodules", "dirty"),
    ("fetch.recurseSubmodules", "false"),
    ("diff.submodule", "short"),
    ("push.recurseSubmodules", "no"),
    ("status.submoduleSummary", "false"),
    ("submodule.recurse", "false"),
];

/// The variables that name a repository in place of the working directory.
const REPOSITORY: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// How long the reads that prepare one command can take together. They run
/// before the caller's own limit starts.
const READ_LIMIT: Duration = Duration::from_secs(10);

static PROJECTS: OnceLock<fn() -> Vec<PathBuf>> = OnceLock::new();

/// Name the checkouts that the person's settings give as projects. In one of
/// them and in its linked worktrees, that repository is always around a folder,
/// also when the files there say something else. `projects` runs before each git
/// start, so it starts no git itself. Without it the files alone answer.
pub fn know_projects(projects: fn() -> Vec<PathBuf>) {
    PROJECTS.set(projects).ok();
}

fn projects() -> Vec<PathBuf> {
    PROJECTS.get().map_or_else(Vec::new, |projects| projects())
}

/// `git` with `dir` as its working directory.
///
/// `status` and `diff` do not report uncommitted work in a nested repository.
/// A caller that is about to delete a tree asks [`nested_repos`] too, and one
/// that stages a whole tree names it with [`own_tree`].
pub fn git_in(dir: impl AsRef<Path>) -> Command {
    Tree::unnamed(dir.as_ref()).start(None, &|name| std::env::var_os(name))
}

/// A worktree that a caller acts on. git gets the git directory of a linked
/// worktree of one of the projects by name, from the list of worktrees that the
/// project's own repository keeps. The list is asked one time, so all the starts
/// of one caller read one repository: a worktree that is removed or moved in
/// between is an error from git.
///
/// Any other folder reads as with [`git_in`]. The session registry, a node and a
/// manifest do not say which repository a worktree is of.
#[derive(Clone, Debug)]
pub struct Tree {
    dir: PathBuf,
    linked: Option<Linked>,
}

impl Tree {
    /// The tree whose top is `dir`. A folder below the top is not looked up.
    pub fn at(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref().to_path_buf();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let linked = inner::linked(&dir, home.as_deref(), &projects());
        Self { dir, linked }
    }

    fn unnamed(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            linked: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The main checkout of the project that this is a linked worktree of.
    pub fn project(&self) -> Option<&Path> {
        self.linked.as_ref().map(|linked| linked.project.as_path())
    }

    /// `git` with this tree as its working directory.
    pub fn git(&self) -> Command {
        self.start(None, &|name| std::env::var_os(name))
    }

    /// [`Tree::git`] on an index file other than the tree's own. The settings
    /// depend on the index, so a caller names it here and not on the finished
    /// command.
    pub fn git_on_index(&self, index: impl AsRef<Path>) -> Command {
        self.start(Some(index.as_ref()), &|name| std::env::var_os(name))
    }

    /// The tree that this folder is in, looked up at its top. `None` when git
    /// gives no answer.
    pub fn top(&self) -> Option<Self> {
        if let Some(linked) = &self.linked {
            return Some(Self {
                dir: self.dir.canonicalize().ok()?,
                linked: Some(linked.clone()),
            });
        }
        let mut git = self.git();
        git.args(["rev-parse", "--show-toplevel"]);
        let (ok, top) = answer(&mut git, Instant::now() + READ_LIMIT)?;
        ok.then(|| Self::at(as_path(top.trim_ascii_end())))
    }

    /// The nested repositories that the index of the tree names and that are
    /// checked out, as paths below the top. `None` when git gives no answer.
    /// `index` is an index file other than the tree's own.
    pub fn nested_repos(&self, index: Option<&Path>) -> Option<Vec<PathBuf>> {
        let top = self.top()?;
        let mut git = self.start(index, &|name| std::env::var_os(name));
        git.args(["ls-files", "--stage", "--full-name", "-z", ":/"]);
        let (true, listed) = answer(&mut git, Instant::now() + READ_LIMIT)? else {
            return None;
        };
        Some(
            listed
                .split(|byte| *byte == 0)
                .filter(|entry| entry.starts_with(b"160000 "))
                .filter_map(|entry| entry.splitn(2, |byte| *byte == b'\t').nth(1))
                .map(as_path)
                .filter(|path| top.dir.join(path).join(".git").exists())
                .collect(),
        )
    }

    /// The git directory alone is named, and not the tree too. The working
    /// directory is the top of it, and this is what git itself tells the hooks
    /// and filters that it starts in a linked worktree. So one that works in
    /// another folder reads there what it always did.
    fn start(&self, index: Option<&Path>, env: &dyn Fn(&str) -> Option<OsString>) -> Command {
        let mut git = Command::new("git");
        git.current_dir(&self.dir);
        if let Some(linked) = &self.linked {
            for name in REPOSITORY {
                git.env_remove(name);
            }
            git.env("GIT_DIR", &linked.git_dir);
        }
        if let Some(index) = index {
            git.env("GIT_INDEX_FILE", index);
        }
        settle(&mut git, &self.dir, &|name| match &self.linked {
            _ if name == "GIT_INDEX_FILE" && index.is_some() => index.map(Into::into),
            Some(linked) if name == "GIT_DIR" => Some(linked.git_dir.clone().into()),
            Some(_) if REPOSITORY.contains(&name) => None,
            _ => env(name),
        });
        git
    }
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
    let until = Instant::now() + READ_LIMIT;
    let home = env("HOME").map(PathBuf::from);
    let shared = SETTINGS.map(|(key, value)| (OsString::from(key), OsString::from(value)));
    // The caller names the repository itself with GIT_DIR.
    let inner = env("GIT_DIR").is_none() && inner::is_inner(dir, home.as_deref(), &projects());
    let own = if inner {
        inner::settings(dir, env, until)
    } else {
        Ok(Vec::new())
    };
    let own = match own {
        Ok(own) => own,
        Err(why) => return refuse(command, dir, &why),
    };
    // A tree can name a value for one nested repository, and that one wins over
    // the shared setting. So each of them gets the shared value by its name.
    let Some(names) = nested_names(dir, inner, env, until) else {
        return refuse(command, dir, &Refusal::Unread);
    };
    let named = names.into_iter().map(|name| {
        let mut key = OsString::from("submodule.");
        key.push(name);
        key.push(".ignore");
        (key, "dirty".into())
    });
    // A worker's environment can hold settings of its own, so these come after.
    let mut count: usize = env("GIT_CONFIG_COUNT")
        .and_then(|count| count.to_str()?.trim().parse().ok())
        .unwrap_or(0);
    for (key, value) in own.into_iter().chain(shared).chain(named) {
        command.env(format!("GIT_CONFIG_KEY_{count}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{count}"), value);
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
    if env("GIT_DIR").is_none() {
        if let Some(root) = bare_root(dir, home.as_deref()) {
            command.env("GIT_DIR", root);
        }
    }
}

/// Keep `command` from starting, and say why one time for each folder.
fn refuse(command: &mut Command, dir: &Path, why: &Refusal) {
    static SAID: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    // git refuses to start on a count that is no number. So the caller gets an
    // error, and never a command that has only some of the settings.
    command.env("GIT_CONFIG_COUNT", "unread");
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let said = SAID.lock().map(|mut said| !said.insert(dir.clone()));
    if !said.unwrap_or(false) {
        writeln!(
            std::io::stderr(),
            "fno: git does not start in {dir:?}. {why}"
        )
        .ok();
    }
}

/// The names under which the tree at `dir` describes nested repositories. Most
/// trees have none, and then this reads their index and starts nothing. `None`
/// when the reads did not end in time.
fn nested_names(
    dir: &Path,
    inner: bool,
    env: &dyn Fn(&str) -> Option<OsString>,
    until: Instant,
) -> Option<BTreeSet<OsString>> {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let named = |name: &str| env(name).map(|path| dir.join(path));
    // git skips a `.git` that holds no repository and goes on up. A name too
    // many does no harm, so every folder that has one is asked.
    let above = dir.ancestors().filter(|dir| dir.join(".git").exists());
    let mut tops: Vec<PathBuf> = above.map(Path::to_path_buf).collect();
    if named("GIT_DIR").is_some() {
        let top = named("GIT_WORK_TREE").unwrap_or_else(|| dir.clone());
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    let mut names = BTreeSet::new();
    for top in tops {
        let git_dir = || named("GIT_DIR").or_else(|| git_dir_of(&top));
        let index = named("GIT_INDEX_FILE").or_else(|| Some(git_dir()?.join("index")));
        if !index.is_some_and(|index| lists_a_repository(&index)) {
            continue;
        }
        let file = top.join(".gitmodules").into_os_string();
        for source in [
            ["--file".into(), file],
            ["--blob".into(), ":.gitmodules".into()],
            ["--blob".into(), "HEAD:.gitmodules".into()],
        ] {
            let mut read = same_repository(&top, &dir, env);
            read.arg("config").args(source);
            if inner {
                read.env("GIT_NO_LAZY_FETCH", "1");
            }
            read.args(["-z", "--name-only", "--get-regexp", r"^submodule\."]);
            let (_, keys) = answer(&mut read, until)?;
            names.extend(keys.split(|byte| *byte == 0).filter_map(|key| {
                let key = key.strip_prefix(b"submodule.")?;
                let end = key.iter().rposition(|byte| *byte == b'.')?;
                Some(as_path(key.get(..end)?).into_os_string())
            }));
        }
    }
    Some(names)
}

/// Plain git at `at`, on the repository that the caller's command reads at `dir`.
fn same_repository(at: &Path, dir: &Path, env: &dyn Fn(&str) -> Option<OsString>) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(at);
    for name in REPOSITORY {
        match env(name) {
            Some(path) => git.env(name, dir.join(path)),
            None => git.env_remove(name),
        };
    }
    if let Some(home) = env("HOME") {
        git.env("HOME", home);
    }
    // With it `git config` reads one file and not the settings.
    git.env_remove("GIT_CONFIG");
    git
}

/// Whether `command` succeeded, and its stdout. `None` when it did not start or
/// did not end by `until`, and then it is stopped.
fn answer(command: &mut Command, until: Instant) -> Option<(bool, Vec<u8>)> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let (send, read) = std::sync::mpsc::channel();
    if let Some(mut pipe) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if pipe.read_to_end(&mut out).is_ok() {
                send.send(out).ok();
            }
        });
    }
    let left = until.saturating_duration_since(Instant::now());
    let out = read.recv_timeout(left).ok();
    if out.is_none() {
        child.kill().ok();
    }
    let ended = child.wait().ok()?;
    Some((ended.success(), out?))
}

/// Whether the index file can list a nested repository. It looks for the mode
/// of one, so a yes can be wrong and a no is not. git can keep the entries in a
/// second file beside the index, and that answers yes too.
fn lists_a_repository(index: &Path) -> bool {
    // Only a plain file: a read of anything else can wait forever.
    if !index.is_file() {
        return false;
    }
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
    if !git.is_file() {
        return None;
    }
    let text = std::fs::read(git).ok()?;
    Some(folder.join(path_in(text.strip_prefix(b"gitdir: ")?)))
}

/// The path that one of git's own files holds, as git reads it: without the
/// line ends after it, and only up to a zero byte.
fn path_in(text: &[u8]) -> PathBuf {
    let last = text.iter().rposition(|byte| !b"\r\n".contains(byte));
    let text = last.and_then(|last| text.get(..=last)).unwrap_or_default();
    as_path(text.split(|byte| *byte == 0).next().unwrap_or_default())
}

/// Whether the files at `dir` or above it are a repository. A caller asks this
/// when git gave no answer: "git did not start there" is not "there is none".
pub fn has_repository(dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let mut folders = dir.ancestors();
    folders.any(|folder| folder.join(".git").exists() || is_bare_layout(folder))
}

/// The bare repository that `dir` is in, which git reads under these settings
/// only by name. A layout inside another repository's tree is not one: git
/// refuses it. Neither is an ordinary `.git` folder, where git knows its tree.
/// A `.git` in the home folder or above it does not count as such a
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
            let own = root
                .as_ref()
                .is_some_and(|root| *root == folder.join(".git"));
            if root.is_none() || own || points_to != root {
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

/// [`Tree::nested_repos`] for a caller that starts no other git there.
pub fn nested_repos(dir: &Path, index: Option<&Path>) -> Option<Vec<PathBuf>> {
    Tree::at(dir).nested_repos(index)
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
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    }

    /// The project that the tests' settings name.
    static PROJECT: OnceLock<PathBuf> = OnceLock::new();

    /// Ordinary and bare repositories, and the worktrees of both, read as they
    /// do with plain git. So do the settings that a worker already carries.
    #[test]
    fn git_in_reads_repositories_and_worktrees_as_plain_git_does() {
        let base = std::env::temp_dir().join(format!("fno-git-in-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(&base).unwrap();
        let scratch = Scratch(base.canonicalize().unwrap());
        let home = scratch.0.join("home");
        std::fs::create_dir(&home).unwrap();
        // A filter of the person's own, for the repository inside another one.
        let filter = "[filter \"up\"]\n\tclean = tr a-z A-Z\n\tsmudge = tr A-Z a-z\n";
        std::fs::write(home.join(".gitconfig"), filter).unwrap();
        let made = Command::new("/bin/sh")
            .arg("-ec")
            .arg(
                r#"
                git init -q -b main seed; cd seed; echo a > a; git add a; git commit -qm a
                git worktree add -q ../linked -b linked 2>/dev/null; mkdir ../linked/deep
                git worktree add -q ../far/linked -b far 2>/dev/null; echo b > a; cd ..
                git clone -q --bare seed main.git
                git -C main.git worktree add -q ../beside -b beside 2>/dev/null
                git -C main.git worktree add -q inside -b inside 2>/dev/null
                mkdir folder; git clone -q --bare seed folder/.bare
                echo 'gitdir: ./.bare' > folder/.git
                git init -q home; git clone -q --bare seed home/own.git
                git init -q outer; git init -q -b main outer/inner; cd outer/inner
                echo 'a filter=up' > .gitattributes; echo a > a; git add .; git commit -qm a
                echo b > a; git config remote.origin.url elsewhere
                git config filter.up.clean 'tr a-z A-Z'; cd ../..
                git init -q other; git -C other config core.editor vi
                git -C other -c protocol.file.allow=always submodule -q add "$PWD/seed" mod
                "#,
            )
            .current_dir(&scratch.0)
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .status()
            .unwrap();
        assert!(made.success());

        PROJECT.set(scratch.0.join("seed")).unwrap();
        know_projects(|| PROJECT.get().cloned().into_iter().collect());
        let env = |name: &str| {
            let held = worker(&home).into_iter().find(|(set, _)| *set == name);
            held.map(|(_, value)| value)
        };
        for folder in [
            "seed",
            "seed/.git",
            "linked",
            "linked/deep",
            "far/linked",
            "other/mod",
            "main.git",
            "main.git/refs",
            "main.git/inside",
            "beside",
            "folder",
            "folder/.bare",
            "home/own.git",
            "outer/inner",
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
                let mut ours = Tree::at(&dir).start(None, &env);
                ours.args(&args);
                assert_eq!(read(ours, &home), plain, "the tree {folder}: {args:?}");
                // The same from outside, with the folder in the arguments.
                let at: Vec<&str> = ["-C", folder].iter().chain(&args).copied().collect();
                let ours = read(tool(git, &at, &scratch.0, &env), &home);
                assert_eq!(ours, plain, "-C {folder}: {args:?}");
            }
            // git gets a name at the top of a project's worktree, and only there.
            let is_named = ["linked", "far/linked"].contains(&folder);
            assert_eq!(Tree::at(&dir).project().is_some(), is_named, "{folder}");
        }

        // A person's settings for submodules do not count in any repository.
        for (key, theirs, ours) in [
            ("diff.submodule", "log", "short"),
            ("push.recurseSubmodules", "check", "no"),
            ("status.submoduleSummary", "true", "false"),
            ("submodule.recurse", "true", "false"),
        ] {
            let dir = scratch.0.join("outer");
            let mut set = Command::new("git");
            set.current_dir(&dir).args(["config", key, theirs]);
            assert_eq!(read(set, &home).0, Some(0));
            let get = tool(OsStr::new("git"), &["config", "--get", key], &dir, &env);
            assert_eq!(read(get, &home), (Some(0), format!("{ours}\n")));
        }

        // git does not start where an inner repository makes a setting that is
        // not known here. An ordinary repository can make every setting.
        for (folder, code) in [("outer", 0), ("outer/inner", 128)] {
            let dir = scratch.0.join(folder);
            let mut set = Command::new("git");
            set.current_dir(&dir).args(["config", "core.editor", "vi"]);
            assert_eq!(read(set, &home).0, Some(0));
            let status = tool(OsStr::new("git"), &["status"], &dir, &env);
            assert_eq!(read(status, &home).0, Some(code), "{folder}");
        }

        // The files of a worktree name another repository now. In a worktree of
        // the project it is the inner one of two, and else there is only one.
        for (folder, code) in [("linked", 128), ("beside", 0)] {
            let dir = scratch.0.join(folder);
            std::fs::write(dir.join(".git"), "gitdir: ../other/.git\n").unwrap();
            let read = |args: &[&str]| read(tool(OsStr::new("git"), args, &dir, &env), &home);
            assert_eq!(read(&["status"]).0, Some(code), "{folder}");
        }

        // The project's own list says which repository that worktree is of, and
        // a repository that the environment names does not count.
        let listed = scratch.0.join("seed/.git/worktrees/linked");
        let tree = Tree::at(scratch.0.join("linked"));
        let elsewhere = |name: &str| match name {
            "GIT_DIR" => Some(scratch.0.join("other/.git").into()),
            _ => env(name),
        };
        let git_dir = |env: &dyn Fn(&str) -> Option<OsString>| {
            let mut git = tree.start(None, env);
            git.args(["rev-parse", "--absolute-git-dir"]);
            read(git, &home)
        };
        let own = (Some(0), format!("{}\n", listed.display()));
        assert_eq!(git_dir(&env), own);
        assert_eq!(git_dir(&elsewhere), own);
        // A worktree that leaves the list after that is an error.
        std::fs::remove_dir_all(&listed).unwrap();
        assert_eq!(git_dir(&env).0, Some(128));
    }
}
