//! A repository that lies in the tree of another one. git starts there only
//! when each setting that the repository makes itself is known here, or is the
//! same in the person's own settings.

use super::{answer, as_path, git_dir_of, path_in, same_repository};
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// The known settings, as section and last word. git compares both parts
/// without case and prints them in lower case. Before a new one goes in, read
/// all that git-config(1) says about it.
const KNOWN: &[(&str, &[&str])] = &[
    (
        "branch",
        &[
            "merge",
            "pushremote",
            "rebase",
            "remote",
            "vscode-merge-base",
        ],
    ),
    ("commit", &["gpgsign"]),
    (
        "core",
        &[
            "autocrlf",
            "bare",
            "eol",
            "filemode",
            "ignorecase",
            "logallrefupdates",
            "precomposeunicode",
            "repositoryformatversion",
            "symlinks",
        ],
    ),
    ("extensions", &["objectformat", "refstorage"]),
    ("fetch", &["prune"]),
    ("lfs", &["repositoryformatversion"]),
    ("pull", &["rebase"]),
    ("push", &["autosetupremote", "default"]),
    (
        "remote",
        &["fetch", "gh-resolved", "pushurl", "tagopt", "url"],
    ),
    ("submodule", &["active", "url"]),
    ("user", &["email", "name", "signingkey"]),
];

/// The known settings that hold an address.
const ADDRESSES: &[&str] = &["pushremote", "pushurl", "remote", "url"];

/// The kinds of address that are known.
const SCHEMES: &[&str] = &[
    "file", "ftp", "ftps", "git", "git+ssh", "http", "https", "ssh", "ssh+git",
];

/// The kinds of remote that git can use there, when the person's settings do
/// not say it.
const PROTOCOLS: &[(&str, &str)] = &[
    ("protocol.file.allow", "never"),
    ("protocol.ftp.allow", "always"),
    ("protocol.ftps.allow", "always"),
    ("protocol.git.allow", "always"),
    ("protocol.http.allow", "always"),
    ("protocol.https.allow", "always"),
    ("protocol.ssh.allow", "always"),
];

/// Why git does not start in a repository inside another one.
pub(super) enum Refusal {
    /// git gave no answer about its settings, or not in time.
    Unread,
    /// The repository makes a setting that is not known here.
    Sets(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Unread => write!(out, "It did not read its settings there."),
            Refusal::Sets(key) => write!(
                out,
                "It is a repository inside another one, and fno does not know the setting \
                 {key:?} that is made there. This command shows it: git config --list --show-origin"
            ),
        }
    }
}

struct Entry {
    key: Vec<u8>,
    value: Vec<u8>,
    /// Whether the repository sets it, and not the person.
    own: bool,
}

/// Whether the repository that `dir` is in lies in the tree of another one and
/// is not part of it. A linked worktree can lie elsewhere, so the place of the
/// git directory counts too, and `dir` can be a link, so its own place does. A
/// `.git` in the home folder or above it is not a repository around them. In one
/// of the `projects` the repository that is known there counts, beside the one
/// that the files show.
pub(super) fn is_inner(dir: &Path, home: Option<&Path>, projects: &[PathBuf]) -> bool {
    let Ok(real) = dir.canonicalize() else {
        return false;
    };
    let home = home.and_then(|home| home.canonicalize().ok());
    let projects = with_git_dirs(projects);
    let around = |place: &Path| {
        let below = place.ancestors();
        let below = below.take_while(|folder| home.is_none() || folder.canonicalize().ok() != home);
        let found = below.flat_map(|folder| {
            let shown = GitDirs::of(folder).into_iter();
            shown.chain(GitDirs::known(folder, &projects))
        });
        found.collect::<Vec<_>>()
    };
    let is_part_of_all = |own: &GitDirs, outer: &[GitDirs]| {
        let places = [&own.git_dir, &own.shared];
        let mut kept = places.into_iter().flat_map(|place| around(place));
        outer.iter().all(|outer| own.is_part_of(outer)) && kept.all(|outer| own.is_part_of(&outer))
    };
    // git can skip a damaged one, so each of them has to be part of the next.
    let is_ordinary = |place: &Path| {
        let all = around(place);
        let mut each = all.iter().enumerate();
        each.all(|(at, own)| is_part_of_all(own, all.get(at..).unwrap_or_default()))
    };
    !(is_ordinary(&real) && as_written(dir).is_some_and(|dir| is_ordinary(&dir)))
}

