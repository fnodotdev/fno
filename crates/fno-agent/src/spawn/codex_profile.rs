//! The permission profile of a bounded codex worker, and the one place that
//! builds it. Every bounded lane carries it: thread start and resume, exec,
//! exec resume, pane, pane relaunch and the spawn probe.
//!
//! The worker commits, fetches and pushes. The repository's settings stay
//! read-only, and so does every part of a shared git dir that those three do
//! not need. The folder that holds every other worktree is read-only too.
//!
//! No rule for the workspace is a wildcard. codex takes one only to deny, and a
//! denied name also blocks a rename of every folder that could hold it, so npm
//! and cargo fail there. The shared temp folder has one, for its direct entries.
//!
//! The network part lists the local sockets that the worker opens, see
//! [`crate::codex_sockets`].
//!
//! A turn that carries a `sandboxPolicy` replaces the profile, so a bounded
//! turn on a fenced thread sends none. It does not name the profile either:
//! codex would build the profile again, from config that can differ by then.

use crate::codex_blocked::Reader;
use crate::codex_hidden::mounts;
use crate::codex_sockets::{shared_temp, Kept, Sockets};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Each profile's name starts with this. The rest is random: codex merges the
/// tables of its config layers, so a config that knew the name could add an
/// entry to the profile.
const PREFIX: &str = "fno-bounded";

/// How long one question to codex can take. It is asked twice at most.
pub(crate) const ASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(4);

/// A profile as a launch carries it.
#[derive(Clone, Debug)]
pub(crate) struct Profile {
    pub(crate) name: String,
    pub(crate) table: Value,
    /// The worker's own temp folder, where [`takes_own_temp`] allows one.
    temp: Option<PathBuf>,
    /// git's ssh command, where the worker's network goes through codex's proxy.
    ssh: Option<String>,
}

impl Profile {
    /// `table` gets the temp folder to write an entry for.
    fn new(own_temp: bool, table: impl FnOnce(Option<&Path>) -> Value) -> Option<Self> {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).ok()?;
        let name = format!("{PREFIX}-{:016x}", u64::from_ne_bytes(random));
        let temp = own_temp.then(|| temp_folder(&name)).flatten();
        Some(Self {
            table: table(temp.as_deref()),
            name,
            temp,
            ssh: None,
        })
    }

    /// The socket list and the feature that puts it in force go together.
    fn lists_sockets(&self) -> bool {
        self.table.pointer("/network/unix_sockets").is_some()
    }

    /// The config tokens that select, define and arm the profile.
    pub(crate) fn settings(&self) -> Vec<String> {
        let switch = format!("{}.enabled=true", crate::codex_sockets::SWITCH);
        [
            format!("default_permissions={}", json!(self.name)),
            definition_token(self),
        ]
        .into_iter()
        .chain(self.lists_sockets().then_some(switch))
        .flat_map(|setting| ["-c".to_string(), setting])
        .collect()
    }

    /// Ask codex whether it keeps the socket list, for a worker with these
    /// `typed` settings.
    pub(crate) fn check(&self, typed: &Typed, cwd: &Path) -> Kept {
        let mut settings = typed.config.clone();
        settings.extend(self.settings());
        if let Some(files) = self.table.pointer("/filesystem").filter(|_| mounts()) {
            return crate::codex_hidden::check(&self.name, &settings, files, cwd);
        }
        crate::codex_sockets::check(&self.name, &settings, cwd)
    }

    /// The environment that goes with the profile. It makes the temp folder, so
    /// only a caller that sends the profile asks for it.
    fn env(&self) -> Vec<(&'static str, String)> {
        let mut env = GIT_SETTINGS
            .map(|(name, value)| (name, value.to_string()))
            .to_vec();
        if let Some(dir) = self.temp.as_deref().filter(|dir| renew(dir).is_ok()) {
            env.push(("TMPDIR", dir.to_string_lossy().into_owned()));
            // zsh keeps its here-documents in /tmp unless it is told.
            env.push(("TMPPREFIX", dir.join("zsh").to_string_lossy().into_owned()));
        }
        env.extend(self.ssh.clone().map(|ssh| ("GIT_SSH_COMMAND", ssh)));
        env
    }
}

/// The temp folder that goes with the profile `name`. codex names the profile
/// in each reply, so the folder of a running thread is found from there. Only a
/// name that [`Profile::new`] made has one.
fn temp_folder(name: &str) -> Option<PathBuf> {
    let id = name.strip_prefix(PREFIX)?.strip_prefix('-')?;
    let is_ours = id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let home = crate::paths::AgentsHome::from_env_opt()?;
    let folders = crate::state_layout_home::worker_temps_dir(home.root().parent()?);
    let folders = crate::paths::resolve_loose(&folders);
    is_ours.then(|| folders.join(id))
}

/// Whether a tool can make its socket in `dir`. macOS takes 103 bytes for the
/// whole path, and `tsx` adds the longest name of the common tools.
fn has_room(dir: &Path) -> bool {
    dir.as_os_str().len() + "/tsx-4294967295/99999.pipe".len() <= 103
}

/// Whether a worker in `cwd` gets a temp folder of its own. A graph with a very
/// long path has fno's socket in the shared temp folder, and a worker with
/// another one would not find it.
fn takes_own_temp(cwd: &Path) -> bool {
    let graph = crate::backlog::settings::graph_path_at(Some(cwd));
    let socket = crate::graph_keeper::store_socket_for(&graph);
    let longest = temp_folder(&format!("{PREFIX}-{}", "0".repeat(16)));
    socket.parent() == graph.parent() && longest.is_none_or(|dir| has_room(&dir))
}

