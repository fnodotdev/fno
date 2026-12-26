//! Which local sockets a bounded codex worker opens on macOS, and the socket
//! folders that both systems know. For Linux see [`crate::codex_hidden`]. codex
//! takes a list of paths and refuses every other socket. What holds the socket
//! of another program is read-only for the worker, see [`Sockets::fence`].

use crate::bounded_cmd::OutputBounded;
use crate::finalize::git_capture;
use crate::paths::resolve_loose;
use crate::sandbox_probe::run_bounded;
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The codex feature that puts the list in force. [`check`] asks codex for it.
pub(crate) const SWITCH: &str = "features.network_proxy";

/// The newest codex that kept the list when it was measured.
const LAST_GOOD: &str = "0.180.0";

/// How long the walk through a temp folder can take, and how deep it goes.
const WALK_LIMIT: Duration = Duration::from_secs(2);
const WALK_DEPTH: usize = 3;

/// The most read-only entries for one folder. Each one costs every command of
/// the worker time, and the cost grows faster than their number.
pub(crate) const MOST_ENTRIES: usize = 40;

const ASK_LIMIT: Duration = Duration::from_secs(2);

/// What a worker in one folder opens, and what stays closed to it.
#[derive(Default)]
pub(crate) struct Sockets {
    /// Where other programs keep their sockets.
    pub(crate) programs: Vec<PathBuf>,
    /// What the worker opens beside the folders it owns.
    pub(crate) named: Vec<PathBuf>,
}

impl Sockets {
    pub(crate) fn at(cwd: &Path) -> Self {
        let programs = programs(cwd);
        let home = crate::paths::AgentsHome::from_env();
        let graph = crate::backlog::settings::graph_path_at(Some(cwd));
        let states = crate::spawn_seam::worker_state_roots(cwd);
        let graphs = states.iter().map(|s| crate::state_layout::graph_anchor(s));
        let mut named: Vec<PathBuf> = std::iter::once(graph)
            .chain(graphs)
            .map(|graph| crate::graph_keeper::store_socket_for(&graph))
            .chain([home.sandboxed_sock()])
            .map(|path| resolve_loose(&path))
            .collect();
        let agent = std::env::var_os("SSH_AUTH_SOCK").filter(|path| !path.is_empty());
        let others = agent.map(PathBuf::from).into_iter().chain(gpg_folder(cwd));
        named.extend(
            others
                .map(|path| resolve_loose(&path))
                .filter(|path| crate::codex_hidden::mounts() || is_free(&programs, path)),
        );
        Self { programs, named }
    }

