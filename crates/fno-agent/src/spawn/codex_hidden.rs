//! The local sockets of a bounded codex worker on Linux. codex keeps no list
//! of names there: the network part of a profile closes every new socket or
//! none. So the profile hides what holds the socket of another program.
//!
//! codex mounts an empty folder over a hidden one, and a folder named inside it
//! opens again. A single socket cannot be named that way. It can be hidden, but
//! only until its program starts again, or until the next command. When a link
//! takes the place of a hidden file, each later command fails.

use crate::codex_sockets::{Kept, Sockets, MOST_ENTRIES};
use serde_json::{json, Map, Value};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The services that answer for the names of users and hosts. git and ssh ask
/// them.
const LOOKUPS: &[&str] = &[
    "/run/nscd",
    "/run/systemd/resolve",
    "/run/systemd/userdb",
    "/var/lib/sss/pipes",
];

/// The folders of container engines, also one that is not there yet.
const ENGINES: &[&str] = &["/run/podman", "/run/containerd"];

/// Whether codex's sandbox mounts each entry of a profile, as on Linux.
#[cfg(not(test))]
pub(crate) fn mounts() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(test)]
thread_local!(pub(crate) static MOUNTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// A test asks for this form on its own thread, on any system.
#[cfg(test)]
pub(crate) fn mounts() -> bool {
    MOUNTS.get()
}

/// The folders that a profile hides by name. The agents home stays readable,
/// because the worker's own fno reads it.
pub(crate) fn programs(agents: &[PathBuf], others: Vec<PathBuf>) -> Vec<PathBuf> {
    // SAFETY: getuid takes no argument and cannot fail.
    let user = format!("/run/user/{}", unsafe { libc::getuid() });
    let homes = agents.iter().map(|root| crate::paths::AgentsHome::at(root));
    let engines = ENGINES.iter().map(PathBuf::from);
    let known = homes
        .map(|home| home.main_dir())
        .chain(others)
        .chain(engines);
    known.chain([user.into()]).collect()
}

/// The agents home whose [`crate::paths::AgentsHome::main_dir`] is `dir`.
fn agents_home(dir: &Path) -> Option<crate::paths::AgentsHome> {
    let home = crate::paths::AgentsHome::at(dir.parent()?);
    (home.main_dir() == dir).then_some(home)
}

fn is_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

/// The sockets that a program listens on now, from the text of
/// `/proc/net/unix`. The path is the eighth column, and it can hold spaces.
fn listening(table: &str) -> Vec<PathBuf> {
    let path = |line: &str| {
        let mut rest = line;
        let mut flags = "";
        for column in 0..7 {
            let (value, after) = rest.trim_start().split_once(char::is_whitespace)?;
            if column == 3 {
                flags = value;
            }
            rest = after;
        }
        let path = rest.trim();
        (flags == "00010000" && path.starts_with('/')).then(|| PathBuf::from(path))
    };
    table.lines().filter_map(path).collect()
}

/// What the system tells about its sockets.
struct Machine {
    /// The text of `/proc/net/unix`.
    table: String,
    /// The folder where the system's own programs keep theirs.
    run: PathBuf,
}

impl Machine {
    fn here() -> Self {
        Self {
            table: std::fs::read_to_string("/proc/net/unix").unwrap_or_default(),
            run: "/run".into(),
        }
    }

    /// Whether a program of this user could have made `path`.
    fn is_the_users(&self, path: &Path) -> bool {
        // SAFETY: getuid takes no argument and cannot fail.
        let user = unsafe { libc::getuid() };
        let is_own = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.uid() == user);
        is_own && !path.starts_with(&self.run)
    }
}

/// Each socket that is listened on and that no entry covers yet, those of the
/// system and of other users first: a program of this user can make so many
/// that not all get an entry. The worker's `own` and the named ones stay out.
/// So does the main socket of a daemon that is older than its folder: the next
/// daemon puts a link there. [`check`] sees that socket, and no profile is used.
fn others(sockets: &Sockets, own: &[&Path], machine: &Machine) -> Vec<PathBuf> {
    let is_in = |path: &Path, dirs: &[PathBuf]| dirs.iter().any(|dir| path.starts_with(dir));
    let homes = sockets.programs.iter().filter_map(|dir| agents_home(dir));
    let mains: Vec<PathBuf> = homes.map(|home| home.supervisor_sock()).collect();
    let is_open = |path: &Path| {
        own.iter().any(|dir| path.starts_with(dir))
            || is_in(path, &sockets.named)
            || LOOKUPS.iter().any(|dir| path.starts_with(dir))
            || is_in(path, &mains)
    };
    let mut found: Vec<PathBuf> = listening(&machine.table)
        .iter()
        .map(|path| crate::paths::resolve_loose(path))
        .filter(|path| is_socket(path) && !is_in(path, &sockets.programs) && !is_open(path))
        .collect();
    found.sort();
    found.dedup();
    found.sort_by_key(|path| machine.is_the_users(path));
    found
}