/// Each project with its git directory. One that is a linked worktree itself is
/// known by its files only.
fn with_git_dirs(projects: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let own = projects.iter().filter_map(|project| {
        let git_dir = project.join(".git");
        let is_own = git_dir.is_dir();
        is_own.then_some((project.canonicalize().ok()?, git_dir))
    });
    own.collect()
}

/// A linked worktree of a project.
#[derive(Clone, Debug)]
pub(super) struct Linked {
    pub(super) git_dir: PathBuf,
    /// The main checkout of the project.
    pub(super) project: PathBuf,
}

/// The linked worktree whose top is `dir`. `None` in a project that lies inside
/// another repository too: git starts there with settings of its own.
pub(super) fn linked(dir: &Path, home: Option<&Path>, projects: &[PathBuf]) -> Option<Linked> {
    let known = with_git_dirs(projects);
    let (listed, (project, _)) = listed(&dir.canonicalize().ok()?, &known)?;
    let git_dir = listed.canonicalize().ok()?;
    (!is_inner(project, home, projects)).then(|| Linked {
        git_dir,
        project: project.clone(),
    })
}

/// The folder that git's own list has for a worktree at `folder`, and the project
/// that the list belongs to. The list has it under the folder's name, or under
/// the name in the folder's own `.git` file. That file says nothing alone: the
/// entry in the list has to name this folder.
fn listed<'a>(
    folder: &Path,
    projects: &'a [(PathBuf, PathBuf)],
) -> Option<(PathBuf, &'a (PathBuf, PathBuf))> {
    let noted = folder.join(".git").is_file().then(|| git_dir_of(folder));
    let noted = noted.flatten();
    let noted = noted.as_deref().and_then(Path::file_name);
    let names = [
        folder.file_name(),
        noted.filter(|_| noted != folder.file_name()),
    ];
    projects.iter().find_map(|project| {
        names.iter().flatten().find_map(|name| {
            let listed = project.1.join("worktrees").join(name);
            let tree = listed.join(path_in(&std::fs::read(listed.join("gitdir")).ok()?));
            let is_here = tree.parent()?.canonicalize().ok()? == folder;
            is_here.then_some((listed, project))
        })
    })
}

/// The full path of `dir` with the links after its last `..` as they are. A
/// folder before a `..` is not around the place that it leads to.
fn as_written(dir: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(dir).ok()?;
    let parts: Vec<Component<'_>> = path.components().collect();
    let Some(last) = parts.iter().rposition(|part| *part == Component::ParentDir) else {
        return Some(path);
    };
    let (before, after) = parts.split_at(last + 1);
    let mut place = before.iter().collect::<PathBuf>().canonicalize().ok()?;
    place.extend(after);
    Some(place)
}

/// A git directory and the one that it shares with its worktrees.
struct GitDirs {
    git_dir: PathBuf,
    shared: PathBuf,
}

impl GitDirs {
    /// `None` when `folder` is not the top of a repository and not a git
    /// directory itself. One that does not read right counts too, because
    /// nobody can say that a repository in it is a part of it.
    fn of(folder: &Path) -> Option<Self> {
        let git = folder.join(".git");
        if git.is_file() {
            let named = git_dir_of(folder).unwrap_or(git);
            return Some(
                Self::at(named.clone()).unwrap_or_else(|| Self::new(named.clone(), named)),
            );
        }
        Self::at(git).or_else(|| Self::at(folder.to_path_buf()))
    }