/// Make the temp folder when it is not there, and mark it as used now. A link in
/// its place is refused.
pub(crate) fn renew(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir)?
        .set_modified(std::time::SystemTime::now())
}

/// The temp folder of the thread that a start or resume reply describes.
pub(crate) fn temp_of_reply(raw: &str) -> Option<PathBuf> {
    temp_folder(&active_profile(raw)?.id)
}

/// Removes the temp folder of a headless worker when its command ended.
pub(crate) struct TempOf<'a>(pub(crate) &'a [String]);

impl Drop for TempOf<'_> {
    fn drop(&mut self) {
        let mut names = self
            .0
            .iter()
            .filter_map(|token| token.strip_prefix("default_permissions="));
        if let Some(dir) = names.find_map(|name| temp_folder(name.trim_matches('"'))) {
            std::fs::remove_dir_all(dir).ok();
        }
    }
}

/// The lowest codex-cli measured to hold the profile on every lane.
pub(crate) const MIN_VERSION: &str = "0.179.0";

/// What stays read-only in the git dir a worker works from.
const OWN_READ_ONLY: &[&str] = &[
    "config",
    "config.worktree",
    "hooks",
    "info",
    "modules",
    "worktrees",
    "branches",
    "remotes",
    "commondir",
    "gitdir",
    "refs/replace",
    "objects/info/alternates",
];

/// What a worker in a linked worktree writes in the shared git dir. The lock
/// files are named because git makes them beside the file they guard.
const SHARED_WRITABLE: &[&str] = &[
    "objects",
    "refs",
    "logs",
    "packed-refs",
    "packed-refs.lock",
    "packed-refs.new",
    "fno-review-reads",
    "lfs",
];

/// Git settings for the worker's shell. A new branch that tracks a remote one
/// and a recorded conflict each write where the profile refuses, and git then
/// stops half way through the checkout or the merge. The cleanup that git
/// starts by itself writes in every worktree, so it would fail each time.
const GIT_SETTINGS: [(&str, &str); 7] = [
    ("GIT_CONFIG_COUNT", "3"),
    ("GIT_CONFIG_KEY_0", "branch.autoSetupMerge"),
    ("GIT_CONFIG_VALUE_0", "false"),
    ("GIT_CONFIG_KEY_1", "rerere.enabled"),
    ("GIT_CONFIG_VALUE_1", "false"),
    ("GIT_CONFIG_KEY_2", "gc.auto"),
    ("GIT_CONFIG_VALUE_2", "0"),
];

/// The codex config table that sets a worker's environment.
const SHELL_ENV: &str = "shell_environment_policy";

/// The exceptions inside [`SHARED_WRITABLE`].
const SHARED_READ_ONLY: &[&str] = &["refs/replace", "objects/info/alternates"];

/// Whether this machine's codex takes the profile. On Linux one command shows
/// if it also works, see [`Profile::check`].
#[cfg(not(test))]
pub(crate) fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
        && version_supported(crate::codex_ask::installed_codex_version().as_deref())
}

