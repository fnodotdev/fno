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
];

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
        return git_dirs(cwd).is_none().then(|| {
            format!(
                "{} is not in a git repo: a bounded codex worker started there uses the older \
                 sandbox setting, which lets it change the settings of repositories below that \
                 folder",
                cwd.display()
            )
        });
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

/// What a worker loses in a repo with submodules, one line for the spawn.
pub(crate) fn submodule_note(cwd: &Path) -> Option<String> {
    cwd.join(".gitmodules").is_file().then(|| {
        "this repo has submodules: a bounded codex worker cannot commit inside one".to_string()
    })
}

/// The git dirs of a checkout, links followed, and the folders that hold the
/// other worktrees.
struct GitDirs {
    shared: PathBuf,
    own: PathBuf,
    worktree_homes: Vec<PathBuf>,
}

fn git_dirs(cwd: &Path) -> Option<GitDirs> {
    let roots = crate::provider::git_write_roots(cwd);
    let real = |dir: &String| std::fs::canonicalize(dir).unwrap_or_else(|_| PathBuf::from(dir));
    let shared = real(roots.first()?);
    let own = roots.get(1).map(real).unwrap_or_else(|| shared.clone());
    Some(GitDirs {
        shared,
        own,
        worktree_homes: crate::spawn_seam::worktree_homes(cwd),
    })
}

/// The profile for a worker in `cwd` that is granted `roots`. `None` outside a
/// repo, where the older setting stays.
pub(crate) fn definition(cwd: &Path, roots: &[String]) -> Option<Value> {
    Some(definition_for(&git_dirs(cwd)?, roots))
}

fn definition_for(git: &GitDirs, roots: &[String]) -> Value {
    let mut files = Map::new();
    for (path, access) in [
        (":root", "read"),
        (":tmpdir", "write"),
        (":slash_tmp", "write"),
    ] {
        files.insert(path.into(), json!(access));
    }
    for root in roots {
        let real = std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
        // A grant inside a git dir is this function's to give, never a caller's.
        if !real.is_absolute() || real.starts_with(&git.shared) || real.starts_with(&git.own) {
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
    // The worker's own worktree is a deeper entry, so it stays writable.
    git.worktree_homes
        .iter()
        .for_each(|home| set(home, "", "read"));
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
    json!({"filesystem": files, "network": {"enabled": true}})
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
        config.extend(resume_config(definition));
    }
}

/// The config a resume of a saved thread needs. codex restores the thread's
/// own profile by name and refuses the resume when the name has no
/// definition. Only for a thread that has the profile: codex refuses to load
/// any other thread with it.
pub(crate) fn resume_config(definition: &Value) -> Map<String, Value> {
    Map::from_iter([("permissions".to_string(), json!({PROFILE: definition}))])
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
    vec![
        "-c".into(),
        format!("default_permissions={}", json!(PROFILE)),
        "-c".into(),
        definition_token(definition),
    ]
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
/// The `--add-dir` grants become profile entries. Any other posture, and any
/// machine or folder the profile does not serve, keeps its argv.
pub(crate) fn fence_argv(argv: Vec<String>, cwd: &Path) -> Vec<String> {
    if !supported() {
        return argv;
    }
    fence_argv_with(argv, |roots| definition(cwd, roots))
}

/// [`fence_argv`] for a pane. A pane attaches to the shared server, whose
/// argv takes no `--add-dir`, so the grants come from the folder itself.
pub(crate) fn fence_pane_argv(argv: Vec<String>, cwd: &Path) -> Vec<String> {
    if !supported() {
        return argv;
    }
    let granted = crate::provider::codex_writable_roots(cwd);
    fence_argv_with(argv, |_| definition(cwd, &granted))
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

fn fence_argv_with(
    argv: Vec<String>,
    define: impl FnOnce(&[String]) -> Option<Value>,
) -> Vec<String> {
    let fence = argv
        .iter()
        .position(|token| token == "--")
        .unwrap_or(argv.len());
    let (flags, prompt) = argv.split_at(fence);
    let mut kept = Vec::with_capacity(flags.len());
    let mut roots = Vec::new();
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
            "--add-dir" => roots.push(value),
            _ => {
                let (key, setting) = value.split_once('=').unwrap_or((value.as_str(), ""));
                let setting = setting.trim().trim_matches(['"', '\'']);
                match key.trim() {
                    "sandbox_mode" => config_mode = Some(setting.to_string()),
                    "sandbox_workspace_write.writable_roots" => {
                        let listed = value.split_once('=').map_or("", |(_, list)| list);
                        roots.extend(
                            serde_json::from_str::<Vec<String>>(listed).unwrap_or_default(),
                        );
                    }
                    key if is_sandbox_key(key) => {}
                    _ => kept.extend(["-c".to_string(), value]),
                }
            }
        }
    }
    let bounded = flag_mode.or(config_mode).as_deref() == Some("workspace-write");
    let Some(definition) = bounded.then(|| define(&roots)).flatten() else {
        return argv;
    };
    kept.extend(argv_tokens(&definition));
    kept.extend(prompt.iter().cloned());
    kept
}

#[cfg(test)]
#[path = "codex_profile_tests.rs"]
mod tests;