    /// The project at `folder`, or the linked worktree of a project that git's
    /// own list has there.
    fn known(folder: &Path, projects: &[(PathBuf, PathBuf)]) -> Option<Self> {
        let folder = folder.canonicalize().ok()?;
        if let Some((_, git_dir)) = projects.iter().find(|(project, _)| *project == folder) {
            return Some(Self::new(git_dir.clone(), git_dir.clone()));
        }
        let (listed, (_, git_dir)) = listed(&folder, projects)?;
        Some(Self::new(listed, git_dir.clone()))
    }

    /// The git directory `git_dir`, by what git always keeps in one. A folder
    /// that cannot be looked into counts as one.
    fn at(git_dir: PathBuf) -> Option<Self> {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        let is_there = |path: PathBuf| match path.symlink_metadata() {
            Ok(_) => true,
            Err(why) => !matches!(why.kind(), NotFound | NotADirectory),
        };
        let shared = git_dir.join("commondir");
        let shared = shared.is_file().then(|| std::fs::read(shared));
        let is_unread = matches!(shared, Some(Err(_)));
        let shared = match shared {
            Some(Ok(text)) => git_dir.join(path_in(&text)),
            _ => git_dir.clone(),
        };
        // A project can have a folder with one of the last two names.
        let is_file = |name: &str| {
            let path = git_dir.join(name);
            !path.is_dir() && is_there(path)
        };
        let is_marked = is_there(git_dir.join("HEAD")) || is_file("config") || is_file("commondir");
        let is_one = is_marked && (is_unread || is_there(shared.join("refs")));
        is_one.then(|| Self::new(git_dir, shared))
    }

    /// A path that does not resolve stays as written.
    fn new(git_dir: PathBuf, shared: PathBuf) -> Self {
        let real = |dir: PathBuf| dir.canonicalize().unwrap_or(dir);
        Self {
            git_dir: real(git_dir),
            shared: real(shared),
        }
    }

    /// Whether this is `outer` itself, a linked worktree of it or a submodule.
    /// git keeps the last two in fixed folders of the outer git directory, and
    /// the submodules of a linked worktree in the folder of that worktree.
    fn is_part_of(&self, outer: &Self) -> bool {
        let kept = self.shared.join("worktrees");
        let kept = kept.canonicalize().unwrap_or(kept);
        let is_linked = self.git_dir.parent().is_some_and(|folder| folder == kept);
        let Ok(below) = self.shared.strip_prefix(&outer.shared) else {
            return false;
        };
        let names: Vec<_> = below.iter().take(3).collect();
        let is_kept_there = match names.as_slice() {
            [] => true,
            [first, ..] if *first == "modules" => true,
            [first, _, third] => *first == "worktrees" && *third == "modules",
            _ => false,
        };
        is_kept_there && (is_linked || self.git_dir == self.shared)
    }
}