#[cfg(test)]
thread_local!(pub(crate) static IN_FORCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// A test turns the profile on for its own thread, on any system.
#[cfg(test)]
pub(crate) fn supported() -> bool {
    IN_FORCE.get()
}

/// [`supported`] for the thread lane. A codex that did not tell its version in
/// time is asked for the profile too, because the server's reply shows whether
/// it took it.
pub(crate) fn worth_asking() -> bool {
    supported()
        || (cfg!(all(target_os = "macos", not(test)))
            && crate::codex_ask::installed_codex_version().is_none())
}

fn version_supported(installed: Option<&str>) -> bool {
    installed
        .and_then(|v| crate::codex_daemon_readiness::compare_versions(v, MIN_VERSION))
        .is_some_and(|order| order != Ordering::Less)
}

/// [`older_setting_note`] for the doctor, which says nothing where no codex is
/// installed.
pub fn doctor_note(cwd: &Path) -> Option<String> {
    crate::codex_ask::installed_codex_version()?;
    older_setting_note(cwd, Reader::Doctor).or_else(|| {
        let open = Open {
            tmpdir: false,
            network: true,
        };
        match definition(cwd, &[], open)?.check(&Typed::default(), cwd) {
            Kept::No(why) => Some(why),
            Kept::Yes | Kept::Unknown => None,
        }
    })
}

/// What a spawn in `cwd` and the doctor print when the older setting stays in
/// use there.
pub(crate) fn older_setting_note(cwd: &Path, reader: Reader) -> Option<String> {
    if supported() {
        let works = if mounts() {
            runs_here(cwd)
        } else {
            git_dirs(cwd).is_some()
        };
        return (!works).then(|| no_profile_note(cwd, reader));
    }
    if let Some(note) = crate::codex_blocked::note(cwd, reader) {
        return Some(note);
    }
    Some(if cfg!(any(target_os = "macos", target_os = "linux")) {
        format!(
            "bounded codex workers use the older sandbox setting, which lets them change \
             repository settings; update codex to {MIN_VERSION} or later"
        )
    } else {
        "bounded codex workers use the older sandbox setting on this system, which lets them \
         change repository settings"
            .to_string()
    })
}

/// Whether codex runs a command in `cwd` with the profile.
pub(crate) fn runs_here(cwd: &Path) -> bool {
    let open = Open {
        tmpdir: false,
        network: true,
    };
    definition(cwd, &[], open)
        .is_some_and(|profile| profile.check(&Typed::default(), cwd) == Kept::Yes)
}

/// The line for a folder that gets no profile on a machine that has it.
fn no_profile_note(cwd: &Path, reader: Reader) -> String {
    if let Some(note) = crate::codex_blocked::note(cwd, reader) {
        return note;
    }
    if is_in_a_repo(cwd) && mounts() {
        return "codex runs no command with fno's sandbox profile here, or git gave no answer. A \
                bounded codex worker uses the older sandbox setting, which lets it change \
                repository settings and open local sockets"
            .to_string();
    }
    if is_in_a_repo(cwd) {
        return "git gave no answer, so a bounded codex worker uses the older sandbox setting, \
                which lets it change repository settings"
            .to_string();
    }
    format!(
        "{} is not in a git repo: a bounded codex worker started there uses the older sandbox \
         setting, which lets it change the settings of repositories below that folder",
        cwd.display()
    )
}

/// Whether a repo is there, without asking git.
pub(crate) fn is_in_a_repo(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

/// What a worker loses in this repo, one line each for the spawn.
pub(crate) fn repo_notes(cwd: &Path) -> Vec<String> {
    let shared = crate::provider::git_common_dir(cwd).map(PathBuf::from);
    let mut lost = Vec::new();
    if cwd.join(".gitmodules").is_file() {
        lost.push("this repo has submodules: a bounded codex worker cannot commit inside one");
    }
    if shared.is_some_and(|dir| dir.join("reftable").is_dir()) {
        lost.push("this repo stores refs as reftable: a bounded codex worker cannot commit in it");
    }
    if !takes_own_temp(cwd) {
        lost.push(
            "the path of fno's state folder is too long for a temp folder of the worker's own: a \
             bounded codex worker uses the shared one",
        );
    }
    let lost = lost.into_iter().map(String::from);
    lost.chain(crate::codex_sockets::notes(cwd)).collect()
}

/// The first message of a headless or pane worker, with [`add_start_line`].
pub fn first_message(message: &str) -> String {
    if supported() {
        add_start_line(message)
    } else {
        message.to_string()
    }
}

/// `message` with what a bounded worker has to know at its end. An empty one
/// stays empty.
pub(crate) fn add_start_line(message: &str) -> String {
    if message.trim().is_empty() {
        return message.to_string();
    }
    format!(
        "{message}\n\nTemp files go in `$TMPDIR`. For a bounded codex worker, `/tmp` is \
         read-only."
    )
}

/// The git dirs of a checkout, links followed, and where worktrees are.
struct GitDirs {
    shared: PathBuf,
    own: PathBuf,
    /// The folders where fno places worktrees.
    homes: Vec<PathBuf>,
    /// The worktrees this repo has now, less the worker's own and those that
    /// `homes` covers.
    others: Vec<PathBuf>,
    /// The worker's own worktree, when it is in one of `homes`.
    top: Option<PathBuf>,
    /// The codex config that applies to the worker.
    config: Vec<PathBuf>,
}

/// What a caller typed that shapes the sandbox: the folders, and the config
/// tokens that the question to codex repeats.
#[derive(Default)]
pub(crate) struct Typed {
    pub(crate) roots: Vec<String>,
    pub(crate) config: Vec<String>,
}

impl Typed {
    /// The settings in a thread's config map.
    pub(crate) fn in_map(config: Option<&Map<String, Value>>) -> Self {
        let mut typed = Self::default();
        for (key, value) in config.into_iter().flatten() {
            typed.add(key, format!("{key}={}", toml_inline(value)));
        }
        typed.finish()
    }

    /// Keep a `-c` value. The question sets the sandbox itself.
    fn add(&mut self, key: &str, setting: String) {
        if key.starts_with(TABLE) || !is_sandbox_key(key) {
            self.config.extend(["-c".to_string(), setting]);
        }
    }

    /// Take the folder list from the settings. As in codex, a later list or
    /// table replaces the one before it.
    fn finish(mut self) -> Self {
        #[derive(Default, serde::Deserialize)]
        struct Config {
            sandbox_workspace_write: Table,
        }
        #[derive(Default, serde::Deserialize)]
        struct Table {
            #[serde(default)]
            writable_roots: Vec<String>,
        }
        let lists = |setting: &&String| {
            let key = setting.split('=').next().unwrap_or_default().trim();
            key == TABLE || key == format!("{TABLE}.writable_roots")
        };
        if let Some(last) = self.config.iter().rev().find(lists) {
            let config: Config = toml::from_str(last).unwrap_or_default();
            self.roots
                .extend(config.sandbox_workspace_write.writable_roots);
        }
        self
    }
}

/// codex's older sandbox table.
const TABLE: &str = "sandbox_workspace_write";

/// The check that [`Open::answer`] runs inside the older sandbox. codex's own
/// `TMPDIR` is a new folder in a new folder, and comes as an argument, because
/// a config can give the command another `TMPDIR`. When the outer folder is
/// open too, something else opened both, and that says nothing about the temp
/// folder setting. With
/// codex's network proxy only the proxy is reachable, and codex marks a sandbox
/// without network.
const ASK: &str = r#"test -w "$1" && ! test -w "${1%/*}" && echo "open tmpdir"
proxied() { case "$HTTPS_PROXY" in http://127.0.0.1:*) test -z "$CODEX_SANDBOX_NETWORK_DISABLED" ;; *) false ;; esac; }
{ (exec 3<>/dev/udp/127.0.0.1/9) || proxied; } && echo "open network"
echo asked"#;

/// The line for a worker that gets the closed default of [`Open`].
const NO_ANSWER: &str = "codex did not say what your sandbox settings allow: this worker gets no \
                         temp folder and no network";

/// What the older setting leaves open. codex reads none of its table under a
/// profile, so a limit that a person set there has to go into the definition.
/// The default is closed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Open {
    pub(crate) tmpdir: bool,
    pub(crate) network: bool,
}

impl Open {
    /// What a headless or pane worker in `cwd` gets. All of it is closed when
    /// codex gives no answer.
    pub(crate) fn asked(cwd: &Path, typed: &Typed) -> Self {
        Self::answer(cwd, &typed.config).unwrap_or_else(|| {
            eprintln!("sandbox-probe: {NO_ANSWER}");
            Self::default()
        })
    }

    /// What a new or resumed thread gets. codex trusts the repo when a thread
    /// starts there, and from then on reads the repo's own config, so the
    /// question goes out both ways. A thread always has its network, which its
    /// claim and `gh` need. `None` when codex gives no answer.
    pub(crate) fn thread(cwd: &Path, typed: &Typed) -> Option<Self> {
        let top = crate::paths::worktree_repo_root(cwd);
        let trust = json!({top.to_string_lossy(): {"trust_level": "trusted"}});
        let mut trusted = typed.config.clone();
        trusted.extend([
            "-c".to_string(),
            format!("projects={}", toml_inline(&trust)),
        ]);
        let (before, after) = (
            Self::answer(cwd, &typed.config)?,
            Self::answer(cwd, &trusted)?,
        );
        Some(Self {
            tmpdir: before.tmpdir && after.tmpdir,
            network: true,
        })
    }

    /// codex's own answer for a worker in `cwd` with this typed config: only
    /// codex knows its config layers, their order and which it trusts. A codex
    /// that gives none is asked once more.
    fn answer(cwd: &Path, config: &[String]) -> Option<Self> {
        Self::ask(cwd, config).or_else(|| Self::ask(cwd, config))
    }

    fn ask(cwd: &Path, config: &[String]) -> Option<Self> {
        let own = tempfile::Builder::new().prefix("fno-ask-").tempdir().ok()?;
        let inner = own.path().join("in");
        std::fs::create_dir(&inner).ok()?;
        let mut argv = vec![
            "/usr/bin/env".to_string(),
            format!("TMPDIR={}", inner.display()),
        ];
        let mode = r#"sandbox_mode="workspace-write""#;
        argv.extend(["codex", "sandbox", "-c", mode].map(String::from));
        argv.extend(config.iter().cloned());
        argv.push("--".into());
        let inner = inner.to_string_lossy();
        let script = ["/bin/bash", "-c", ASK, "ask", &inner];
        let (_, report, _) =
            crate::sandbox_probe::run_bounded(&argv, &script, true, cwd, ASK_LIMIT);
        let has = |wanted: &str| report.lines().any(|line| line == wanted);
        has("asked").then(|| Self {
            tmpdir: has("open tmpdir"),
            network: has("open network"),
        })
    }

    /// What a saved thread in `cwd` keeps of what its last turn `had`. The
    /// config can close a temp folder since then. The network was typed on the
    /// first launch, and codex does not know it here. `None` when codex gives
    /// no answer: the thread then does not load, and keeps what it had for the
    /// next try.
    pub(crate) fn saved(cwd: &Path, had: Self) -> Option<Self> {
        let now = Self::answer(cwd, &[])?;
        Some(Self {
            tmpdir: had.tmpdir && now.tmpdir,
            network: had.network,
        })
    }

    /// What the last turn of a saved thread had, from its `workspaceWrite`
    /// policy.
    pub(crate) fn recorded(policy: Option<&Value>) -> Self {
        let is = |key: &str, wanted: bool| {
            let flag = policy.and_then(|policy| policy.get(key));
            flag.and_then(Value::as_bool) == Some(wanted)
        };
        // The profile names the temp folder by its path.
        let roots = policy.and_then(|policy| policy.pointer("/writableRoots"));
        let roots = roots.and_then(Value::as_array).into_iter().flatten();
        let temp = shared_temp();
        let has_temp = roots
            .filter_map(Value::as_str)
            .any(|root| temp.as_deref() == Some(Path::new(root)));
        Self {
            tmpdir: is("excludeTmpdirEnvVar", false) || has_temp,
            network: is("networkAccess", true),
        }
    }
}

/// The folders where fno places worktrees: from the resolver, for this repo and
/// for each state root the worker has grants in.
pub(crate) fn worktree_homes(cwd: &Path) -> Vec<PathBuf> {
    let top = crate::paths::canonical_repo_root(cwd)
        .unwrap_or_else(|| crate::paths::worktree_repo_root(cwd));
    let mut bases = crate::worktree::policy::every_base(&top);
    for state in crate::spawn_seam::worker_state_roots(cwd) {
        bases.push(crate::paths_cli::default_worktrees_base(&state));
        bases.push(crate::paths_cli::legacy_worktrees_base(&state));
    }
    bases
        .iter()
        .map(|base| crate::paths::resolve_loose(base))
        .collect()
}

/// The worktrees git lists in the shared git dir, less those that are gone:
/// each entry of the profile costs every command time.
fn listed_worktrees(shared: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(shared.join("worktrees"));
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            // The pointer names the worktree's `.git` file, and git can write
            // it relative to this folder.
            let pointer = std::fs::read_to_string(entry.path().join("gitdir")).ok()?;
            let file = entry.path().join(pointer.trim());
            file.parent()?.canonicalize().ok()
        })
        .collect()
}