    /// Make read-only in `files` what holds the socket of another program, and
    /// give the network part of the profile. `own` are the folders of the
    /// worker itself.
    pub(crate) fn fence(&self, files: &mut Map<String, Value>, own: &[&Path]) -> Value {
        for shared in [shared_temp(), Some(slash_tmp())].into_iter().flatten() {
            if is(files, &shared, "write") {
                fence_temp(files, &shared, live_names().as_deref(), own);
            }
        }
        for dir in &self.programs {
            let is_own = own.iter().any(|own| dir.starts_with(own));
            if is_own || dir.ancestors().any(|dir| is(files, dir, "write")) {
                files.insert(key(dir), json!("read"));
            }
        }
        let own = own.iter().filter(|dir| is_free(&self.programs, dir));
        let open: Map<String, Value> = own
            .copied()
            .chain(self.named.iter().map(PathBuf::as_path))
            .map(|path| (key(path), json!("allow")))
            .collect();
        json!({
            "enabled": true,
            "mode": "full",
            "domains": {"*": "allow"},
            "unix_sockets": open,
            "dangerously_allow_all_unix_sockets": false,
            "allow_local_binding": true,
        })
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn is(files: &Map<String, Value>, path: &Path, access: &str) -> bool {
    files.get(&key(path)).and_then(Value::as_str) == Some(access)
}

/// Whether naming `path` opens no program's socket: a name opens all below it.
fn is_free(programs: &[PathBuf], path: &Path) -> bool {
    !programs
        .iter()
        .any(|dir| dir.starts_with(path) || path.starts_with(dir))
}

pub(crate) fn slash_tmp() -> PathBuf {
    resolve_loose(Path::new("/tmp"))
}

/// The temp folder that all programs of the user share. `None` where that is
/// `/tmp`, which no bounded worker writes.
pub(crate) fn shared_temp() -> Option<PathBuf> {
    let dir = resolve_loose(&std::env::temp_dir());
    (dir != slash_tmp()).then_some(dir)
}

/// The socket folders of fno, the mux, codex, claude, tmux and two editors. One
/// that is not there yet counts too.
fn programs(cwd: &Path) -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    // SAFETY: getuid takes no argument and cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut agents = vec![crate::paths::AgentsHome::from_env().root().to_path_buf()];
    let mut dirs = Vec::new();
    for state in crate::spawn_seam::worker_state_roots(cwd) {
        agents.push(state.join("agents"));
        dirs.push(state.join("mux"));
    }
    dirs.extend(var("FNO_MUX_DIR").map(PathBuf::from));
    let codex = crate::codex_inject::codex_app_server_socket_path();
    dirs.extend(codex.parent().map(Path::to_path_buf));
    let tmux = var("TMUX_TMPDIR").map_or_else(slash_tmp, PathBuf::from);
    dirs.push(tmux.join(format!("tmux-{uid}")));
    let in_tmp = [
        format!("codex-daemon-{uid}"),
        format!("cc-daemon-{uid}"),
        "cc-socks".into(),
    ];
    dirs.extend(in_tmp.map(|name| slash_tmp().join(name)));
    if let Some(temp) = shared_temp() {
        let mut nvim = OsString::from("nvim.");
        nvim.push(var("USER").unwrap_or_default());
        dirs.extend([temp.join(format!("emacs{uid}")), temp.join(nvim)]);
    }
    if crate::codex_hidden::mounts() {
        dirs = crate::codex_hidden::programs(&agents, dirs);
    } else {
        dirs.append(&mut agents);
    }
    dirs.iter().map(|dir| resolve_loose(dir)).collect()
}

/// Close a shared temp folder that the worker writes: the entries that hold a
/// live socket, and each later `*.sock` directly in it. The worker's `own`
/// folders stay. A folder that cannot be judged is read-only as a whole.
fn fence_temp(files: &mut Map<String, Value>, dir: &Path, live: Option<&[String]>, own: &[&Path]) {
    match entries_with_a_socket(dir, live, WALK_LIMIT) {
        Some(entries) => {
            files.insert(format!("{}/*.sock", key(dir)), json!("deny"));
            // A repo can be here too, with a socket of its own.
            let others = entries
                .iter()
                .filter(|entry| !own.contains(&entry.as_path()));
            files.extend(others.map(|entry| (key(entry), json!("read"))));
        }
        None => {
            files.insert(key(dir), json!("read"));
        }
    }
}

/// The names of the sockets that a program listens on now, as it bound them.
/// The system tells them, so nothing connects. `None` when it does not.
fn live_names() -> Option<Vec<String>> {
    let mut list = std::process::Command::new("/usr/sbin/netstat");
    let list = list.args(["-an", "-f", "unix"]).output_bounded(2).ok()?;
    // The path is the ninth column, and it can hold spaces.
    let name = |line: &str| {
        let mut rest = line;
        for _ in 0..8 {
            rest = rest.trim_start().split_once(char::is_whitespace)?.1;
        }
        let name = Path::new(rest.trim()).file_name()?;
        Some(name.to_string_lossy().into_owned())
    };
    let out = String::from_utf8_lossy(&list.stdout);
    let names: Vec<String> = out.lines().filter_map(name).collect();
    (list.status.success() && !names.is_empty()).then_some(names)
}

/// The direct entries of `dir` that are or hold a live socket. Without `live`
/// each socket counts. A program can bind a socket as `x.123` and rename it to
/// `x`, so the first part of a bound name is enough. `None` when the walk took
/// too long or found too many.
fn entries_with_a_socket(
    dir: &Path,
    live: Option<&[String]>,
    limit: Duration,
) -> Option<Vec<PathBuf>> {
    let end = Instant::now() + limit;
    let is_live = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let is_from = |bound: &String| {
            let rest = bound.strip_prefix(&*name);
            rest.is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        };
        live.is_none_or(|live| live.iter().any(is_from))
    };
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let top = entry.path();
        let mut todo = vec![(entry, 0)];
        while let Some((entry, depth)) = todo.pop() {
            if Instant::now() > end {
                return None;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_socket() && is_live(&entry.path()) {
                found.push(top);
                break;
            }
            if kind.is_dir() && depth < WALK_DEPTH {
                let inner = std::fs::read_dir(entry.path()).into_iter().flatten();
                todo.extend(inner.flatten().map(|entry| (entry, depth + 1)));
            }
        }
    }
    (found.len() <= MOST_ENTRIES).then_some(found)
}