/// Hide `dir` in `files`, and open again what `named` has inside it.
fn close(files: &mut Map<String, Value>, dir: &Path, named: &[PathBuf]) {
    let mut set = |path: &Path, access: &str| {
        files.insert(path.to_string_lossy().into_owned(), json!(access));
    };
    let inside: Vec<&PathBuf> = named.iter().filter(|path| path.starts_with(dir)).collect();
    let folder = |path: &&PathBuf| {
        let is_dir = path.is_dir();
        let holder = if is_dir {
            Some(path.as_path())
        } else {
            path.parent()
        };
        holder.unwrap_or(path.as_path()).to_path_buf()
    };
    let folders: Vec<PathBuf> = inside.iter().map(folder).collect();
    if !folders.iter().any(|folder| folder == dir) {
        set(dir, "none");
        folders.iter().for_each(|folder| set(folder, "write"));
        return;
    }
    // A named socket directly in `dir`: hide the folders and sockets beside it.
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let holds = entry.file_type().is_ok_and(|kind| kind.is_dir()) || is_socket(&path);
        if holds && !inside.iter().any(|named| named.starts_with(&path)) {
            set(&path, "none");
        }
    }
}

/// Hide in `files` the sockets of other programs. `own` are the folders of the
/// worker itself.
pub(crate) fn hide(files: &mut Map<String, Value>, sockets: &Sockets, own: &[&Path]) {
    hide_with(files, sockets, own, &Machine::here());
}

fn hide_with(files: &mut Map<String, Value>, sockets: &Sockets, own: &[&Path], machine: &Machine) {
    for dir in &sockets.programs {
        close(files, dir, &sockets.named);
    }
    for path in others(sockets, own, machine).iter().take(MOST_ENTRIES) {
        files.insert(path.to_string_lossy().into_owned(), json!("none"));
    }
    // codex makes an empty file in the real folder for a `read` entry that is
    // not there. The person's own git and fno would read that file. A
    // `.codex` folder gets one from codex in any case.
    files.retain(|path, access| {
        let path = Path::new(path);
        let is_codex = path.file_name().is_some_and(|name| name == ".codex");
        *access != "read" || !path.is_absolute() || is_codex || path.exists()
    });
}

/// What a bounded worker in `cwd` cannot reach, one line each for the spawn.
pub(crate) fn notes(cwd: &Path) -> Vec<String> {
    let mut lines = vec![
        "a bounded codex worker opens no local socket of another program: Docker, Podman, tmux \
         and `systemctl --user` do not answer there. Ports do"
            .to_string(),
    ];
    if others(&Sockets::at(cwd), &[cwd], &Machine::here()).len() > MOST_ENTRIES {
        lines.push(format!(
            "more than {MOST_ENTRIES} other programs listen on local sockets here, so a bounded \
             codex worker can still open some of them"
        ));
    }
    lines
}

/// Prints its last word when no path in its arguments is a socket.
const LOOK: &str = r#"for path; do test -S "$path" && exit 1; done; echo asked"#;

/// Run one command with the profile `name` of `settings`. It looks for the
/// sockets that `files` hides. A machine that does not let codex mount, or an
/// entry that codex cannot mount, gives no answer.
pub(crate) fn check(name: &str, settings: &[String], files: &Value, cwd: &Path) -> Kept {
    let mut argv = ["codex", "sandbox", "-P", name].map(String::from).to_vec();
    argv.extend(settings.iter().cloned());
    argv.push("--".into());
    let entries = files.as_object().into_iter().flatten();
    let hidden = entries.filter(|(_, access)| *access == "none");
    let mut paths: Vec<String> = hidden.map(|(path, _)| path.clone()).collect();
    let homes = paths.iter().filter_map(|dir| agents_home(Path::new(dir)));
    let mains = homes.map(|home| home.supervisor_sock().to_string_lossy().into_owned());
    let mains: Vec<String> = mains.collect();
    paths.extend(mains);
    let mut look = vec!["/bin/sh", "-c", LOOK, "sh"];
    look.extend(paths.iter().map(String::as_str));
    let limit = crate::codex_profile::ASK_LIMIT;
    let (_, out, _) = crate::sandbox_probe::run_bounded(&argv, &look, true, cwd, limit);
    if out.lines().any(|line| line == "asked") {
        Kept::Yes
    } else {
        Kept::Unknown
    }
}

#[cfg(test)]
#[path = "codex_hidden_tests.rs"]
mod tests;