/// The codex config that applies in `cwd`, links followed. A worker that could
/// write it would set the limits of its own next load.
fn codex_config(cwd: &Path, top: &Path) -> Vec<PathBuf> {
    let real = crate::paths::resolve_loose;
    let cwd = real(cwd);
    let folders = cwd.ancestors().take_while(|dir| dir.starts_with(top));
    let mut config: Vec<PathBuf> = folders
        .map(|dir| dir.join(".codex"))
        .flat_map(|dir| [real(&dir), real(&dir.join("config.toml")), dir])
        .collect();
    let home = crate::codex_store::codex_home();
    config.extend(home.map(|home| real(&home.join("config.toml"))));
    // A folder that holds the worker itself stays as it is.
    config.retain(|path| !cwd.starts_with(path));
    config.sort();
    config.dedup_by(|path, before| path.starts_with(before));
    config
}

fn git_dirs(cwd: &Path) -> Option<GitDirs> {
    let roots = crate::provider::git_write_roots(cwd);
    let real = |dir: &String| std::fs::canonicalize(dir).unwrap_or_else(|_| PathBuf::from(dir));
    let shared = real(roots.first()?);
    let own = roots.get(1).map(real).unwrap_or_else(|| shared.clone());
    let homes = worktree_homes(cwd);
    let is_in_a_home = |dir: &Path| homes.iter().any(|home| dir.starts_with(home));
    let top = crate::paths::worktree_repo_root(cwd);
    let others = listed_worktrees(&shared)
        .into_iter()
        .filter(|dir| *dir != top && (dir.starts_with(&top) || !is_in_a_home(dir)))
        .collect();
    Some(GitDirs {
        config: codex_config(cwd, &top)
            .into_iter()
            // A workspace can hold fno's state, and no worker writes these.
            .chain(crate::spawn_seam::protected_in(cwd, &top))
            .collect(),
        top: is_in_a_home(&top).then_some(top),
        shared,
        own,
        homes,
        others,
    })
}