/// What codex does with the list.
#[derive(Debug, PartialEq)]
pub(crate) enum Kept {
    Yes,
    /// codex gave no answer in time.
    Unknown,
    /// No worker starts. The text says why and what to do.
    No(String),
}

/// Ask codex whether it keeps the list, with a socket of our own that no list
/// names. `settings` are the config tokens of the worker, with the profile
/// `name`.
pub(crate) fn check(name: &str, settings: &[String], cwd: &Path) -> Kept {
    if !settings.iter().any(|token| token.starts_with(SWITCH)) {
        return Kept::Yes;
    }
    if programs(cwd).contains(&resolve_loose(cwd)) {
        return Kept::No(format!(
            "another program keeps its control sockets in {}, so no bounded worker starts there",
            cwd.display()
        ));
    }
    let bind = |folder: PathBuf| {
        let dir = tempfile::tempdir_in(folder).ok()?;
        let path = dir.path().join("s");
        let listener = std::os::unix::net::UnixListener::bind(&path).ok()?;
        listener.set_nonblocking(true).ok()?;
        Some((dir, path, listener))
    };
    // The path of a temp folder can be too long for a socket.
    let bound = bind(std::env::temp_dir()).or_else(|| bind(slash_tmp()));
    let Some((_dir, path, listener)) = bound else {
        return Kept::Unknown;
    };
    let mut argv = ["codex", "sandbox", "-P", name].map(String::from).to_vec();
    argv.extend(settings.iter().cloned());
    argv.push("--".into());
    let connect = r#"/usr/bin/nc -U -w 1 "$1" </dev/null; echo asked"#;
    let path = path.to_string_lossy();
    let script = ["/bin/sh", "-c", connect, "sh", &path];
    let (_, out, _) = run_bounded(&argv, &script, true, cwd, crate::codex_profile::ASK_LIMIT);
    if listener.accept().is_err() {
        let is_done = out.lines().any(|line| line == "asked");
        return if is_done { Kept::Yes } else { Kept::Unknown };
    }
    let version = crate::codex_ask::installed_codex_version();
    Kept::No(format!(
        "codex {} left local sockets open to a bounded worker, so none starts with it. Use codex \
         {LAST_GOOD}, or another harness",
        version.as_deref().unwrap_or("of an unknown version")
    ))
}

fn git_setting(cwd: &Path, key: &str) -> Option<String> {
    git_capture(cwd, &["config", "--get", key]).filter(|value| !value.is_empty())
}

/// gpg's own socket folder, where commits or tags in `cwd` are signed with it.
fn gpg_folder(cwd: &Path) -> Option<PathBuf> {
    let signs = |key| git_capture(cwd, &["config", "--type=bool", "--get", key]);
    let is_on = |key| signs(key).as_deref() == Some("true");
    if !(is_on("commit.gpgSign") || is_on("tag.gpgSign")) || signs_with_ssh(cwd) {
        return None;
    }
    let ask = ["gpgconf", "--list-dirs", "socketdir"];
    let (code, out, _) = run_bounded(&[], &ask, false, cwd, ASK_LIMIT);
    (code == 0 && !out.trim().is_empty()).then(|| PathBuf::from(out.trim()))
}

fn signs_with_ssh(cwd: &Path) -> bool {
    git_setting(cwd, "gpg.format").as_deref() == Some("ssh")
}

/// The ssh command that git uses in `cwd`, in git's own order.
fn own_ssh(cwd: &Path) -> String {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    var("GIT_SSH_COMMAND")
        .or_else(|| git_setting(cwd, "core.sshCommand"))
        .or_else(|| var("GIT_SSH").map(|path| format!("'{}'", path.replace('\'', r"'\''"))))
        .unwrap_or_else(|| "ssh".into())
}