/// What git gets in the repository at `dir` beside the shared settings.
pub(super) fn settings(
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    until: Instant,
) -> Result<Vec<(OsString, OsString)>, Refusal> {
    let entries = read(dir, env, until).ok_or(Refusal::Unread)?;
    let theirs = |key: &[u8]| {
        let set = entries.iter().rev().find(|set| !set.own && set.key == key);
        set.map(|set| set.value.as_slice())
    };
    let mut given: Vec<(&[u8], &[u8])> = Vec::new();
    // The hooks folder needs no setting: git looks into the repository itself,
    // and so it does for a path that is not a full one.
    let hooks = theirs(b"core.hookspath").filter(|path| matches!(path.first(), Some(b'/' | b'~')));
    given.push((b"core.hookspath", hooks.unwrap_or(b"/dev/null")));
    // The kinds of remote. One that is a folder is one more repository with
    // settings of its own, so it needs the person's word.
    let kinds = theirs(b"protocol.allow");
    given.push((b"protocol.allow", b"never"));
    given.push((b"protocol.ext.allow", b"never"));
    for (key, unset) in PROTOCOLS {
        let allow = theirs(key.as_bytes()).or(kinds);
        given.push((key.as_bytes(), allow.unwrap_or(unset.as_bytes())));
    }
    let is_helper = |key: &[u8]| parts(key) == (&b"credential"[..], &b"helper"[..]);
    for set in entries.iter().filter(|set| set.own) {
        // The value alone says nothing about a setting that adds others.
        let adds = [&b"extensions"[..], b"include", b"includeif"].contains(&parts(&set.key).0);
        let same =
            |other: &Entry| !adds && !other.own && other.key == set.key && other.value == set.value;
        if set.key == b"core.sshcommand" {
            given.push((&set.key, theirs(&set.key).unwrap_or(b"ssh")));
        } else if is_helper(&set.key) {
            // An empty helper clears the list, and the person's follow below.
            given.push((&set.key, b""));
        } else if set.key != b"core.hookspath"
            && !is_known(&set.key, &set.value)
            && !entries.iter().any(same)
        {
            let key = String::from_utf8_lossy(&set.key).into_owned();
            return Err(Refusal::Sets(key));
        }
    }
    if given.iter().any(|(key, _)| is_helper(key)) {
        let kept = entries.iter().filter(|set| !set.own && is_helper(&set.key));
        given.extend(kept.map(|set| (set.key.as_slice(), set.value.as_slice())));
    }
    let given = given.into_iter();
    Ok(given
        .map(|(key, value)| (as_path(key).into(), as_path(value).into()))
        .collect())
}

fn is_known(key: &[u8], value: &[u8]) -> bool {
    let (section, word) = parts(key);
    let named = |name: &&str| name.as_bytes() == word;
    let mut known = KNOWN.iter();
    let listed = known.any(|(a, words)| a.as_bytes() == section && words.iter().any(named))
        // One editor's notes on a branch, under more names than one.
        || section == b"branch" && word.starts_with(b"gk-");
    listed && (!ADDRESSES.iter().any(named) || is_plain_address(value))
}

/// Whether the kind of this address is known.
fn is_plain_address(value: &[u8]) -> bool {
    let kind = |mark: &[u8]| {
        let at = value.windows(mark.len()).position(|part| part == mark)?;
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || b"+-.".contains(byte);
        value.get(..at).filter(|kind| kind.iter().all(is_word))
    };
    let served = |kind: &[u8]| SCHEMES.iter().any(|name| name.as_bytes() == kind);
    kind(b"::").is_none() && kind(b"://").is_none_or(served)
}

/// Every setting that git reads at `dir`, with the files that one includes.
fn read(dir: &Path, env: &dyn Fn(&str) -> Option<OsString>, until: Instant) -> Option<Vec<Entry>> {
    let mut git = same_repository(dir, dir, env);
    git.args(["config", "--list", "--show-scope", "-z"]);
    let (true, out) = answer(&mut git, until)? else {
        return None;
    };
    let mut fields = out.split(|byte| *byte == 0);
    let mut entries = Vec::new();
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        // A key alone means true.
        let mut entry = entry.splitn(2, |byte| *byte == b'\n');
        entries.push(Entry {
            key: entry.next().unwrap_or_default().to_vec(),
            value: entry.next().unwrap_or(b"true").to_vec(),
            own: scope == b"local" || scope == b"worktree",
        });
    }
    Some(entries)
}

/// The section of a key and its last word.
fn parts(key: &[u8]) -> (&[u8], &[u8]) {
    let mut section = key.splitn(2, |byte| *byte == b'.');
    let mut word = key.rsplitn(2, |byte| *byte == b'.');
    (
        section.next().unwrap_or_default(),
        word.next().unwrap_or_default(),
    )
}