/// The profile for a worker in `cwd` that is granted `roots`. `None` outside a
/// repo, where the older setting stays.
pub(crate) fn definition(cwd: &Path, roots: &[String], open: Open) -> Option<Profile> {
    let git = git_dirs(cwd)?;
    let full = |root: &String| crate::paths::resolve_loose(&cwd.join(root));
    let roots: Vec<String> = roots
        .iter()
        .map(|root| full(root).to_string_lossy().into_owned())
        .collect();
    let roots = crate::spawn_seam::narrow_roots_at(cwd, &roots);
    let cwd = crate::paths::resolve_loose(cwd);
    let sockets = Sockets::at(&cwd);
    let mut profile = Profile::new(takes_own_temp(&cwd), |temp| {
        definition_for(&git, &cwd, &roots, open, temp, &sockets)
    })?;
    if profile.lists_sockets() {
        profile.ssh = Some(crate::codex_sockets::ssh_command(&cwd));
    }
    Some(profile)
}

/// The roots of a saved thread's profile: what a worker in `cwd` is granted
/// today, as far as the thread's row already had it. `typed` are the folders a
/// person added to the spawn.
pub(crate) fn saved_roots(cwd: &Path, recorded: &[String], typed: &[String]) -> Vec<String> {
    let today = crate::provider::codex_writable_roots_for(cwd, recorded.is_empty());
    common_roots(&today, recorded, typed)
}

/// The folders that both sides grant. A folder one side names inside a folder
/// of the other is common, and nothing wider is.
fn common_roots(today: &[String], recorded: &[String], typed: &[String]) -> Vec<String> {
    let real = |root: &String| crate::paths::resolve_loose(Path::new(root));
    let is_within = |root: &String, side: &[String]| {
        let root = real(root);
        side.iter().any(|outer| root.starts_with(real(outer)))
    };
    let kept = today.iter().filter(|&root| is_within(root, recorded));
    let own = recorded
        .iter()
        .filter(|&root| is_within(root, today) || is_within(root, typed));
    let mut out: Vec<String> = Vec::new();
    for root in kept.chain(own) {
        if !out.contains(root) {
            out.push(root.clone());
        }
    }
    out
}