/// Whether `command` takes the options of OpenSSH.
fn is_openssh(cwd: &Path, command: &str) -> bool {
    let program = command.split_whitespace().next().unwrap_or_default();
    let program = Path::new(program.trim_matches(['"', '\''])).file_stem();
    let program = program.unwrap_or_default().to_string_lossy().to_lowercase();
    let variant = std::env::var("GIT_SSH_VARIANT").ok();
    let variant = variant.or_else(|| git_setting(cwd, "ssh.variant"));
    let kind = variant.filter(|name| name != "auto").unwrap_or(program);
    !["plink", "putty", "tortoiseplink", "simple"].contains(&kind.as_str())
}

/// git's ssh command for a worker with the list. ssh then goes through codex's
/// proxy. codex sets a command of its own when there is none, and that one
/// leaves out what the repo or the person set.
pub(crate) fn ssh_command(cwd: &Path) -> String {
    let own = own_ssh(cwd);
    if !is_openssh(cwd, &own) {
        return own;
    }
    format!(r#"{own} -o "ProxyCommand=/usr/bin/nc -X 5 -x ${{ALL_PROXY#*://}} %h %p""#)
}

/// What a bounded worker in `cwd` loses by the list, one line each.
pub(crate) fn notes(cwd: &Path) -> Vec<String> {
    if crate::codex_hidden::mounts() {
        return crate::codex_hidden::notes(cwd);
    }
    let mut lost = Vec::new();
    if !is_free(&programs(cwd), &resolve_loose(cwd)) {
        lost.push(
            "this folder holds the control sockets of another program: a bounded codex worker \
             opens no socket that it makes in its workspace"
                .to_string(),
        );
    }
    let is_judged =
        |dir: PathBuf| entries_with_a_socket(&dir, live_names().as_deref(), WALK_LIMIT).is_some();
    if !shared_temp().is_none_or(is_judged) {
        lost.push(
            "the shared temp folder holds too much to look through, so it is read-only for a \
             bounded codex worker: `mktemp` without a path fails there"
                .into(),
        );
    }
    if signs_with_ssh(cwd) && git_setting(cwd, "gpg.ssh.program").is_some() {
        lost.push(
            "git signs with a program of your own here: signing can fail in a bounded codex \
             worker"
                .into(),
        );
    }
    lost.extend(ssh_notes(cwd));
    lost
}

fn ssh_notes(cwd: &Path) -> Vec<String> {
    let remotes = git_capture(cwd, &["remote", "-v"]).unwrap_or_default();
    let mut hosts: Vec<&str> = remotes
        .lines()
        .filter_map(|line| ssh_host(line.split_whitespace().nth(1)?))
        .collect();
    hosts.sort_unstable();
    hosts.dedup();
    let own = own_ssh(cwd);
    if !hosts.is_empty() && !is_openssh(cwd, &own) {
        return vec![
            "git's ssh program here takes no OpenSSH options: a bounded codex worker cannot push \
             over ssh"
                .into(),
        ];
    }
    let ask = format!(r#"{own} -G -- "$1""#);
    let has_a_route = |host: &&str| {
        let script = ["/bin/sh", "-c", &ask, "sh", host];
        let (_, out, _) = run_bounded(&[], &script, false, cwd, ASK_LIMIT);
        out.lines().any(|line| {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            matches!(name, "proxyjump" | "proxycommand") && value != "none"
        })
    };
    hosts
        .into_iter()
        .filter(has_a_route)
        .map(|host| {
            format!(
                "your ssh config reaches {host} by a route of its own: a bounded codex worker \
                 connects without it, so a push there can fail"
            )
        })
        .collect()
}

/// The host of an ssh remote, in both spellings of git.
fn ssh_host(url: &str) -> Option<&str> {
    let place = match url.split_once("://") {
        Some(("ssh" | "git+ssh" | "ssh+git", rest)) => rest.split('/').next()?,
        Some(_) => return None,
        None => url
            .split_once(':')
            .map(|(place, _)| place)
            .filter(|place| !place.contains('/'))?,
    };
    let host = place.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

/// A codex that runs its question without a sandbox.
#[cfg(test)]
pub(crate) const LEAKY_CODEX: &str = r#"#!/bin/sh
for path; do :; done
perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new(shift)' "$path"
echo open tmpdir; echo open network; echo asked
"#;

#[cfg(test)]
#[path = "codex_sockets_tests.rs"]
mod tests;
