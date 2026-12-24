//! A repository that lies in the tree of another one. There git starts the
//! programs of the person's own settings, and not those of that repository.

use super::{answer, as_path, git_dir_of, same_repository};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The settings that make git start a program, as section and last word, and
/// the value for one that the person has not set. git compares both parts
/// without case and prints them in lower case. `None`: no later value undoes the
/// setting, so git does not start.
const PROGRAMS: &[(&str, &str, Option<&str>)] = &[
    ("core", "alternaterefscommand", Some("true")),
    ("core", "askpass", Some("")),
    ("core", "editor", Some(":")),
    ("core", "gitproxy", None),
    ("core", "pager", Some("cat")),
    ("core", "sshcommand", Some("ssh")),
    ("credential", "helper", Some("")),
    // A text diff then stops with an error, so a caller passes --no-ext-diff.
    ("diff", "command", Some("")),
    ("diff", "external", Some("")),
    ("diff", "textconv", Some("cat")),
    ("filter", "clean", Some("")),
    ("filter", "process", Some("")),
    ("filter", "required", Some("false")),
    ("filter", "smudge", Some("")),
    ("gc", "recentobjectshook", None),
    ("gpg", "defaultkeycommand", Some("false")),
    ("gpg", "program", Some("false")),
    ("hook", "command", Some("true")),
    ("interactive", "difffilter", Some("cat")),
    ("merge", "driver", Some("false")),
    ("pager", "", Some("false")),
    ("remote", "receivepack", Some("git-receive-pack")),
    ("remote", "uploadpack", Some("git-upload-pack")),
    ("sequence", "editor", Some(":")),
    ("submodule", "update", Some("none")),
    ("tar", "command", Some("false")),
    ("trailer", "cmd", Some("true")),
    ("trailer", "command", Some("true")),
    ("browser", "cmd", Some("false")),
    ("difftool", "cmd", Some("false")),
    ("man", "cmd", Some("false")),
    ("mergetool", "cmd", Some("false")),
];

struct Entry {
    key: Vec<u8>,
    value: Vec<u8>,
    /// Whether the repository sets it, and not the person.
    own: bool,
}

/// Whether the repository that `dir` is in lies in the tree of another one and
/// is not part of it. A linked worktree and a submodule are part of it: their
/// git directory lies in that of the repository around them. A linked worktree
/// can lie elsewhere, so the place of the git directory counts too. A `.git` in
/// the home folder or above it is not a repository around them.
pub(super) fn is_inner(dir: &Path, home: Option<&Path>) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let home = home.and_then(|home| home.canonicalize().ok());
    let around = |place: &Path| {
        let below = place.ancestors();
        let below = below.take_while(|folder| home.as_deref() != Some(*folder));
        below.filter_map(git_dirs).collect::<Vec<_>>()
    };
    let repositories = around(&dir);
    let Some(own) = repositories.first() else {
        return false;
    };
    let mut all = own.iter().flat_map(|place| around(place));
    let part_of = |outer: &Vec<PathBuf>| {
        let mut own = own.iter();
        own.all(|dir| outer.iter().any(|outer| dir.starts_with(outer)))
    };
    !(repositories.iter().all(part_of) && all.all(|outer| part_of(&outer)))
}

/// The git directory of `folder` and the one that it shares with its worktrees.
/// `None` when `folder` is not the top of a repository. A path that does not
/// resolve stays as written.
fn git_dirs(folder: &Path) -> Option<Vec<PathBuf>> {
    let git_dir = git_dir_of(folder)?;
    // git asks for this file first, and a `.git` without it is no repository.
    git_dir.join("HEAD").symlink_metadata().ok()?;
    let shared = git_dir.join("commondir");
    let shared = shared.is_file().then(|| std::fs::read(shared).ok());
    let shared = shared.flatten().map(|text| {
        let text = text.trim_ascii_end();
        git_dir.join(as_path(text))
    });
    let dirs = [Some(git_dir), shared].into_iter().flatten();
    Some(dirs.map(|dir| dir.canonicalize().unwrap_or(dir)).collect())
}

/// What git gets for each program that the repository at `dir` names itself.
/// `None` when git gave no answer, or when a setting cannot be undone.
pub(super) fn settings(
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    until: Instant,
) -> Option<Vec<(OsString, OsString)>> {
    let entries = read(dir, env, until)?;
    let theirs = |key: &[u8]| {
        let set = entries.iter().rev().find(|set| !set.own && set.key == key);
        set.map(|set| set.value.as_slice())
    };
    let mut given: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    // The hooks folder needs no setting: git looks into the repository itself.
    let hooks = theirs(b"core.hookspath").unwrap_or(b"/dev/null");
    given.push((b"core.hookspath".to_vec(), hooks.to_vec()));
    for set in entries.iter().filter(|set| set.own) {
        let (section, word) = parts(&set.key);
        if section == b"protocol" && word == b"allow" {
            let ext = b"protocol.ext.allow";
            given.push((ext.to_vec(), theirs(ext).unwrap_or(b"never").to_vec()));
        }
        let known = PROGRAMS
            .iter()
            .find(|(a, b, _)| a.as_bytes() == section && (b.is_empty() || b.as_bytes() == word));
        let Some((_, _, neutral)) = known else {
            continue;
        };
        let value = match (theirs(&set.key), neutral) {
            // An empty helper clears the list, and the person's follow below.
            (Some(_), _) if section == b"credential" => &b""[..],
            (Some(value), Some(_)) => value,
            (_, neutral) => (*neutral)?.as_bytes(),
        };
        given.push((set.key.clone(), value.to_vec()));
        // A filter that git must have, and that is now empty, stops git.
        if section == b"filter" && value.is_empty() {
            let end = set.key.len() - word.len();
            let key = [set.key.get(..end)?, b"required"].concat();
            given.push((key, b"false".to_vec()));
        }
    }
    let helper = |key: &[u8]| {
        let (section, word) = parts(key);
        section == b"credential" && word == b"helper"
    };
    if given.iter().any(|(key, _)| helper(key)) {
        let kept = entries.iter().filter(|set| !set.own && helper(&set.key));
        given.extend(kept.map(|set| (set.key.clone(), set.value.clone())));
    }
    let given = given.into_iter();
    Some(
        given
            .map(|(key, value)| (as_path(&key).into(), as_path(&value).into()))
            .collect(),
    )
}

/// The name of a filter that the repository at `dir` sets itself and that git
/// does not get, or `None` when there is none. The outer `None`: no answer.
pub(super) fn lost_filter(
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    until: Instant,
) -> Option<Option<String>> {
    let entries = read(dir, env, until)?;
    let last = |key: &[u8], own: bool| {
        let mut sets = entries.iter().rev();
        sets.find(|set| set.own == own && set.key == key)
            .map(|set| set.value.as_slice())
    };
    let lost = entries.iter().filter(|set| set.own).find(|set| {
        let (section, word) = parts(&set.key);
        section == b"filter"
            && [&b"clean"[..], b"process"].contains(&word)
            && last(&set.key, true) != last(&set.key, false)
    });
    Some(lost.map(|set| {
        let name = set.key.strip_prefix(b"filter.").unwrap_or(&set.key);
        let end = name.iter().rposition(|byte| *byte == b'.');
        String::from_utf8_lossy(name.get(..end.unwrap_or(name.len())).unwrap_or(name)).into_owned()
    }))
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