fn definition_for(
    git: &GitDirs,
    cwd: &Path,
    roots: &[String],
    open: Open,
    temp: Option<&Path>,
    sockets: &Sockets,
) -> Value {
    let mut files = Map::from_iter([(":root".to_string(), json!("read"))]);
    // By its path: `:tmpdir` would follow the environment of the codex server.
    if let Some(shared) = shared_temp().filter(|_| open.tmpdir) {
        files.insert(shared.to_string_lossy().into_owned(), json!("write"));
    }
    for dir in git.homes.iter().chain(&git.others) {
        files.insert(dir.to_string_lossy().into_owned(), json!("read"));
    }
    for root in roots {
        let real = crate::paths::resolve_loose(Path::new(root));
        // A grant inside a git dir, or on a folder of worktrees, is this
        // function's to give, never a caller's.
        if real.starts_with(&git.shared) || real.starts_with(&git.own) || git.homes.contains(&real)
        {
            continue;
        }
        files.insert(real.to_string_lossy().into_owned(), json!("write"));
    }
    let mut set = |dir: &Path, name: &str, access: &str| {
        let path = if name.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(name)
        };
        files.insert(path.to_string_lossy().into_owned(), json!(access));
    };
    // A worker below the top writes the whole worktree only when a grant
    // reaches it.
    let is_granted = |top: &&PathBuf| roots.iter().any(|root| top.starts_with(root));
    let workspace: &Path = git
        .top
        .as_ref()
        .filter(is_granted)
        .map_or(cwd, |top| top.as_path());
    if git.top.is_some() {
        set(workspace, "", "write");
        set(workspace, ".git", "read");
    }
    if git.own != git.shared && mounts() {
        // git makes its lock files beside what they guard, and a file that is
        // not there cannot be mounted.
        set(&git.shared, "", "write");
        OWN_READ_ONLY
            .iter()
            .for_each(|name| set(&git.shared, name, "read"));
    } else if git.own != git.shared {
        set(&git.shared, "", "read");
        SHARED_WRITABLE
            .iter()
            .for_each(|name| set(&git.shared, name, "write"));
        SHARED_READ_ONLY
            .iter()
            .for_each(|name| set(&git.shared, name, "read"));
    }
    set(&git.own, "", "write");
    OWN_READ_ONLY
        .iter()
        .for_each(|name| set(&git.own, name, "read"));
    for path in &git.config {
        files.insert(path.to_string_lossy().into_owned(), json!("read"));
    }
    if let Some((own, all)) = temp.and_then(|own| Some((own, own.parent()?))) {
        files.insert(all.to_string_lossy().into_owned(), json!("read"));
        files.insert(own.to_string_lossy().into_owned(), json!("write"));
    }
    files.insert(
        ":workspace_roots".into(),
        json!({".": "write", ".git": "read"}),
    );
    let own: Vec<&Path> = std::iter::once(workspace).chain(temp).collect();
    let list = if mounts() {
        crate::codex_hidden::hide(&mut files, sockets, &own);
        json!({"enabled": true})
    } else {
        sockets.fence(&mut files, &own)
    };
    // Without network codex closes every socket by itself.
    let network = if open.network {
        list
    } else {
        json!({"enabled": false})
    };
    json!({"filesystem": files, "network": network})
}

/// Put the profile on a `thread/start` or `thread/resume` frame. It goes on
/// last, so a request that carries its own config cannot replace it.
pub(crate) fn fence_params(params: &mut Value, profile: &Profile) {
    let Some(params) = params.as_object_mut() else {
        return;
    };
    params.remove("sandbox");
    params.insert("permissions".into(), json!(profile.name));
    let config = params.entry("config").or_insert_with(|| json!({}));
    if let Some(config) = config.as_object_mut() {
        config.retain(|key, _| !is_sandbox_key(key));
        add_profile(config, profile);
    }
}

/// The config a resume of a saved thread needs. codex refuses to load a thread
/// whose profile has no definition, and takes one under a new name. Only for a
/// thread that has the profile: any other thread would load under it too.
/// codex saves no environment, so that goes along.
pub(crate) fn resume_config(profile: &Profile) -> Map<String, Value> {
    let mut config = Map::new();
    add_profile(&mut config, profile);
    config
}

/// codex builds a loaded thread's config again from this map alone, on each
/// change of its config file. A table without the selection fails there, and
/// then every turn of the thread fails.
fn add_profile(config: &mut Map<String, Value>, profile: &Profile) {
    config.insert("default_permissions".to_string(), json!(profile.name));
    let table = json!({profile.name.as_str(): profile.table});
    config.insert("permissions".to_string(), table);
    if profile.lists_sockets() {
        // As below, a `features` table that is there takes it itself.
        let switch = crate::codex_sockets::SWITCH;
        match config.get_mut("features").and_then(Value::as_object_mut) {
            Some(features) => {
                features.insert("network_proxy".into(), json!({"enabled": true}));
            }
            None => {
                config.insert(format!("{switch}.enabled"), json!(true));
            }
        }
    }
    let set = format!("{SHELL_ENV}.set");
    for (name, value) in profile.env() {
        // codex applies a table and a dotted key for the same table in no
        // fixed order, so a table that is there takes the names itself.
        let table = if config.get(&set).is_some_and(Value::is_object) {
            config.get_mut(&set)
        } else {
            config
                .get_mut(SHELL_ENV)
                .and_then(Value::as_object_mut)
                .map(|policy| policy.entry("set").or_insert_with(|| json!({})))
        };
        match table.and_then(Value::as_object_mut) {
            Some(table) => table.insert(name.to_string(), json!(value)),
            None => config.insert(format!("{set}.{name}"), json!(value)),
        };
    }
}

/// The command that loads a saved thread on the shared server before a pane
/// resumes it there. codex takes no profile on a remote resume, and a server
/// that dropped the thread refuses one without a definition. The command does
/// nothing for a thread without the profile, so no codex runs here to ask its
/// version: the mux composes a pane on its core loop.
pub(crate) fn load_command(argv: &[String]) -> Option<Vec<String>> {
    if !cfg!(target_os = "macos") || cfg!(test) {
        return None;
    }
    let thread = remote_resume_thread(argv)?;
    let agent = crate::agent_binary::resolve();
    let mut load = vec![agent.to_string_lossy().into_owned()];
    load.extend(["sandbox-probe", "--load-thread", thread].map(String::from));
    Some(load)
}

