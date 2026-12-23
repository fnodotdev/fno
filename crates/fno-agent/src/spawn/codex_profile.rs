//! The permission profile of a bounded codex worker, and the one place that
//! builds it. Every bounded lane carries it: thread start and resume, exec,
//! exec resume, pane, pane relaunch and the spawn probe.
//!
//! The worker commits, fetches and pushes. The repository's settings stay
//! read-only, and so does every part of a shared git dir that those three do
//! not need. The folder that holds every other worktree is read-only too.
//!
//! No rule here is a wildcard. codex takes one only to deny, and a denied name
//! also blocks a rename of every folder that could hold it, so npm and cargo
//! fail in the workspace.
//!
//! A turn that carries a `sandboxPolicy` replaces the profile, so a bounded
//! turn on a fenced thread sends none.

use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub(crate) const PROFILE: &str = "fno-bounded";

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
/// stops half way through the checkout or the merge.
const GIT_SETTINGS: [(&str, &str); 5] = [
    ("GIT_CONFIG_COUNT", "2"),
    ("GIT_CONFIG_KEY_0", "branch.autoSetupMerge"),
    ("GIT_CONFIG_VALUE_0", "false"),
    ("GIT_CONFIG_KEY_1", "rerere.enabled"),
    ("GIT_CONFIG_VALUE_1", "false"),
];

/// The codex config table that sets a worker's environment.
const SHELL_ENV: &str = "shell_environment_policy";

/// The exceptions inside [`SHARED_WRITABLE`].
const SHARED_READ_ONLY: &[&str] = &["refs/replace", "objects/info/alternates"];

/// Whether this machine's codex takes the profile. macOS only: the Linux
/// sandbox mounts each writable path, and a lock file that does not exist yet
/// has nothing to mount.
#[cfg(not(test))]
pub(crate) fn supported() -> bool {
    cfg!(target_os = "macos")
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
    older_setting_note(cwd)
}