fn remote_resume_thread(argv: &[String]) -> Option<&str> {
    let codex = argv.iter().any(|token| token == "codex");
    let remote = argv.iter().any(|token| token == "--remote");
    let at = argv.iter().position(|token| token == "resume")?;
    (codex && remote)
        .then(|| argv.get(at + 1))
        .flatten()
        .map(String::as_str)
}

/// Whether a start or resume reply names the profile as the active one. The name
/// is enough: a worker cannot write the config that could define it otherwise.
pub(crate) fn reply_is_fenced(raw: &str) -> bool {
    active_profile(raw).is_some_and(|profile| profile.is_ours())
}

fn active_profile(raw: &str) -> Option<Named> {
    #[derive(serde::Deserialize)]
    struct Reply {
        result: Active,
    }
    #[derive(serde::Deserialize)]
    struct Active {
        #[serde(rename = "activePermissionProfile")]
        profile: Option<Named>,
    }
    serde_json::from_str::<Reply>(raw)
        .ok()
        .and_then(|reply| reply.result.profile)
}

/// Whether `frame` tells that thread `thread_id` no longer has the profile, or
/// that the server no longer holds the thread as it was.
pub(crate) fn profile_ended(frame: &Value, thread_id: &str) -> bool {
    use serde::Deserialize;
    let text = |at: &str| frame.pointer(at).and_then(Value::as_str);
    if text("/params/threadId") != Some(thread_id) {
        return false;
    }
    match text("/method") {
        Some("thread/archived" | "thread/closed") => true,
        Some("thread/settings/updated") => {
            let active = frame.pointer("/params/threadSettings/activePermissionProfile");
            let named = active.and_then(|active| Named::deserialize(active).ok());
            !named.is_some_and(|named| named.is_ours())
        }
        _ => false,
    }
}

/// What `turn_policy_source` in a worker's row says once the worker had the
/// profile. It stays when the profile is taken off: fno then sends no turn.
pub(crate) const IN_ROW: &str = "profile";

/// A profile as codex names it, in a reply and in a rollout.
#[derive(serde::Deserialize)]
pub(crate) struct Named {
    id: String,
}

impl Named {
    pub(crate) fn is_ours(&self) -> bool {
        // A thread of the first builds has the bare name.
        let rest = self.id.strip_prefix(PREFIX);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    }
}

fn is_sandbox_key(key: &str) -> bool {
    if key.starts_with(crate::codex_sockets::SWITCH) {
        return true;
    }
    let head = key.split('.').next().unwrap_or(key);
    matches!(
        head,
        "permissions" | "default_permissions" | "sandbox_mode" | TABLE
    )
}

/// The `-c` tokens that carry the profile on an argv lane.
pub(crate) fn argv_tokens(profile: &Profile) -> Vec<String> {
    let env = profile.env().into_iter();
    let env = env.map(|(name, value)| format!("{SHELL_ENV}.set.{name}={}", json!(value)));
    let env = env.flat_map(|setting| ["-c".to_string(), setting]);
    profile.settings().into_iter().chain(env).collect()
}

pub(crate) fn definition_token(profile: &Profile) -> String {
    format!(
        "permissions.{}={}",
        profile.name,
        toml_inline(&profile.table)
    )
}

/// `value` as one inline TOML value. JSON strings are valid basic strings.
pub(crate) fn toml_inline(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let pairs: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{}={}", json!(key), toml_inline(value)))
                .collect();
            format!("{{{}}}", pairs.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(toml_inline).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

/// Move a finished codex argv from the older sandbox setting to the profile.
/// The `--add-dir` grants become profile entries. Any other posture keeps its
/// argv, and so does a machine or folder the profile does not serve, which
/// prints a line. A worker in fno's own container keeps its argv too: the
/// container is the boundary, and the relay turns codex's sandbox off there.
pub(crate) fn fence_argv(argv: Vec<String>, cwd: &Path) -> Vec<String> {
    if crate::sandbox_launch::armed() {
        return argv;
    }
    fence_argv_with(argv, |typed| {
        let profile = definition_or_note(cwd, &typed, Reader::Headless)?;
        for note in repo_notes(cwd) {
            eprintln!("sandbox-probe: {note}");
        }
        Some(profile)
    })
}

fn definition_or_note(cwd: &Path, typed: &Typed, reader: Reader) -> Option<Profile> {
    let answer = supported()
        .then(|| Open::answer(cwd, &typed.config))
        .flatten();
    let definition = supported()
        .then(|| definition(cwd, &typed.roots, answer.unwrap_or_default()))
        .flatten()
        .filter(|profile| !mounts() || profile.check(typed, cwd) == Kept::Yes);
    if definition.is_none() {
        let note = older_setting_note(cwd, reader);
        let note = note.unwrap_or_else(|| no_profile_note(cwd, reader));
        eprintln!("sandbox-probe: {note}");
    } else if answer.is_none() {
        eprintln!("sandbox-probe: {NO_ANSWER}");
    }
    definition
}

/// [`fence_argv`] for a pane. A pane attaches to the shared server, whose
/// argv takes no `--add-dir`, so the grants come from the folder itself.
pub(crate) fn fence_pane_argv(argv: Vec<String>, cwd: &Path) -> Vec<String> {
    // The spawn client printed the line for an older codex already.
    if !supported() {
        return argv;
    }
    fence_argv_with(argv, |mut typed| {
        if server_is_older() {
            return None;
        }
        typed.roots = crate::provider::codex_writable_roots(cwd);
        definition_or_note(cwd, &typed, Reader::Pane)
    })
}

/// Whether a worker that starts with `argv` runs under the profile.
pub(crate) fn argv_is_fenced(argv: &[String]) -> bool {
    let definition = format!("permissions.{PREFIX}");
    argv.iter().any(|token| token.starts_with(&definition))
}

/// Ask codex whether the finished `argv` keeps the socket list, before anything
/// starts with it. The text of a refusal. Without an answer the worker starts,
/// and a line says so.
pub(crate) fn refusal(argv: &[String], cwd: &Path) -> Option<String> {
    if !argv_is_fenced(argv) {
        return None;
    }
    let mut settings = Vec::new();
    let mut name = None;
    let mut tokens = argv.iter().take_while(|token| *token != "--");
    while let Some(token) = tokens.next() {
        let (flag, inline) = split_flag(token);
        if !matches!(
            flag,
            "-c" | "--config" | "--profile" | "-p" | "--enable" | "--disable"
        ) {
            continue;
        }
        let value = inline.or_else(|| tokens.next().cloned())?;
        if let Some(own) = value.strip_prefix("default_permissions=") {
            name = Some(own.trim_matches('"').to_string());
        }
        settings.extend([flag.to_string(), value]);
    }
    match crate::codex_sockets::check(&name?, &settings, cwd) {
        Kept::Yes => None,
        Kept::No(why) => Some(why),
        Kept::Unknown => {
            eprintln!(
                "sandbox-probe: codex did not say in time whether it closes local sockets to this \
                 worker; it starts without that check"
            );
            None
        }
    }
}

/// Whether the shared server is too old for the profile, which prints a line.
/// Such a server ignores the profile, and the pane does not show that.
fn server_is_older() -> bool {
    let Some(server) = crate::codex_inject::server_version() else {
        return false;
    };
    let is_older = !version_supported(Some(&server));
    if is_older {
        eprintln!(
            "sandbox-probe: the codex server runs {server}: this pane worker uses the older \
             sandbox setting, which lets it change repository settings; restart the server with \
             codex {MIN_VERSION} or later"
        );
    }
    is_older
}

/// A token as its flag and the value attached to it: `--sandbox=x`, `-sx` and
/// `-s=x` are one spelling each of the same setting.
fn split_flag(token: &str) -> (&str, Option<String>) {
    if token.starts_with("--") {
        return match token.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (token, None),
        };
    }
    for flag in ["-s", "-c", "-p"] {
        if let Some(value) = token.strip_prefix(flag).filter(|value| !value.is_empty()) {
            let value = value.strip_prefix('=').unwrap_or(value);
            return (flag, Some(value.to_string()));
        }
    }
    (token, None)
}

fn fence_argv_with(
    argv: Vec<String>,
    define: impl FnOnce(Typed) -> Option<Profile>,
) -> Vec<String> {
    let fence = argv
        .iter()
        .position(|token| token == "--")
        .unwrap_or(argv.len());
    let (flags, prompt) = argv.split_at(fence);
    let mut kept = Vec::with_capacity(flags.len());
    let mut typed = Typed::default();
    // codex reads the flag before the config key, whatever their order.
    let mut flag_mode: Option<String> = None;
    let mut config_mode: Option<String> = None;
    let mut flags = flags.iter();
    while let Some(token) = flags.next() {
        let (flag, inline) = split_flag(token);
        match flag {
            "--dangerously-bypass-approvals-and-sandbox" | "--yolo" | "--full-auto" => return argv,
            "--sandbox" | "-s" | "--add-dir" | "-c" | "--config" => {}
            // These bring settings of their own.
            "--profile" | "-p" | "--enable" | "--disable" => {}
            _ => {
                kept.push(token.clone());
                continue;
            }
        }
        let Some(value) = inline.or_else(|| flags.next().cloned()) else {
            return argv;
        };
        match flag {
            // codex refuses the flag twice, so that argv goes to it unchanged.
            "--sandbox" | "-s" if flag_mode.is_some() => return argv,
            "--sandbox" | "-s" => flag_mode = Some(value),
            "--add-dir" => typed.roots.push(value),
            // fno sets this feature itself.
            "--enable" | "--disable" if value == "network_proxy" => {}
            "--profile" | "-p" | "--enable" | "--disable" => {
                let pair = [flag.to_string(), value];
                typed.config.extend(pair.clone());
                kept.extend(pair);
            }
            _ => {
                let (key, setting) = value.split_once('=').unwrap_or((value.as_str(), ""));
                let setting = setting.trim().trim_matches(['"', '\'']);
                match key.trim() {
                    "sandbox_mode" => config_mode = Some(setting.to_string()),
                    key => {
                        typed.add(key, value.clone());
                        if !is_sandbox_key(key) {
                            kept.extend(["-c".to_string(), value]);
                        }
                    }
                }
            }
        }
    }
    let bounded = flag_mode.or(config_mode).as_deref() == Some("workspace-write");
    let Some(definition) = bounded.then(|| define(typed.finish())).flatten() else {
        return argv;
    };
    kept.extend(argv_tokens(&definition));
    kept.extend(prompt.iter().cloned());
    kept
}

#[cfg(test)]
#[path = "codex_profile_tests.rs"]
mod tests;