/// The line a spawn in `cwd` and the doctor print when the older setting stays
/// in use there.
pub(crate) fn older_setting_note(cwd: &Path) -> Option<String> {
    if supported() {
        return git_dirs(cwd).is_none().then(|| no_profile_note(cwd));
    }
    Some(if cfg!(target_os = "macos") {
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

/// The line for a folder that gets no profile on a machine that has it.
fn no_profile_note(cwd: &Path) -> String {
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
    lost.into_iter().map(String::from).collect()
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
    /// The folder the worker writes, when it is in one of `homes`.
    workspace: Option<PathBuf>,
}

/// What a worker asks of its sandbox, in the fields of codex's older table. A
/// person can still set that table in the codex config or type it on a spawn.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Asked {
    pub(crate) writable_roots: Vec<String>,
    network_access: Option<bool>,
    exclude_tmpdir_env_var: bool,
    exclude_slash_tmp: bool,
}

impl Asked {
    pub(crate) fn roots(writable_roots: Vec<String>) -> Self {
        Self {
            writable_roots,
            ..Self::default()
        }
    }

    /// The table in `text`, which is a codex config or one typed setting.
    fn read(text: &str) -> Self {
        #[derive(serde::Deserialize)]
        struct Config {
            #[serde(default)]
            sandbox_workspace_write: Asked,
        }
        toml::from_str::<Config>(text)
            .map(|config| config.sandbox_workspace_write)
            .unwrap_or_default()
    }

    fn in_file(path: &Path) -> Self {
        Self::read(&std::fs::read_to_string(path).unwrap_or_default())
    }

    /// What a thread's config map asks for. The thread lane needs its network,
    /// so the map does not turn it off.
    pub(crate) fn in_map(config: Option<&Map<String, Value>>) -> Self {
        let mut asked = Self::default();
        for (key, value) in config.into_iter().flatten() {
            asked.add(Self::read(&format!("{key}={}", toml_inline(value))));
        }
        asked.network_access = None;
        asked
    }

    fn add(&mut self, later: Self) {
        self.writable_roots.extend(later.writable_roots);
        self.network_access = later.network_access.or(self.network_access);
        self.exclude_tmpdir_env_var |= later.exclude_tmpdir_env_var;
        self.exclude_slash_tmp |= later.exclude_slash_tmp;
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

fn git_dirs(cwd: &Path) -> Option<GitDirs> {
    let roots = crate::provider::git_write_roots(cwd);
    let real = |dir: &String| std::fs::canonicalize(dir).unwrap_or_else(|_| PathBuf::from(dir));
    let shared = real(roots.first()?);
    let own = roots.get(1).map(real).unwrap_or_else(|| shared.clone());
    let homes = worktree_homes(cwd);
    let is_in_a_home = |dir: &Path| homes.iter().any(|home| dir.starts_with(home));
    let top = crate::paths::worktree_repo_root(cwd);
    // A worker below the top of its worktree writes the whole worktree only
    // where its state grants reach.
    let is_granted = crate::spawn_seam::worker_state_roots(cwd)
        .iter()
        .any(|state| top.starts_with(crate::paths::resolve_loose(state)));
    let workspace = if is_granted {
        top.clone()
    } else {
        crate::paths::resolve_loose(cwd)
    };
    let others = listed_worktrees(&shared)
        .into_iter()
        .filter(|dir| *dir != top && (dir.starts_with(&top) || !is_in_a_home(dir)))
        .collect();
    Some(GitDirs {
        workspace: is_in_a_home(&top).then_some(workspace),
        shared,
        own,
        homes,
        others,
    })
}

/// The profile for a worker in `cwd`. `None` outside a repo, where the older
/// setting stays. What a person set in the codex config counts too: codex
/// itself reads none of that table under a profile.
pub(crate) fn definition(cwd: &Path, mut asked: Asked) -> Option<Value> {
    let git = git_dirs(cwd)?;
    let home = crate::codex_converge::codex_home();
    let mut set = Asked::in_file(&home.join("config.toml"));
    let named = |dir: &Path, roots: &[String]| -> Vec<String> {
        let full = roots
            .iter()
            .map(|root| crate::paths::resolve_loose(&dir.join(root)));
        full.map(|root| root.to_string_lossy().into_owned())
            .collect()
    };
    asked.writable_roots = named(cwd, &asked.writable_roots);
    set.writable_roots = named(&home, &set.writable_roots);
    // The machine's network setting never held for a worker.
    set.network_access = None;
    // A file in the repo can only take away.
    let mut project = Asked::in_file(&cwd.join(".codex/config.toml"));
    project.writable_roots.clear();
    project.network_access = None;
    asked.add(set);
    asked.add(project);
    asked.writable_roots = crate::spawn_seam::narrow_roots_at(cwd, &asked.writable_roots);
    Some(definition_for(&git, &asked))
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

fn definition_for(git: &GitDirs, asked: &Asked) -> Value {
    let mut files = Map::from_iter([(":root".to_string(), json!("read"))]);
    for (path, is_excluded) in [
        (":tmpdir", asked.exclude_tmpdir_env_var),
        (":slash_tmp", asked.exclude_slash_tmp),
    ] {
        if !is_excluded {
            files.insert(path.into(), json!("write"));
        }
    }
    for dir in git.homes.iter().chain(&git.others) {
        files.insert(dir.to_string_lossy().into_owned(), json!("read"));
    }
    for root in &asked.writable_roots {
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
    if let Some(workspace) = &git.workspace {
        set(workspace, "", "write");
        set(workspace, ".git", "read");
    }
    if git.own != git.shared {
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
    files.insert(
        ":workspace_roots".into(),
        json!({".": "write", ".git": "read"}),
    );
    let network = asked.network_access.unwrap_or(true);
    json!({"filesystem": files, "network": {"enabled": network}})
}

/// Put the profile on a `thread/start` or `thread/resume` frame. It goes on
/// last, so a request that carries its own config cannot replace it.
pub(crate) fn fence_params(params: &mut Value, definition: &Value) {
    let Some(params) = params.as_object_mut() else {
        return;
    };
    params.remove("sandbox");
    params.insert("permissions".into(), json!(PROFILE));
    let config = params.entry("config").or_insert_with(|| json!({}));
    if let Some(config) = config.as_object_mut() {
        config.retain(|key, _| !is_sandbox_key(key));
        add_profile(config, definition);
    }
}

/// The config a resume of a saved thread needs. codex restores the thread's
/// own profile by name and refuses the resume when the name has no
/// definition. Only for a thread that has the profile: codex refuses to load
/// any other thread with it. codex saves no environment, so that goes along.
pub(crate) fn resume_config(definition: &Value) -> Map<String, Value> {
    let mut config = Map::new();
    add_profile(&mut config, definition);
    config
}

fn add_profile(config: &mut Map<String, Value>, definition: &Value) {
    config.insert("permissions".to_string(), json!({PROFILE: definition}));
    let set = format!("{SHELL_ENV}.set");
    for (name, value) in GIT_SETTINGS {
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

/// Whether a start or resume reply names the profile as the active one.
pub(crate) fn reply_is_fenced(raw: &str) -> bool {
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
        .is_some_and(|profile| profile.is_ours())
}

/// A profile as codex names it, in a reply and in a rollout's turn context.
#[derive(serde::Deserialize)]
pub(crate) struct Named {
    id: String,
}

impl Named {
    pub(crate) fn is_ours(&self) -> bool {
        self.id == PROFILE
    }
}

fn is_sandbox_key(key: &str) -> bool {
    let head = key.split('.').next().unwrap_or(key);
    matches!(
        head,
        "permissions" | "default_permissions" | "sandbox_mode" | "sandbox_workspace_write"
    )
}

/// The `-c` tokens that carry the profile on an argv lane.
pub(crate) fn argv_tokens(definition: &Value) -> Vec<String> {
    let env = GIT_SETTINGS.map(|(name, value)| format!("{SHELL_ENV}.set.{name}={}", json!(value)));
    [
        format!("default_permissions={}", json!(PROFILE)),
        definition_token(definition),
    ]
    .into_iter()
    .chain(env)
    .flat_map(|setting| ["-c".to_string(), setting])
    .collect()
}

pub(crate) fn definition_token(definition: &Value) -> String {
    format!("permissions.{PROFILE}={}", toml_inline(definition))
}

/// `value` as one inline TOML value. JSON strings are valid basic strings.
fn toml_inline(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let pairs: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{}={}", json!(key), toml_inline(value)))
                .collect();
            format!("{{{}}}", pairs.join(","))
        }
        other => other.to_string(),
    }
}

/// Move a finished codex argv from the older sandbox setting to the profile.
/// The `--add-dir` grants become profile entries. Any other posture keeps its
/// argv, and so does a machine or folder the profile does not serve, which
/// prints a line.
pub(crate) fn fence_argv(argv: Vec<String>, cwd: &Path) -> Vec<String> {
    fence_argv_with(argv, |asked| definition_or_note(cwd, asked))
}

fn definition_or_note(cwd: &Path, asked: Asked) -> Option<Value> {
    let definition = supported().then(|| definition(cwd, asked)).flatten();
    if definition.is_none() {
        let note = older_setting_note(cwd).unwrap_or_else(|| no_profile_note(cwd));
        eprintln!("sandbox-probe: {note}");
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
    fence_argv_with(argv, |mut asked| {
        asked.writable_roots = crate::provider::codex_writable_roots(cwd);
        definition_or_note(cwd, asked)
    })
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
    for flag in ["-s", "-c"] {
        if let Some(value) = token.strip_prefix(flag).filter(|value| !value.is_empty()) {
            let value = value.strip_prefix('=').unwrap_or(value);
            return (flag, Some(value.to_string()));
        }
    }
    (token, None)
}

fn fence_argv_with(argv: Vec<String>, define: impl FnOnce(Asked) -> Option<Value>) -> Vec<String> {
    let fence = argv
        .iter()
        .position(|token| token == "--")
        .unwrap_or(argv.len());
    let (flags, prompt) = argv.split_at(fence);
    let mut kept = Vec::with_capacity(flags.len());
    let mut asked = Asked::default();
    // codex reads the flag before the config key, whatever their order.
    let mut flag_mode: Option<String> = None;
    let mut config_mode: Option<String> = None;
    let mut flags = flags.iter();
    while let Some(token) = flags.next() {
        let (flag, inline) = split_flag(token);
        match flag {
            "--dangerously-bypass-approvals-and-sandbox" | "--yolo" | "--full-auto" => return argv,
            "--sandbox" | "-s" | "--add-dir" | "-c" | "--config" => {}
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
            "--add-dir" => asked.writable_roots.push(value),
            _ => {
                let (key, setting) = value.split_once('=').unwrap_or((value.as_str(), ""));
                let setting = setting.trim().trim_matches(['"', '\'']);
                match key.trim() {
                    "sandbox_mode" => config_mode = Some(setting.to_string()),
                    key if is_sandbox_key(key) => asked.add(Asked::read(&value)),
                    _ => kept.extend(["-c".to_string(), value]),
                }
            }
        }
    }
    let bounded = flag_mode.or(config_mode).as_deref() == Some("workspace-write");
    let Some(definition) = bounded.then(|| define(asked)).flatten() else {
        return argv;
    };
    kept.extend(argv_tokens(&definition));
    kept.extend(prompt.iter().cloned());
    kept
}

#[cfg(test)]
#[path = "codex_profile_tests.rs"]
mod tests;
