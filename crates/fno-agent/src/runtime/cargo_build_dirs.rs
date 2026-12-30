//! Which cargo build-base hash dirs may go, for BOTH bases whatever the
//! caller's env. Cargo writes intermediates at `<base>/<h2>/<hash>` under
//! `build.build-dir`; the tracked `.cargo/config.toml` template names
//! `{cargo-cache-home}/build/{workspace-path-hash}`, so any cargo run without
//! `CARGO_BUILD_BUILD_DIR` lands in `~/.cargo/build` and every env-dependent
//! resolver only ever saw the base its own env named. This module answers
//! env-independently: it resolves every workspace manifest both ways and
//! classifies each tagged hash dir through four lanes (fresh, orphan, age,
//! cap), guarded by an exclusive `flock` on each profile's `CARGO_LOCKS`
//! before any delete. Over the cap the lane reaps owned rows least recently
//! used first, fresh rows included, down to a short `CAP_MIN_QUIET_SECS`
//! floor it never crosses; a live cargo holding that lock keeps a row, and
//! so does a row whose tree a currently running cargo process's cwd falls
//! under - the lock alone misses the gap between two test binaries in one
//! `cargo test` run, where nothing is locked or open yet the run still needs
//! the dir. Rows are matched by `CACHEDIR.TAG`, base, and member fingerprint
//! - never by name.
//!
//! Surfaced as the `cargo_build_dirs` lane of `fno doctor reclaim`, the
//! `fno-agent reclaim cargo-build-dirs` / `remove-for` subcommands, and the
//! in-process `remove_for` the merge reaper calls.
use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

/// A build quieter than this is live: it keeps a row out of the orphan and
/// age lanes and orders the cap lane (quieter sorts last), but never vetoes
/// a cap reap.
const FRESH_SECS: u64 = 6 * 3600;
/// An owned build quiet for 3 days is reaped by the age lane.
const AGE_SECS: u64 = crate::state_layout::LEGACY_DRAIN_AGE_SECS;
/// The cap lane's own floor, far short of `FRESH_SECS` so a busy fleet's rows
/// still clear it: a row touched within this window never goes under cap
/// pressure, live-cargo detection or not. A held `.cargo-lock` and a live
/// process's cwd are the precise signals; this is the backstop for when
/// neither fires - `lsof` absent, an odd process name - a lock gap must
/// never read as idle.
const CAP_MIN_QUIET_SECS: u64 = 15 * 60;
/// The cap lane never defends more than this, and no more than half the free
/// space (whichever is smaller) - the same shape as the bash sweep's
/// `min(--cap-bytes, free-share-pct% of free)`.
pub(crate) const CAP_CEILING_BYTES: u64 = 24 * 1024 * 1024 * 1024;
const CAP_FREE_SHARE_PCT: u64 = 50;

const CACHEDIR_TAG: &str = "CACHEDIR.TAG";

/// The files a building cargo locks in a profile dir. cargo 1.100 split the
/// first one: the build dir holds the second, the target dir the third.
pub const CARGO_LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

// --- base resolution ---------------------------------------------------------

fn build_state_root(root: &Path) -> PathBuf {
    std::env::var_os("FNO_RECLAIM_STATE_ROOT")
        .map(PathBuf::from)
        .or_else(|| crate::agents_config::state_dir(root))
        .unwrap_or_else(|| home().unwrap_or_else(|| PathBuf::from("/.fno")))
}

/// The fno build base: `FNO_CARGO_TARGETS_BASE`, else
/// `paths.cargo_targets_base`, else `cache/cargo-build` under the state root.
/// Same precedence as `fno config build-dir`; the `FNO_RECLAIM_STATE_ROOT`
/// seam keeps the reclaim tests pointing at sandboxes.
pub fn fno_build_base(root: &Path) -> PathBuf {
    if let Some(raw) = std::env::var_os("FNO_CARGO_TARGETS_BASE") {
        return expand_home(&PathBuf::from(raw));
    }
    if let Some(raw) = crate::agents_config::config_lookup(root, &["paths", "cargo_targets_base"])
        .and_then(|v| v.as_str().map(str::to_string))
    {
        return expand_home(&PathBuf::from(raw));
    }
    // The root's cache folder, the one `fno config build-dir` answers: the
    // machine cache home for the default root, `<root>/cache` for any other.
    // The daemon's class pass moves the legacy `cache/cargo-build` copy
    // across; `managed_bases` drains a legacy spelling that survives a
    // conflict park or an older daemon.
    crate::state_layout::cache_dir(&build_state_root(root)).join("cargo-build")
}

/// The CARGO_BUILD_BUILD_DIR value: `<fno base>/{workspace-path-hash}`.
pub fn build_dir_env_value(root: &Path) -> String {
    format!("{}/{{workspace-path-hash}}", fno_build_base(root).display())
}

/// `root` is a fleet-cargo checkout: its `.cargo/config.toml` names the
/// checkout's own rustc wrapper and that wrapper file is present. Only such
/// a cwd earns the fleet fill; a foreign repo's cargo must keep its own
/// build-dir defaults, or a fleet pane spawned there inherits the fno base
/// and puts foreign intermediates under ~/.fno where the reclaim lanes
/// sweep them. The plugin-source predicate of the same shape answers a
/// different question and stays private in hook::test_run_guard.
pub fn is_fleet_cargo_checkout(root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(".cargo/config.toml")) else {
        return false;
    };
    text.contains("cargo-rustc-wrapper.sh")
        && root.join("scripts/lib/cargo-rustc-wrapper.sh").is_file()
}

/// Set CARGO_BUILD_BUILD_DIR when the process has none and `root` is a
/// footnote checkout. A preset wins. Env mutation: call only while the
/// process is single-threaded.
pub fn fill_build_dir_env(root: &Path) {
    if !is_fleet_cargo_checkout(root) {
        return;
    }
    if std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none() {
        std::env::set_var("CARGO_BUILD_BUILD_DIR", build_dir_env_value(root));
    }
}

/// The fleet sccache cache: `<fno build base>/sccache`. Same precedence as the
/// build-dir base, so one reclaim lane owns the whole base.
pub fn sccache_dir(root: &Path) -> PathBuf {
    fno_build_base(root).join("sccache")
}

/// sccache on PATH. A machine without it keeps every current behavior; the
/// wrapper's own `command -v sccache` probe is the other gate.
pub fn sccache_bin() -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("sccache"))
        .find(|c| c.is_file())
}

/// Set SCCACHE_DIR when the process has none and sccache is installed. A
/// preset wins. SCCACHE_IDLE_TIMEOUT gets the same never-stop default the
/// rustc wrapper exports: a server that exits on idle mid-build falls compiles
/// back to local rustc under fleet load. Only a footnote-checkout cwd earns
/// the fill, for the same reason as the build-dir fill. Env mutation: call
/// only while the process is single-threaded.
pub fn fill_sccache_env(root: &Path) {
    if !is_fleet_cargo_checkout(root) {
        return;
    }
    if sccache_bin().is_none() {
        return;
    }
    if std::env::var_os("SCCACHE_DIR").is_none() {
        std::env::set_var("SCCACHE_DIR", sccache_dir(root));
    }
    if std::env::var_os("SCCACHE_IDLE_TIMEOUT").is_none() {
        std::env::set_var("SCCACHE_IDLE_TIMEOUT", "0");
    }
}

/// The keeper lane's env posture for the pane it is about to host. A
/// footnote-checkout pane keeps the fleet fill (both fills above); a foreign
/// pane gets a scrub instead of a skipped fill: the worker inherits the
/// daemon's env, where the fill already ran, and preset-wins would otherwise
/// pass the fno base down to a repo whose cargo must keep its own target
/// dir. SCCACHE_IDLE_TIMEOUT stays put: a behavior default, not a path under
/// ~/.fno, and the wrapper re-exports it. Env mutation: call only while the
/// process is single-threaded.
pub fn fill_pane_env(root: &Path) {
    if is_fleet_cargo_checkout(root) {
        fill_build_dir_env(root);
        fill_sccache_env(root);
    } else {
        std::env::remove_var("CARGO_BUILD_BUILD_DIR");
        std::env::remove_var("SCCACHE_DIR");
    }
}

// No daemon starts the sccache server: the wrapper's own client does. A
// server keeps the configuration of the process that starts it, and a later
// client cannot change it. The wrapper exports the fleet cache dir, the cap
// and the idle timeout right before its client runs, so the first opted-in
// compile starts a server with exactly that. A daemon start inherited
// whatever environment the daemon had, and on 2026-11-24 the machine-wide
// server came up on sccache's defaults: the default cache dir and a 10 GiB
// cap. The opt-in gate lives in the wrapper for the same reason.

/// The live sccache server's pid in a process table the caller already read,
/// by the forms the server itself takes: the renamed title `(sccache)` or
/// `sccache --start-server`. The client form (`sccache <rustc-path> ...`)
/// never matches. The daemonized server runs argument-free, so its census row
/// is a bare executable path (or the `pbi_comm` fallback `sccache`); a client
/// row always names its compiler, so whitespace never matches.
pub fn sccache_row_pid(rows: &[crate::census::ProcRow]) -> Option<u32> {
    rows.iter()
        .find(|row| {
            let command = row.command.trim();
            command == "(sccache)"
                || command.ends_with("sccache --start-server")
                || (command.rsplit('/').next() == Some("sccache")
                    && !command.contains(char::is_whitespace))
        })
        .map(|row| row.pid)
}

/// A client this old, still waiting on a server that has no compile running,
/// is stuck: a live compile always shows as a child of the server, so a server
/// answering `--show-stats` with clients parked and no child ran nothing for
/// them. Measured 2026-10-08: clients sat at 0 percent CPU for 5h30m.
pub const SCCACHE_WEDGE_CLIENT_SECS: u64 = 600;

/// What the watchdog found: the wedged server and how many clients wait on it.
#[derive(Debug, PartialEq, Eq)]
pub struct SccacheWedge {
    pub server_pid: u32,
    pub stuck_clients: usize,
    pub oldest_client_secs: u64,
}

fn is_sccache_client(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    first.rsplit('/').next() == Some("sccache")
        && words.next().is_some_and(|arg| !arg.starts_with("--"))
}

/// A live server with clients parked past `min_client_secs` and no child of
/// its own. Process-table only, so the tick spends no extra process walk and
/// never asks a wedged server a question it cannot answer.
pub fn sccache_wedge(
    rows: &[crate::census::ProcRow],
    min_client_secs: u64,
) -> Option<SccacheWedge> {
    let server_pid = sccache_row_pid(rows)?;
    if rows.iter().any(|row| row.ppid == server_pid) {
        return None;
    }
    // A client older than the server asked an earlier server: after a restart
    // the stragglers must not read as stuck on the new one.
    let server_age = rows.iter().find(|row| row.pid == server_pid)?.elapsed_s;
    let stuck: Vec<u64> = rows
        .iter()
        .filter(|row| {
            is_sccache_client(&row.command)
                && row.elapsed_s >= min_client_secs
                && row.elapsed_s < server_age
        })
        .map(|row| row.elapsed_s)
        .collect();
    let oldest_client_secs = stuck.iter().copied().max()?;
    Some(SccacheWedge {
        server_pid,
        stuck_clients: stuck.len(),
        oldest_client_secs,
    })
}

/// Stop the wedged server. The next client starts a fresh one. `--stop-server`
/// answers through the server, so it gets ten seconds and then the pid gets
/// SIGKILL. Runs off the tick on its own thread: the wait must not hold the arm.
pub fn restart_wedged_sccache(server_pid: u32) {
    let Some(bin) = sccache_bin() else {
        return;
    };
    std::thread::spawn(crate::runtime::arm_pass::inherit_work(move || {
        let stopped = std::process::Command::new(&bin)
            .arg("--stop-server")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
            .and_then(|mut child| {
                crate::runtime::arm_pass::note_launch();
                for _ in 0..100 {
                    match child.try_wait() {
                        Ok(Some(status)) => return Some(status.success()),
                        Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                        Err(_) => break,
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                None
            });
        if stopped != Some(true) {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &server_pid.to_string()])
                .status()
                .inspect(|_| crate::runtime::arm_pass::note_launch());
        }
    }));
}

pub(crate) fn expand_home(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~") {
        if let Some(home) = home() {
            return home.join(rest);
        }
    }
    path.to_path_buf()
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Cargo wherever it lives. The daemon's PATH carries no cargo, so the PATH
/// scan alone would strand every merge reap: `$CARGO_HOME/bin/cargo` and the
/// bare `~/.cargo/bin/cargo` installs are probed after it.
pub(crate) fn cargo_bin() -> Option<PathBuf> {
    if let Some(c) = std::env::var_os("CARGO") {
        if !c.is_empty() {
            return Some(PathBuf::from(c));
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let c = dir.join("cargo");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    for base in [
        std::env::var_os("CARGO_HOME").map(PathBuf::from),
        home().map(|h| h.join(".cargo")),
    ] {
        if let Some(base) = base {
            let c = base.join("bin").join("cargo");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let c = dir.join("cargo");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

/// Cargo's build and in-checkout target directories plus package names for one
/// manifest, with
/// `CARGO_BUILD_BUILD_DIR` forced to `<base>/{workspace-path-hash}` (`Some`)
/// or removed (`None`) for the call, so both bases answer from the same env.
/// `Err` carries the manifest path: the receipt names what could not answer.
pub(crate) struct Resolved {
    build_dir: PathBuf,
    target_dir: Option<PathBuf>,
    names: Vec<String>,
    manifests: Vec<PathBuf>,
}

pub(crate) fn resolve(manifest: &Path, fno_base: Option<&Path>) -> Result<Resolved, String> {
    let bin = cargo_bin().ok_or_else(|| manifest.display().to_string())?;
    let mut cmd = Command::new(bin);
    cmd.arg("metadata")
        .args(["--format-version", "1", "--no-deps", "--manifest-path"])
        .arg(manifest);
    match fno_base {
        Some(base) => {
            cmd.env(
                "CARGO_BUILD_BUILD_DIR",
                format!("{}/{{workspace-path-hash}}", base.display()),
            );
        }
        None => {
            cmd.env_remove("CARGO_BUILD_BUILD_DIR");
        }
    }
    let out = cmd
        .output_bounded(LOCAL_SECS)
        .map_err(|_| manifest.display().to_string())?;
    if !out.status.success() {
        return Err(manifest.display().to_string());
    }
    let value: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| manifest.display().to_string())?;
    let build_dir = PathBuf::from(
        value
            .get("build_directory")
            .and_then(Value::as_str)
            .ok_or_else(|| manifest.display().to_string())?,
    );
    let target_dir = value
        .get("target_directory")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let packages = value.get("packages").and_then(Value::as_array);
    let each = |field: &str| -> Vec<String> {
        packages
            .into_iter()
            .flatten()
            .filter_map(|p| p.get(field).and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    Ok(Resolved {
        build_dir,
        target_dir,
        names: each("name"),
        manifests: each("manifest_path")
            .into_iter()
            .map(PathBuf::from)
            .collect(),
    })
}

// --- tree resolution ---------------------------------------------------------

/// This repo's registered trees, canonical root first when git cannot answer
/// (a fixture repo in tests, a checkout mid-teardown).
fn registered_trees(root: &Path) -> Vec<PathBuf> {
    listed_trees(root).unwrap_or_else(|| vec![root.to_path_buf()])
}

/// The trees that git lists for `root`. `None` when it lists none.
fn listed_trees(root: &Path) -> Option<Vec<PathBuf>> {
    let out = fno_proto::git::git_at(root)
        .args(["worktree", "list", "--porcelain"])
        .output_bounded(LOCAL_SECS);
    let trees: Vec<PathBuf> = match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .map(PathBuf::from)
            .collect(),
        _ => Vec::new(),
    };
    (!trees.is_empty()).then_some(trees)
}

/// The root `Cargo.toml` (a single-crate or root-workspace repo) plus every
/// `crates/*/Cargo.toml` member.
pub(crate) fn workspace_manifests(tree: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let root_manifest = tree.join("Cargo.toml");
    if root_manifest.is_file() {
        found.push(root_manifest);
    }
    if let Ok(entries) = std::fs::read_dir(tree.join("crates")) {
        for entry in entries.flatten() {
            let manifest = entry.path().join("Cargo.toml");
            if manifest.is_file() {
                found.push(manifest);
            }
        }
    }
    found.sort();
    found
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TreeAnswer {
    pub(crate) dirs: Vec<PathBuf>,
    pub(crate) names: BTreeSet<String>,
    /// The manifest of every package cargo named, path dependencies included.
    pub(crate) manifests: Vec<PathBuf>,
}

/// Both resolutions of every workspace manifest of one tree. A manifest that
/// cannot answer fails the tree: the sweep then disables only the orphan lane
/// (a blind orphan reap is the one mistake this lane cannot undo).
pub(crate) fn answer_tree(tree: &Path, fno_base: &Path) -> Result<TreeAnswer, String> {
    let mut dirs = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut manifests = BTreeSet::new();
    for manifest in workspace_manifests(tree) {
        for base in [Some(fno_base), None] {
            let resolved = resolve(&manifest, base)?;
            dirs.insert(resolved.build_dir);
            names.extend(resolved.names);
            manifests.extend(resolved.manifests);
        }
    }
    Ok(TreeAnswer {
        dirs: dirs.into_iter().collect(),
        names,
        manifests: manifests.into_iter().collect(),
    })
}

/// Read-only form: every build dir this tree's manifests resolve to, both
/// ways. Used at tree-removal time, where the manifests can still answer.
pub(crate) fn list_for(tree: &Path) -> Result<Vec<PathBuf>, String> {
    let fno_base = fno_build_base(&repo_root_for(tree));
    Ok(answer_tree(tree, &fno_base)?.dirs)
}

fn tracked_files(tree: &Path, dir: &Path) -> bool {
    // dir arrives canonicalized; macOS reports temp dirs as /var/... while
    // canonicalize yields /private/var/..., so strip against the same form.
    let Ok(relative) = dir.strip_prefix(phys(tree)) else {
        return true;
    };
    let Ok(output) = fno_proto::git::git_in(tree)
        .args(["ls-files", "-z", "--"])
        .arg(relative)
        .output_bounded(LOCAL_SECS)
    else {
        return true;
    };
    !output.status.success() || !output.stdout.is_empty()
}

/// Cargo's identity answer for a member's target directory, filtered before
/// any removal: it must live below that member, carry Cargo's cache marker,
/// and contain no tracked file. A manifest that cannot answer refuses the
/// whole tree; an unsafe answer simply is not a reclaim candidate.
fn tree_target_dirs(tree: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = BTreeSet::new();
    for manifest in workspace_manifests(tree) {
        let resolved = resolve(&manifest, None)?;
        let Some(target) = resolved.target_dir else {
            continue;
        };
        let target = phys(&target);
        let Some(member) = manifest.parent().map(phys) else {
            continue;
        };
        if !target.starts_with(&member)
            || !target.join(CACHEDIR_TAG).is_file()
            || tracked_files(tree, &target)
        {
            continue;
        }
        dirs.insert(target);
    }
    Ok(dirs.into_iter().collect())
}

fn repo_root_for(tree: &Path) -> PathBuf {
    crate::paths::canonical_repo_root(tree).unwrap_or_else(|| tree.to_path_buf())
}

// --- bases -------------------------------------------------------------------

/// The bases a sweep may delete under. The fno base always; the fallback base
/// (where env-unset cargo runs land) only when the env-free resolution of the
/// canonical checkout's first manifest has the hash-dir shape, sits outside
/// every registered tree, and is none of `/`, `$HOME`, or the fno base.
pub(crate) fn managed_bases(root: &Path, trees: &[PathBuf]) -> Vec<PathBuf> {
    let fno_base = fno_build_base(root);
    let mut bases = vec![fno_base.clone()];
    let override_base = std::env::var_os("FNO_CARGO_TARGETS_BASE").is_some()
        || crate::agents_config::config_lookup(root, &["paths", "cargo_targets_base"])
            .and_then(|v| v.as_str().map(str::to_string))
            .is_some();
    if !override_base {
        let legacy = build_state_root(root).join("cargo-build");
        let safe = std::fs::symlink_metadata(&legacy).is_ok_and(|metadata| metadata.is_dir())
            && legacy != fno_base
            && legacy
                .components()
                .filter(|c| !matches!(c, std::path::Component::RootDir))
                .count()
                >= 3
            && home().is_none_or(|home| phys(&legacy) != phys(&home))
            && !trees
                .iter()
                .any(|tree| phys(&legacy).starts_with(phys(tree)));
        if safe {
            bases.push(legacy.clone());
        }
        // The cache-spelled legacy base: where the default sat between the
        // state-root fold and the class-home move. Same
        // guards; a class pass that already moved it answers absent.
        let cache_spelled = build_state_root(root).join("cache/cargo-build");
        let cache_safe = std::fs::symlink_metadata(&cache_spelled)
            .is_ok_and(|metadata| metadata.is_dir())
            && cache_spelled != fno_base
            && cache_spelled != legacy
            && cache_spelled
                .components()
                .filter(|c| !matches!(c, std::path::Component::RootDir))
                .count()
                >= 3
            && home().is_none_or(|home| phys(&cache_spelled) != phys(&home))
            && !trees
                .iter()
                .any(|tree| phys(&cache_spelled).starts_with(phys(tree)));
        if cache_safe {
            bases.push(cache_spelled);
        }
    }
    let retained = bases.len();
    let reject = |bases: &mut Vec<PathBuf>| {
        bases.truncate(retained);
        bases.to_vec()
    };
    let Some(manifest) = workspace_manifests(root).into_iter().next() else {
        return bases;
    };
    let Ok(resolved) = resolve(&manifest, None) else {
        return reject(&mut bases);
    };
    let dir = resolved.build_dir;
    let Some(base) = dir.parent().and_then(Path::parent) else {
        return reject(&mut bases);
    };
    if !hash_dir_shape(&dir) {
        return reject(&mut bases);
    }
    if base == Path::new("/")
        || base
            .components()
            .filter(|c| !matches!(c, std::path::Component::RootDir))
            .count()
            < 3
    {
        return reject(&mut bases);
    }
    if let Some(home) = home() {
        if base == home {
            return reject(&mut bases);
        }
    }
    if base == fno_base || bases.iter().any(|managed| phys(managed) == phys(&base)) {
        return reject(&mut bases);
    }
    if trees.iter().any(|tree| phys(base).starts_with(phys(tree))) {
        return reject(&mut bases);
    }
    bases.push(base.to_path_buf());
    bases
}

fn carry_legacy_spotlight_marker(new_base: &Path, legacy_base: &Path) {
    let source = legacy_base.join(".metadata_never_index");
    let target = new_base.join(".metadata_never_index");
    if !std::fs::symlink_metadata(&source).is_ok_and(|meta| meta.is_file())
        || std::fs::symlink_metadata(&target).is_ok()
    {
        return;
    }
    if let Ok(metadata) = std::fs::symlink_metadata(new_base) {
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            eprintln!(
                "cargo-build-dirs: cannot copy Spotlight marker into non-directory {}",
                new_base.display()
            );
            return;
        }
    } else if let Err(error) = std::fs::create_dir_all(new_base) {
        eprintln!(
            "cargo-build-dirs: cannot create {} for the Spotlight marker: {error}",
            new_base.display()
        );
        return;
    }
    if let Err(error) = std::fs::copy(&source, &target) {
        std::fs::remove_file(&target).ok();
        eprintln!(
            "cargo-build-dirs: cannot copy the legacy Spotlight marker to {}: {error}",
            target.display()
        );
    }
}

/// `<2-hex shard>/<hex hash>`: the shape the build-dir template produces.
fn hash_dir_shape(dir: &Path) -> bool {
    fn hex(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
    }
    let Some(hash) = dir.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some(shard) = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    shard.len() == 2 && hex(shard) && hex(hash)
}

fn phys(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn under_any(path: &Path, bases: &[PathBuf]) -> bool {
    let p = phys(path);
    bases.iter().any(|b| p.starts_with(phys(b)))
}

// --- rows --------------------------------------------------------------------

/// Newest mtime within two levels of `dir` (the hash dir, each profile child,
/// each grandchild), and in cargo 1.100's `<profile>/build/<package>/<hash>/*`:
/// a rebuild there touches nothing above it. mtime tracks birth AND use, so
/// any build activity reads fresh.
fn quiet_of(dir: &Path, now: SystemTime) -> Duration {
    fn newest(dir: &Path, depth: u32, acc: &mut SystemTime) {
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return;
        };
        if let Ok(m) = meta.modified() {
            if m > *acc {
                *acc = m;
            }
        }
        if depth == 0 {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                newest(&entry.path(), depth - 1, acc);
            }
        }
    }
    let mut acc = SystemTime::UNIX_EPOCH;
    newest(dir, 2, &mut acc);
    for profile in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        newest(&profile.path().join("build"), 3, &mut acc);
    }
    now.duration_since(acc).unwrap_or(Duration::ZERO)
}

/// Tagged hash dirs at `<base>/<shard>/<hash>` (never followed, never
/// name-matched), plus the shard dirs already empty.
fn inventory(base: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut rows = Vec::new();
    let mut empty_shards = Vec::new();
    let Ok(shards) = std::fs::read_dir(base) else {
        return (rows, empty_shards);
    };
    for shard in shards.flatten() {
        let shard_path = shard.path();
        // The build-dir template's shards are 2-hex. Anything else under the
        // base (the fleet sccache cache) is not this lane's business, however
        // much its internals may look like tagged cache dirs.
        let is_shard = shard_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_shard {
            continue;
        }
        if !std::fs::symlink_metadata(&shard_path)
            .map(|m| m.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(hashes) = std::fs::read_dir(&shard_path) else {
            empty_shards.push(shard_path);
            continue;
        };
        let mut entries = 0usize;
        for hash in hashes.flatten() {
            entries += 1;
            let path = hash.path();
            let tagged = std::fs::symlink_metadata(&path)
                .map(|m| m.is_dir())
                .unwrap_or(false)
                && path.join(CACHEDIR_TAG).is_file();
            if tagged {
                rows.push(path);
            }
        }
        if entries == 0 {
            empty_shards.push(shard_path);
        }
    }
    rows.sort();
    (rows, empty_shards)
}

/// Does the dir carry a fingerprint of a package this repo's workspaces build?
/// cargo 1.100 keeps it at `<profile>/build/<package>/<hash>/fingerprint`, an
/// older one at `<profile>/.fingerprint/<package>-<hash>`.
fn has_membership(dir: &Path, names: &BTreeSet<String>) -> bool {
    if names.is_empty() {
        return false;
    }
    let Ok(profiles) = std::fs::read_dir(dir) else {
        return false;
    };
    for profile in profiles.flatten() {
        let build = profile.path().join("build");
        let units = |name: &String| std::fs::read_dir(build.join(name)).into_iter().flatten();
        let printed = |unit: std::fs::DirEntry| unit.path().join("fingerprint").is_dir();
        if names.iter().any(|name| units(name).flatten().any(printed)) {
            return true;
        }
        let Ok(fps) = std::fs::read_dir(profile.path().join(".fingerprint")) else {
            continue;
        };
        for fp in fps.flatten() {
            if let Some(name) = fp.file_name().to_str().and_then(|f| {
                f.rsplit_once('-').map(|(stem, hex)| {
                    let _ = hex;
                    stem.to_string()
                })
            }) {
                if names.contains(&name) {
                    return true;
                }
            }
        }
    }
    false
}

/// The live-build test, shared by `guard_remove` and the cap lane's dry-run
/// probe: `flock(LOCK_EX | LOCK_NB)` on every profile's `CARGO_LOCKS`. Any
/// held lock returns `Err("build-in-progress")`; otherwise the open lock
/// files come back, and the locks last while they live.
fn take_locks(dir: &Path) -> Result<Vec<std::fs::File>, &'static str> {
    let mut locks = Vec::new();
    if let Ok(profiles) = std::fs::read_dir(dir) {
        for profile in profiles.flatten() {
            let open = |name: &str| std::fs::File::open(profile.path().join(name)).ok();
            locks.extend(CARGO_LOCKS.into_iter().filter_map(open));
        }
    }
    for lock in &locks {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err("build-in-progress");
        }
    }
    Ok(locks)
}

/// Last gate before a delete. `recheck_quiet` (the orphan and age lanes:
/// classification and deletion are separate walks, and a row touched in
/// between is being written) refuses rows quiet under the fresh window; the
/// cap lane and the tree-removal path (`remove_for`) skip it - there the
/// flock alone is the build-in-progress test. Lock fds stay open until the
/// removal returns so the guard cannot be released underneath it.
fn guard_remove(dir: &Path, now: SystemTime, recheck_quiet: bool) -> Result<(), &'static str> {
    if recheck_quiet && quiet_of(dir, now) < Duration::from_secs(FRESH_SECS) {
        return Err("build-in-progress");
    }
    let _locks = take_locks(dir)?;
    std::fs::remove_dir_all(dir).map_err(|_| "delete-failed")
}

fn remove_empty_shard(dir: &Path) -> bool {
    if let Some(shard) = dir.parent() {
        return std::fs::remove_dir(shard).is_ok();
    }
    false
}

/// Every currently running process matching `command`'s cwd. A command
/// filter never walks the whole machine: one `ps -Ao pid=,comm=` pass names
/// the candidate pids and `lsof -a -p` reads only those, so the common "no
/// matching process" case costs no `lsof` at all - a whole-machine
/// `lsof -a -d cwd` sweep per lane under load fed the very load the
/// footprint lanes measure. `lsof -c` compares at most the first nine
/// characters of the process name, so the ps pass keeps the same prefix rule
/// over the command's basename and the two selectors cannot drift. A missing
/// filter reads all process cwds for the merge-tree guard - go through
/// [`live_cwds_cached`] so a pass judging many trees sweeps once, not per
/// tree.
///
/// `FNO_TEST_LIVE_CARGO_CWDS` (colon-separated paths) substitutes for the
/// real read in tests: a process whose kernel-reported name is genuinely
/// `cargo` can't be spawned to order (the name comes from the executed
/// file's own path, not argv0 or a script's shebang target), so the seam is
/// what lets a test drive the tree-to-shard mapping below deterministically.
///
/// `Err` only when the read itself could not be run (a missing `ps` or
/// `lsof` binary): a normal "no matching process right now" read is
/// `Ok(vec![])`, never an error.
pub(crate) fn live_cwds(command: Option<&str>) -> Result<Vec<PathBuf>, ()> {
    if command.is_some() {
        if let Ok(raw) = std::env::var("FNO_TEST_LIVE_CARGO_CWDS") {
            return Ok(raw
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect());
        }
    }
    match command {
        Some(command) => {
            let pids = matching_command_pids(command)?;
            if pids.is_empty() {
                return Ok(Vec::new());
            }
            let list = pids
                .iter()
                .map(|pid| pid.to_string())
                .collect::<Vec<_>>()
                .join(",");
            read_lsof_cwds(|cmd| {
                cmd.args(["-a", "-p", &list, "-d", "cwd"]);
            })
        }
        None => read_lsof_cwds(|cmd| {
            cmd.args(["-a", "-d", "cwd"]);
        }),
    }
}

fn read_lsof_cwds(configure: impl FnOnce(&mut Command)) -> Result<Vec<PathBuf>, ()> {
    let mut cmd = Command::new("lsof");
    cmd.args(["-w", "-nP"]);
    configure(&mut cmd);
    cmd.arg("-Fn");
    let Ok(output) = cmd.output_bounded(LOCAL_SECS) else {
        return Err(());
    };
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .map(PathBuf::from)
        .collect())
}

/// Pids whose `ps` command name starts with `command` - the same prefix rule
/// `lsof -c` applies. `Err` when `ps` itself could not be run.
fn matching_command_pids(command: &str) -> Result<Vec<u32>, ()> {
    let output = Command::new("ps")
        .args(["-Ao", "pid=,comm="])
        .output_bounded(LOCAL_SECS)
        .map_err(|_| ())?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, comm) = line.trim_start().split_once(' ')?;
            let name = comm.trim_start().rsplit('/').next()?;
            if name.starts_with(command) {
                pid.parse().ok()
            } else {
                None
            }
        })
        .collect())
}

/// How long [`live_cwds_cached`] serves one machine-wide read.
const CWD_CACHE_TTL: Duration = Duration::from_secs(30);
static CWD_CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<PathBuf>)>> =
    std::sync::Mutex::new(None);

/// The merge-tree guard's whole-process cwd map, cached process-wide for
/// [`CWD_CACHE_TTL`]: one sweep per window serves every tree the pass judges
/// instead of one whole-machine `lsof` per tree. A process that
/// enters a tree inside the window reads as absent for at most the TTL -
/// far inside the reap's grace window and its claim/lock gates, which hold
/// the tree on their own. `Err` when the underlying read could not run.
pub(crate) fn live_cwds_cached() -> Result<Vec<PathBuf>, ()> {
    let Ok(mut guard) = CWD_CACHE.lock() else {
        return Err(());
    };
    if let Some((at, cwds)) = guard.as_ref() {
        if at.elapsed() < CWD_CACHE_TTL {
            return Ok(cwds.clone());
        }
    }
    let cwds = live_cwds(None)?;
    *guard = Some((std::time::Instant::now(), cwds.clone()));
    Ok(cwds)
}

/// Every hash dir a live cargo command might still need, plus whether the
/// read can be trusted. `cargo test` drops its `.cargo-lock` once compiling
/// ends, so the flock reads free for the whole run phase - the gap between
/// one test binary exiting and the next one starting has no lock and no open
/// file under the dir the cap lane is about to judge. The live process's cwd
/// is the only signal left: whichever registered tree it falls under has a
/// cargo command in flight, so every dir that tree's manifests resolve to
/// stays off the cap lane's table. A cwd can sit under more than one
/// registered tree - a worktree nested inside its own checkout - so the
/// LONGEST matching tree owns it, never the first one
/// `git worktree list` happens to print (that would always be the main
/// checkout). `Err` when `lsof` failed to run or a live cwd's own tree
/// cannot answer its manifests: either way the returned set may be missing
/// entries, so the caller must fail closed rather than trust an empty one.
fn live_shards(trees: &[PathBuf], fno_base: &Path) -> Result<BTreeSet<PathBuf>, ()> {
    let phys_trees: Vec<PathBuf> = trees.iter().map(|t| phys(t)).collect();
    let mut shards = BTreeSet::new();
    for cwd in live_cwds(Some("cargo"))? {
        let cwd = phys(&cwd);
        let Some(tree) = owning_tree(&cwd, &phys_trees) else {
            continue;
        };
        let answer = answer_tree(tree, fno_base).map_err(|_| ())?;
        shards.extend(answer.dirs.iter().map(|d| phys(d)));
    }
    Ok(shards)
}

/// The registered tree (already phys) that `path` falls under: the LONGEST
/// match wins, so a worktree nested inside its own checkout owns its own
/// rows, never the outer checkout `git worktree list` happens to print
/// first. Callers phys their tree list once, never per element.
fn owning_tree<'a>(path: &Path, phys_trees: &'a [PathBuf]) -> Option<&'a PathBuf> {
    let p = phys(path);
    phys_trees
        .iter()
        .filter(|t| p.starts_with(*t))
        .max_by_key(|t| t.as_os_str().len())
}

// --- free space --------------------------------------------------------------

fn free_bytes(path: &Path) -> Option<u64> {
    if let Some(v) = std::env::var_os("FNO_CARGO_FREE_BYTES") {
        return v.to_str().and_then(|s| s.parse().ok());
    }
    let out = Command::new("df")
        .arg("-k")
        .arg(path)
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let row = stdout.lines().nth(1)?;
    let kib: u64 = row.split_whitespace().nth(3)?.parse().ok()?;
    Some(kib * 1024)
}

fn effective_cap_bytes(root: &Path) -> u64 {
    match free_bytes(root) {
        Some(free) => CAP_CEILING_BYTES
            .min(free * CAP_FREE_SHARE_PCT / 100)
            .max(1),
        None => CAP_CEILING_BYTES,
    }
}

// --- the sweep ---------------------------------------------------------------

/// One run's reading: the counters behind the `cargo-build-dirs` summary line.
#[derive(Debug, Default)]
pub struct SweepReport {
    pub bases: usize,
    pub rows: usize,
    pub trees_resolved: usize,
    pub orphans: usize,
    pub reaped: usize,
    pub reclaimed_bytes: u64,
    /// Bytes this run reclaimed (`apply`) or would reclaim (dry run).
    pub projected_bytes: u64,
    /// Bytes left at the end; `None` when a size was not read.
    pub after_bytes: Option<u64>,
    pub effective_cap_bytes: u64,
    /// Bytes read across both bases before any lane ran; `None` when the walk
    /// budget stopped one of the reads, and the cap then has nothing to judge.
    pub before_bytes: Option<u64>,
    /// `before_bytes` started over the effective cap.
    pub cap_exceeded: bool,
    /// Why bytes are still over the cap at the end: kept reason -> row count.
    pub cap_held: BTreeMap<&'static str, usize>,
    /// `None` = the orphan lane ran; `Some(manifest)` = disabled, named.
    pub orphan_lane: Option<String>,
    /// Bytes this run would have removed, had they not been over its
    /// `cut_limit`. Nothing was removed; a person runs the first cut.
    pub waiting_bytes: u64,
    pub shards_removed: usize,
    /// The per-row lines, in print order, for the reclaim receipt's note.
    pub lines: Vec<String>,
}

struct Row {
    path: PathBuf,
    /// `None` = not read. It is never a size of 0.
    bytes: Option<u64>,
    quiet: Duration,
    under_fno: bool,
    membership: bool,
    /// The registered tree whose manifests resolve to this dir; `None` when
    /// no tree did (what the orphan lane acts on).
    owner: Option<PathBuf>,
    /// Why the owner tree is in use: `claim`, `session` or `holder-unread`.
    /// The age and cap lanes leave such a row, over the cap or not. While a
    /// tree did not answer, a row nobody owns reads `owner-unknown` and stays
    /// too: it can be that tree's.
    held: Option<&'static str>,
}

fn read_or_unread(bytes: Option<u64>) -> String {
    bytes.map_or("unread".to_string(), |n| n.to_string())
}

/// Who uses a tree. Production reads the registry and the claim store; a test
/// hands in its own.
pub(crate) struct Holding {
    registry: Option<Result<crate::state::Registry, ()>>,
    claimed: fn(&Path) -> bool,
}

impl Holding {
    fn read() -> Self {
        match crate::paths::AgentsHome::from_env_opt() {
            Some(home) => Self {
                registry: Some(crate::state::load_registry(&home.registry_json()).map_err(drop)),
                claimed: crate::worktree_reapable::claim_holds,
            },
            None => Self {
                registry: None,
                claimed: |_| false,
            },
        }
    }
}

/// How one sweep runs.
pub(crate) struct Pass<'a> {
    pub(crate) apply: bool,
    pub(crate) now: SystemTime,
    pub(crate) budget: Option<&'a crate::disk_report::WalkBudget>,
    /// The most one run may remove, `None` when a person asked for this lane by
    /// name. A cap that did not run for a while has a backlog nobody has looked
    /// at, so every other run stops at `CAP_CEILING_BYTES`. The ceiling, not the effective
    /// cap: that one shrinks on a full disk, where a cut is needed most.
    pub(crate) cut_limit: Option<u64>,
}

/// Registry rows whose cwd falls under one tree.
#[derive(Debug, Default)]
struct Holders {
    nodes: BTreeSet<String>,
    sessions: BTreeSet<String>,
}

/// Pure join: every registry entry's cwd picks its tree by `owning_tree`;
/// the entry's node (when set) lands in `nodes` and, unless the row is
/// terminal, its name lands in `sessions` - `session=` must mean a session
/// that may still be using the tree.
fn session_join(
    trees: &[PathBuf],
    registry: &crate::state::Registry,
) -> BTreeMap<PathBuf, Holders> {
    let phys_trees: Vec<PathBuf> = trees.iter().map(|t| phys(t)).collect();
    let mut join: BTreeMap<PathBuf, Holders> = BTreeMap::new();
    for entry in &registry.entries {
        let Some(tree) = owning_tree(Path::new(&entry.cwd), &phys_trees) else {
            continue;
        };
        let holders = join.entry(tree.clone()).or_default();
        if let Some(node) = &entry.node {
            holders.nodes.insert(node.clone());
        }
        if !matches!(
            entry.status,
            crate::AgentStatus::Failed
                | crate::AgentStatus::Exited
                | crate::AgentStatus::PermanentDead
        ) {
            holders.sessions.insert(entry.name.clone());
        }
    }
    join
}

/// The registry join a row line renders from. `Unread` when the registry
/// could not be read at all: `none` is what the orphan lane and a person
/// act on, so a read failure must never wear it.
enum HolderView<'a> {
    Read(&'a BTreeMap<PathBuf, Holders>),
    Unread,
}

fn joined_or_none(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "none".to_string()
    } else {
        set.iter().cloned().collect::<Vec<_>>().join(",")
    }
}

/// One row line, the single form every lane prints. `path=` stays last so a
/// reader that splits on `path=` keeps working.
fn row_line(command: &str, lane: &str, row: &Row, holders: &HolderView) -> String {
    let owner = match &row.owner {
        Some(tree) => tree.display().to_string(),
        None => "none".to_string(),
    };
    let (nodes, sessions) = match holders {
        HolderView::Read(join) => {
            let empty = Holders::default();
            let h = row
                .owner
                .as_ref()
                .and_then(|t| join.get(&phys(t)))
                .unwrap_or(&empty);
            (joined_or_none(&h.nodes), joined_or_none(&h.sessions))
        }
        HolderView::Unread => ("unread".to_string(), "unread".to_string()),
    };
    format!(
        "cargo-build-dir {command} lane={lane} bytes={} quiet_h={:.1} owner={owner} node={nodes} session={sessions} held={} path={}",
        read_or_unread(row.bytes),
        row.quiet.as_secs_f64() / 3600.0,
        row.held.unwrap_or("none"),
        row.path.display()
    )
}

/// Classify and (on `apply`) reap both build bases' tagged hash dirs. Dry run
/// by contract: `apply=false` only reports. Prints one line per row plus the
/// `cargo-build-dirs` summary line.
pub fn sweep(root: &Path, apply: bool, now: SystemTime) -> SweepReport {
    sweep_roots(&[root.to_path_buf()], apply, now)
}

/// One sweep over every repo that shares one fno build base (the caller
/// groups roots by `fno_build_base`; the first root names the base and the
/// cap). The base holds every repo's rows, so membership, ownership, and the
/// live-cargo fence must read the union of all their trees: a per-repo sweep
/// cannot see another repo's live cargo, and its cap would reap that row.
pub fn sweep_roots(roots: &[PathBuf], apply: bool, now: SystemTime) -> SweepReport {
    let pass = Pass {
        apply,
        now,
        budget: None,
        cut_limit: None,
    };
    sweep_roots_bounded(roots, &pass)
}

/// The same sweep under a walk budget: tree resolutions and row byte reads
/// stop at the deadline. The orphan lane disables itself, named, exactly as
/// it does on a failing manifest (a blind orphan reap is the one mistake
/// this sweep cannot undo), rows measured past the deadline read `unread`,
/// and the cap lane then skips. No budget runs unbounded.
pub(crate) fn sweep_roots_bounded(roots: &[PathBuf], pass: &Pass) -> SweepReport {
    let owners = crate::cargo_build_owners::Owners::default_path();
    sweep_roots_with(roots, pass, owners, &Holding::read())
}

fn sweep_roots_with(
    roots: &[PathBuf],
    pass: &Pass,
    owners_path: Option<PathBuf>,
    holding: &Holding,
) -> SweepReport {
    let mut rep = SweepReport::default();
    let Some(root) = roots.first() else {
        return rep;
    };
    // A tree that git did not list owns build dirs that look like orphans.
    let (trees, bases, unlisted) = trees_and_bases(roots);
    let listed = unlisted.is_none();
    rep.orphan_lane = unlisted;
    rep.bases = bases.len();
    let fno_base = fno_build_base(root);
    let legacy_base = build_state_root(root).join("cargo-build");
    if pass.apply
        && fno_base != legacy_base
        && bases.iter().any(|base| phys(base) == phys(&legacy_base))
    {
        carry_legacy_spotlight_marker(&fno_base, &legacy_base);
    }
    rep.effective_cap_bytes = effective_cap_bytes(root);

    let mut owners = crate::cargo_build_owners::Owners::open(owners_path, &fno_base);
    let (owner_of, names) = ask_owners(&trees, &mut owners, pass.budget, &mut rep);
    // A live `cargo` (build or test) holds `.cargo-lock` only while it
    // compiles; `cargo test` drops it before running the built binaries, so
    // the gap between one test binary exiting and the next one starting has
    // no lock and no open file under the dir the cap lane is about to judge.
    // The live process itself is the only signal left standing: whichever
    // tree its cwd falls under is a tree with a cargo command in flight, so
    // every dir that tree's manifests resolve to is off the table this
    // sweep, cap pressure or not. An unreadable live set is never treated as
    // "nothing is live" - the cap lane falls back to the far more
    // conservative `FRESH_SECS` floor instead.
    let (live, mut cap_floor) = live_and_floor(&trees, &fno_base);
    if !listed {
        cap_floor = Duration::from_secs(FRESH_SECS);
    }
    let scene = Scene {
        // One registry read per sweep, never per row; either step giving
        // nothing (no home under test, a read error) leaves the join unread.
        join: match &holding.registry {
            Some(Ok(registry)) => Some(session_join(&trees, registry)),
            _ => None,
        },
        holding,
        trees,
        bases,
        fno_base,
    };

    let mut judged = scene.judge_rows(pass, &owner_of, &names, &live, &mut rep);
    let (mut planned_bytes, cap_cut) = cut_sizes(&judged, &live, cap_floor, &rep);
    let cut = planned_bytes + cap_cut;
    // Orphans of unread size count as too much: nobody can say how much.
    let unknown = rep.before_bytes.is_none() && rep.orphans > 0;
    let waits = pass.apply && pass.cut_limit.is_some_and(|limit| cut > limit || unknown);
    let apply = pass.apply && !waits;
    if waits {
        rep.waiting_bytes = cut.max(1);
    }

    scene.remove_planned(&judged, apply, &mut rep);
    match rep.before_bytes {
        None => {
            let unread = judged.iter().filter(|j| j.row.bytes.is_none()).count();
            rep.cap_held.insert("unread", unread);
        }
        Some(_) if waits => {}
        Some(before) => {
            let gone = if apply {
                rep.reclaimed_bytes
            } else {
                planned_bytes
            };
            let candidates = judged
                .iter_mut()
                .filter(|j| j.cap_may_take(&live, cap_floor))
                .collect();
            planned_bytes +=
                scene.run_cap(candidates, before.saturating_sub(gone), apply, &mut rep);
        }
    }

    // Keep lines print after the cap pass so a row the cap reaped never also
    // reads as kept.
    for j in &judged {
        if let Decision::Keep(lane) = j.decision {
            rep.say(row_line("kept", lane, &j.row, &scene.holders()));
        }
    }
    if apply {
        rep.shards_removed += remove_empty_shards(&scene.bases);
    }

    // A budgeted sweep (the daemon's hourly lane) never re-walks: the full
    // walk of every build dir ran unbounded here after the budgeted one above
    // and was the daemon's largest idle cost. It reports what it removed.
    rep.projected_bytes = match (apply, waits) {
        (true, _) => rep.reclaimed_bytes,
        (_, true) => 0,
        _ => planned_bytes,
    };
    rep.after_bytes = if apply && pass.budget.is_none() {
        Some(bytes_under(&scene.bases))
    } else {
        rep.before_bytes
            .map(|before| before.saturating_sub(rep.projected_bytes))
    };
    count_cap_held(&judged, &mut rep);
    owners.save(
        pass.now,
        pass.apply
            .then(|| rep.before_bytes.map(|_| rep.waiting_bytes)),
    );
    let mode = match (apply, waits) {
        (true, _) => "apply",
        (_, true) => "waiting",
        _ => "dry-run",
    };
    rep.say(summary_line(&rep, mode));
    rep
}

/// Every registered tree and every managed base of the roots, each one once,
/// and the first root whose trees git did not list.
fn trees_and_bases(roots: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>, Option<String>) {
    let mut trees: Vec<PathBuf> = Vec::new();
    let mut bases: Vec<PathBuf> = Vec::new();
    let mut unlisted = None;
    for r in roots {
        let own = listed_trees(r).unwrap_or_else(|| {
            if fno_proto::git::has_repository(r) {
                unlisted.get_or_insert(r.display().to_string());
            }
            vec![r.clone()]
        });
        for base in managed_bases(r, &own) {
            if !bases.iter().any(|b| phys(b) == phys(&base)) {
                bases.push(base);
            }
        }
        for tree in own {
            if !trees.iter().any(|t| phys(t) == phys(&tree)) {
                trees.push(tree);
            }
        }
    }
    (trees, bases, unlisted)
}

/// Phys dir -> the tree whose manifests resolve to it (phys tree), and every
/// package name. When two trees resolve the same dir the LONGER tree path
/// wins, the same rule `owning_tree` applies. A tree that gives no answer
/// turns the orphan lane off, named.
fn ask_owners(
    trees: &[PathBuf],
    owners: &mut crate::cargo_build_owners::Owners,
    budget: Option<&crate::disk_report::WalkBudget>,
    rep: &mut SweepReport,
) -> (BTreeMap<PathBuf, PathBuf>, BTreeSet<String>) {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut owner_of: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for tree in trees {
        if budget.is_some_and(|b| b.expired()) {
            rep.orphan_lane.get_or_insert("walk budget hit".to_string());
            break;
        }
        match owners.answer(tree) {
            Ok(answer) => {
                rep.trees_resolved += 1;
                names.extend(answer.names);
                let tree_phys = phys(tree);
                for d in &answer.dirs {
                    let dir = phys(d);
                    let longer_wins = match owner_of.get(&dir) {
                        Some(existing) => existing.as_os_str().len() >= tree_phys.as_os_str().len(),
                        None => false,
                    };
                    if !longer_wins {
                        owner_of.insert(dir, tree_phys.clone());
                    }
                }
            }
            Err(crate::cargo_build_owners::Unanswered(manifest)) => {
                rep.orphan_lane.get_or_insert(manifest);
            }
        }
    }
    (owner_of, names)
}

/// The dirs a live cargo can still need, and how long a row must be quiet
/// before the cap may take it. An empty live set is no proof when the read
/// cannot be trusted, so the cap then keeps to the longer floor.
fn live_and_floor(trees: &[PathBuf], fno_base: &Path) -> (BTreeSet<PathBuf>, Duration) {
    match live_shards(trees, fno_base) {
        Ok(shards) => (shards, Duration::from_secs(CAP_MIN_QUIET_SECS)),
        Err(()) => (BTreeSet::new(), Duration::from_secs(FRESH_SECS)),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Decision {
    Keep(&'static str),
    Reap(&'static str),
}

/// A row, what the sweep does with it, and why the cap could not take it.
struct Judged {
    row: Row,
    decision: Decision,
    refused: Option<&'static str>,
}

impl Judged {
    fn cap_may_take(&self, live: &BTreeSet<PathBuf>, floor: Duration) -> bool {
        matches!(self.decision, Decision::Keep(_))
            && (self.row.under_fno || self.row.membership)
            && self.row.held.is_none()
            && !live.contains(&phys(&self.row.path))
            && self.row.quiet >= floor
    }
}

/// Lanes, first match wins: fresh, orphan, age. Cap runs after, over whatever
/// is still standing.
fn judge(row: &Row, live: &BTreeSet<PathBuf>, orphan_lane: bool) -> Decision {
    if live.contains(&phys(&row.path)) {
        Decision::Keep("cargo-live")
    } else if row.quiet < Duration::from_secs(FRESH_SECS) {
        Decision::Keep("fresh")
    } else if orphan_lane && row.owner.is_none() && row.membership {
        Decision::Reap("orphan")
    } else if !(row.under_fno || row.membership) {
        Decision::Keep("foreign")
    } else if let Some(why) = row.held {
        Decision::Keep(why)
    } else if row.quiet >= Duration::from_secs(AGE_SECS) {
        Decision::Reap("age")
    } else {
        Decision::Keep("within-age")
    }
}

/// What this run is about to remove, before it removes any of it: the bytes of
/// the orphan and age lanes, and the bytes the cap would take after them.
fn cut_sizes(
    judged: &[Judged],
    live: &BTreeSet<PathBuf>,
    cap_floor: Duration,
    rep: &SweepReport,
) -> (u64, u64) {
    let planned: u64 = judged
        .iter()
        .filter(|j| matches!(j.decision, Decision::Reap(_)))
        .filter_map(|j| j.row.bytes)
        .sum();
    let cap_cut = rep.before_bytes.map_or(0, |before| {
        let can_go: u64 = judged
            .iter()
            .filter(|j| j.cap_may_take(live, cap_floor))
            .filter_map(|j| j.row.bytes)
            .sum();
        before
            .saturating_sub(planned)
            .saturating_sub(rep.effective_cap_bytes)
            .min(can_go)
    });
    (planned, cap_cut)
}

/// What one sweep works on, read once at its start.
struct Scene<'a> {
    join: Option<BTreeMap<PathBuf, Holders>>,
    holding: &'a Holding,
    trees: Vec<PathBuf>,
    bases: Vec<PathBuf>,
    fno_base: PathBuf,
}

impl Scene<'_> {
    fn holders(&self) -> HolderView<'_> {
        match &self.join {
            Some(join) => HolderView::Read(join),
            None => HolderView::Unread,
        }
    }

    fn held_by(&self, tree: &Path) -> Option<&'static str> {
        let sessions = self.join.as_ref().and_then(|join| join.get(tree));
        if matches!(self.holding.registry, Some(Err(()))) {
            Some("holder-unread")
        } else if sessions.is_some_and(|h| !h.sessions.is_empty()) {
            Some("session")
        } else if (self.holding.claimed)(tree) {
            Some("claim")
        } else {
            None
        }
    }

    fn read_rows(
        &self,
        pass: &Pass,
        owner_of: &BTreeMap<PathBuf, PathBuf>,
        names: &BTreeSet<String>,
        unanswered: bool,
    ) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        for path in self.bases.iter().flat_map(|base| inventory(base).0) {
            let bytes = match pass.budget {
                Some(b) if b.expired() => None,
                Some(b) => match crate::disk_report::dir_bytes_bounded(&path, b) {
                    (_, true) => None,
                    (bytes, false) => Some(bytes),
                },
                None => Some(crate::reclaim::tree_bytes(&path)),
            };
            let owner = owner_of.get(&phys(&path)).cloned();
            rows.push(Row {
                under_fno: phys(&path).starts_with(phys(&self.fno_base)),
                held: match &owner {
                    Some(tree) => self.held_by(tree),
                    None => unanswered.then_some("owner-unknown"),
                },
                owner,
                bytes,
                quiet: quiet_of(&path, pass.now),
                membership: has_membership(&path, names),
                path,
            });
        }
        rows
    }

    /// Every row with its lane, and the report's figures of the whole base.
    fn judge_rows(
        &self,
        pass: &Pass,
        owner_of: &BTreeMap<PathBuf, PathBuf>,
        names: &BTreeSet<String>,
        live: &BTreeSet<PathBuf>,
        rep: &mut SweepReport,
    ) -> Vec<Judged> {
        let rows = self.read_rows(pass, owner_of, names, rep.orphan_lane.is_some());
        rep.rows = rows.len();
        rep.before_bytes = rows.iter().map(|r| r.bytes).sum();
        rep.cap_exceeded = rep
            .before_bytes
            .is_some_and(|b| b > rep.effective_cap_bytes);
        let judged: Vec<Judged> = rows
            .into_iter()
            .map(|row| Judged {
                decision: judge(&row, live, rep.orphan_lane.is_none()),
                refused: None,
                row,
            })
            .collect();
        rep.orphans = judged
            .iter()
            .filter(|j| j.decision == Decision::Reap("orphan"))
            .count();
        judged
    }

    /// The orphan and age lanes.
    fn remove_planned(&self, judged: &[Judged], apply: bool, rep: &mut SweepReport) {
        for Judged { row, decision, .. } in judged {
            let Decision::Reap(lane) = *decision else {
                continue;
            };
            if !apply {
                rep.say(row_line("would-reap", lane, row, &self.holders()));
                continue;
            }
            let in_use = row.owner.as_deref().and_then(|tree| self.held_by(tree));
            let outcome = match in_use {
                Some(why) => Err(why),
                None => guard_remove(&row.path, SystemTime::now(), true),
            };
            match outcome {
                Ok(()) => {
                    rep.say(row_line("reaped", lane, row, &self.holders()));
                    rep.count_reaped(row);
                }
                Err(reason) => rep.say(row_line("kept", reason, row, &self.holders())),
            }
        }
    }

    /// Cap: while the bytes actually left exceed the effective ceiling, reap
    /// owned rows least recently used first, rows past CAP_MIN_QUIET_SECS
    /// included - FRESH_SECS instead when the live-cargo read cannot be
    /// trusted, since an empty live set is then not proof nothing is live.
    /// The flock, the live-cargo check, a tree in use, and that floor are the
    /// only vetoes here (no FRESH_SECS recheck on TOP of that in the
    /// trustworthy case), and a refused row never ends the loop - the
    /// next-oldest candidate still goes. Both the live set and each
    /// candidate's own quiet are re-read right before its `guard_remove`: the
    /// walk before and the orphan/age deletes both take real time, and a cargo
    /// command starting mid-sweep is exactly the gap this lane exists to
    /// close. Returns the bytes it took, or would take.
    fn run_cap(
        &self,
        mut candidates: Vec<&mut Judged>,
        mut remaining: u64,
        apply: bool,
        rep: &mut SweepReport,
    ) -> u64 {
        let mut taken = 0;
        candidates.sort_by_key(|j| std::cmp::Reverse(j.row.quiet));
        for j in candidates {
            if remaining <= rep.effective_cap_bytes {
                break;
            }
            let row = &j.row;
            let now = SystemTime::now();
            let (live, floor) = live_and_floor(&self.trees, &self.fno_base);
            let outcome = if live.contains(&phys(&row.path)) {
                Err("cargo-live")
            } else if let Some(why) = row.owner.as_deref().and_then(|tree| self.held_by(tree)) {
                Err(why)
            } else if quiet_of(&row.path, now) < floor {
                Err("build-in-progress")
            } else if apply {
                guard_remove(&row.path, now, false)
            } else {
                take_locks(&row.path).map(|_| ())
            };
            match outcome {
                Ok(()) => {
                    let bytes = row.bytes.unwrap_or(0);
                    taken += bytes;
                    remaining = remaining.saturating_sub(bytes);
                    let command = if apply { "reaped" } else { "would-reap" };
                    rep.say(row_line(command, "cap", row, &self.holders()));
                    if apply {
                        rep.count_reaped(row);
                    }
                    j.decision = Decision::Reap("cap");
                }
                Err(reason) => {
                    rep.say(row_line("kept", reason, row, &self.holders()));
                    j.refused = Some(reason);
                }
            }
        }
        taken
    }
}

impl SweepReport {
    fn say(&mut self, line: String) {
        println!("{line}");
        self.lines.push(line);
    }

    /// The cut that waits for a person, with the command that makes it. The
    /// command reads its base from the folder it runs in, so the line names one.
    pub(crate) fn waits_line(&self, root: &Path) -> Option<String> {
        if self.waiting_bytes == 0 {
            return None;
        }
        let gb = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
        let size = match self.before_bytes {
            Some(_) => format!("{:.1} GB", gb(self.waiting_bytes)),
            None => "an unread size".to_string(),
        };
        Some(format!(
            "{size} of cargo build folders, over the {:.0} GB one run may remove; none were removed. \
             By hand: cd {} && fno agent internal fleet reclaim cargo-build-dirs --apply (without --apply it only lists)",
            gb(CAP_CEILING_BYTES),
            root.display()
        ))
    }

    fn count_reaped(&mut self, row: &Row) {
        self.reaped += 1;
        self.reclaimed_bytes += row.bytes.unwrap_or(0);
        if remove_empty_shard(&row.path) {
            self.shards_removed += 1;
        }
    }

    fn over_cap_bytes(&self) -> Option<u64> {
        self.after_bytes
            .map(|after| after.saturating_sub(self.effective_cap_bytes))
    }
}

/// Shard dirs already empty.
fn remove_empty_shards(bases: &[PathBuf]) -> usize {
    bases
        .iter()
        .flat_map(|base| inventory(base).1)
        .filter(|shard| std::fs::remove_dir(shard).is_ok())
        .count()
}

fn bytes_under(bases: &[PathBuf]) -> u64 {
    bases
        .iter()
        .flat_map(|base| inventory(base).0)
        .map(|path| crate::reclaim::tree_bytes(&path))
        .sum()
}

/// `cap_held` answers "why are bytes still over the cap": counted only when
/// the sweep ended over it, with every standing row's reason - refusals named
/// by the reason they were refused, keeps by their lane.
fn count_cap_held(judged: &[Judged], rep: &mut SweepReport) {
    if !rep.over_cap_bytes().is_some_and(|over| over > 0) {
        return;
    }
    for j in judged {
        if let Decision::Keep(lane) = j.decision {
            let reason = j.row.held.or(j.refused).unwrap_or(lane);
            *rep.cap_held.entry(reason).or_insert(0) += 1;
        }
    }
}

fn summary_line(rep: &SweepReport, mode: &str) -> String {
    let orphan_lane = match &rep.orphan_lane {
        None => "on (6h quiet window)".to_string(),
        Some(manifest) => format!("disabled:{manifest}"),
    };
    let cap_held = if rep.cap_held.is_empty() {
        "-".to_string()
    } else {
        rep.cap_held
            .iter()
            .map(|(reason, count)| format!("{reason}:{count}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "cargo-build-dirs mode={mode} bases={} rows={} trees_resolved={} orphans={} reaped={} reclaimed_bytes={} after_bytes={} effective_cap_bytes={} orphan_lane={orphan_lane} shards_removed={} before_bytes={} cap_exceeded={} cap_held={cap_held} over_cap_bytes={} waiting_bytes={}",
        rep.bases,
        rep.rows,
        rep.trees_resolved,
        rep.orphans,
        rep.reaped,
        rep.reclaimed_bytes,
        read_or_unread(rep.after_bytes),
        rep.effective_cap_bytes,
        rep.shards_removed,
        read_or_unread(rep.before_bytes),
        match rep.before_bytes {
            Some(_) => rep.cap_exceeded.to_string(),
            None => "unread".to_string(),
        },
        read_or_unread(rep.over_cap_bytes()),
        rep.waiting_bytes,
    )
}

/// Remove the build dirs `tree`'s manifests resolve to, when each is tagged
/// and under a managed base. Membership holds by construction (the tree is
/// live enough to answer). Best-effort by contract: never errors, returns the
/// removal count.
pub fn remove_for(tree: &Path) -> usize {
    let Ok(dirs) = list_for(tree) else {
        return 0;
    };
    let base_root = repo_root_for(tree);
    let bases = managed_bases(&base_root, &registered_trees(&base_root));
    let mut removed = 0;
    for dir in dirs {
        if !under_any(&dir, &bases) {
            continue;
        }
        if !dir.join(CACHEDIR_TAG).is_file() {
            continue;
        }
        if guard_remove(&dir, SystemTime::now(), false).is_ok() {
            removed += 1;
            remove_empty_shard(&dir);
        }
    }
    removed
}

#[derive(Debug, Default)]
pub struct TreeReclaim {
    pub dirs: Vec<(PathBuf, u64)>,
    pub kept: Vec<(PathBuf, &'static str)>,
    pub unread: Option<String>,
}

/// Reclaim the build-base shards and in-checkout target directories named by
/// one still-readable tree. The target identity checks happen before this
/// function is allowed to delete anything; locks and a final quiet check are
/// the last build-in-progress fence.
pub fn reclaim_tree_build_output(tree: &Path, now: SystemTime, apply: bool) -> TreeReclaim {
    let mut report = TreeReclaim::default();
    let Ok(build_dirs) = list_for(tree) else {
        report.unread = Some(tree.display().to_string());
        return report;
    };
    let Ok(target_dirs) = tree_target_dirs(tree) else {
        report.unread = Some(tree.display().to_string());
        return report;
    };
    let root = repo_root_for(tree);
    let bases = managed_bases(&root, &registered_trees(&root));
    let mut candidates = BTreeSet::new();
    for dir in build_dirs {
        if under_any(&dir, &bases) && dir.join(CACHEDIR_TAG).is_file() {
            candidates.insert(phys(&dir));
        }
    }
    candidates.extend(target_dirs);

    for dir in candidates {
        let bytes = crate::reclaim::tree_bytes(&dir);
        if !apply {
            report.dirs.push((dir, bytes));
            continue;
        }
        match guard_remove(&dir, now, true) {
            Ok(()) => {
                report.dirs.push((dir.clone(), bytes));
                remove_empty_shard(&dir);
            }
            Err(reason) => report.kept.push((dir, reason)),
        }
    }
    report
}

#[derive(Debug, Default)]
pub struct IdleTreeReport {
    pub candidates: usize,
    pub occupied: usize,
    pub reclaimed: usize,
    pub reclaimed_bytes: u64,
    pub candidate_bytes: u64,
    pub unread: Option<String>,
    pub lines: Vec<String>,
}

fn candidate_target_dirs(tree: &Path, now: SystemTime) -> Vec<PathBuf> {
    workspace_manifests(tree)
        .into_iter()
        .filter_map(|manifest| manifest.parent().map(|member| member.join("target")))
        .filter(|dir| {
            dir.join(CACHEDIR_TAG).is_file()
                && quiet_of(dir, now) >= Duration::from_secs(FRESH_SECS)
        })
        .collect()
}

fn idle_candidates(root: &Path, now: SystemTime) -> Vec<(PathBuf, u64)> {
    registered_trees(root)
        .into_iter()
        .filter(|tree| phys(tree) != phys(root))
        .filter_map(|tree| {
            let dirs = candidate_target_dirs(&tree, now);
            (!dirs.is_empty()).then(|| {
                let bytes = dirs.iter().map(|dir| crate::reclaim::tree_bytes(dir)).sum();
                (tree, bytes)
            })
        })
        .collect()
}

fn empty_idle_report(apply: bool) -> IdleTreeReport {
    let mut report = IdleTreeReport::default();
    let line = format!(
        "idle-trees mode={} candidates=0 occupied=0 reclaimed=0 reclaimed_bytes=0 candidate_bytes=0 unread=-",
        if apply { "apply" } else { "dry-run" }
    );
    println!("{line}");
    report.lines.push(line);
    report
}

/// Trees held by the registry or Claude roster. The roster and every
/// placement needed to prove absence are fail-closed: an unread snapshot or
/// an unplaced live row means no tree may be reclaimed.
pub fn occupied_trees(
    trees: &[PathBuf],
    registry: &crate::state::Registry,
    roster: &crate::claude_roster::ClaudeAgentsSnapshot,
    ages: Option<&HashMap<String, Option<i64>>>,
    grace_secs: i64,
) -> Result<BTreeSet<PathBuf>, &'static str> {
    let mut occupied: BTreeSet<PathBuf> = session_join(trees, registry)
        .into_iter()
        .filter_map(|(tree, holders)| (!holders.sessions.is_empty()).then_some(tree))
        .collect();
    let rows = match roster {
        crate::claude_roster::ClaudeAgentsSnapshot::Known { rows, .. } => rows,
        crate::claude_roster::ClaudeAgentsSnapshot::Unknown { .. } => return Err("roster-unread"),
    };
    let phys_trees: Vec<PathBuf> = trees.iter().map(|tree| phys(tree)).collect();
    for row in rows {
        let terminal = row
            .state
            .as_deref()
            .map(crate::claude_roster::is_terminal_roster_state)
            .unwrap_or(false);
        let Some(cwd) = row.cwd.as_deref() else {
            if !terminal {
                return Err("roster-row-unplaced");
            }
            continue;
        };
        let Some(tree) = owning_tree(Path::new(cwd), &phys_trees) else {
            continue;
        };
        if !terminal {
            occupied.insert(tree.clone());
            continue;
        }
        let recent = ages.is_none()
            || row
                .session_id
                .as_ref()
                .and_then(|id| ages.and_then(|all| all.get(id)))
                .map(|age| age.map(|seconds| seconds < grace_secs).unwrap_or(true))
                .unwrap_or(true);
        if recent {
            occupied.insert(tree.clone());
        }
    }
    Ok(occupied)
}

fn idle_trees_with(
    root: &Path,
    apply: bool,
    now: SystemTime,
    registry: Result<crate::state::Registry, String>,
    roster: crate::claude_roster::ClaudeAgentsSnapshot,
    ages: &dyn Fn(&[String]) -> Option<HashMap<String, Option<i64>>>,
    grace_secs: i64,
) -> IdleTreeReport {
    let mut report = IdleTreeReport::default();
    let candidates = idle_candidates(root, now);
    report.candidates = candidates.len();
    report.candidate_bytes = candidates.iter().map(|(_, bytes)| *bytes).sum();
    if candidates.is_empty() {
        return empty_idle_report(apply);
    }

    let registry = match registry {
        Ok(registry) => registry,
        Err(_) => {
            report.unread = Some("registry-unread".to_string());
            let line = format!(
                "idle-trees mode={} candidates={} occupied=0 reclaimed=0 reclaimed_bytes=0 candidate_bytes={} unread=registry-unread",
                if apply { "apply" } else { "dry-run" },
                report.candidates,
                report.candidate_bytes
            );
            println!("{line}");
            report.lines.push(line);
            return report;
        }
    };
    let candidate_trees: Vec<PathBuf> = candidates.iter().map(|(tree, _)| tree.clone()).collect();
    let ids: Vec<String> = match &roster {
        crate::claude_roster::ClaudeAgentsSnapshot::Known { rows, .. } => rows
            .iter()
            .filter(|row| {
                row.state
                    .as_deref()
                    .map(crate::claude_roster::is_terminal_roster_state)
                    .unwrap_or(false)
                    && row
                        .cwd
                        .as_deref()
                        .map(|cwd| owning_tree(Path::new(cwd), &candidate_trees).is_some())
                        .unwrap_or(false)
            })
            .filter_map(|row| row.session_id.clone())
            .collect(),
        crate::claude_roster::ClaudeAgentsSnapshot::Unknown { .. } => Vec::new(),
    };
    let ages = ages(&ids);
    let occupied = match occupied_trees(
        &candidate_trees,
        &registry,
        &roster,
        ages.as_ref(),
        grace_secs,
    ) {
        Ok(occupied) => occupied,
        Err(reason) => {
            report.unread = Some(reason.to_string());
            let line = format!(
                "idle-trees mode={} candidates={} occupied=0 reclaimed=0 reclaimed_bytes=0 candidate_bytes={} unread={reason}",
                if apply { "apply" } else { "dry-run" },
                report.candidates,
                report.candidate_bytes
            );
            println!("{line}");
            report.lines.push(line);
            return report;
        }
    };
    let live_cwds = match live_cwds(Some("cargo")) {
        Ok(cwds) => cwds.into_iter().map(|cwd| phys(&cwd)).collect::<Vec<_>>(),
        Err(()) => {
            report.unread = Some("lsof-unread".to_string());
            let line = format!(
                "idle-trees mode={} candidates={} occupied={} reclaimed=0 reclaimed_bytes=0 candidate_bytes={} unread=lsof-unread",
                if apply { "apply" } else { "dry-run" },
                report.candidates,
                occupied.len(),
                report.candidate_bytes
            );
            println!("{line}");
            report.lines.push(line);
            return report;
        }
    };
    report.occupied = occupied.len();
    let phys_candidates: Vec<PathBuf> = candidate_trees.iter().map(|tree| phys(tree)).collect();
    let mut live_trees = HashSet::new();
    for cwd in live_cwds {
        if let Some(tree) = owning_tree(&cwd, &phys_candidates) {
            live_trees.insert(tree.clone());
        }
    }
    for (tree, _) in candidates {
        let tree = phys(&tree);
        if occupied.contains(&tree) {
            let line = format!(
                "idle-tree kept tree={} dirs=0 bytes=0 reason=occupied",
                tree.display()
            );
            println!("{line}");
            report.lines.push(line);
            continue;
        }
        if live_trees.contains(&tree) {
            let line = format!(
                "idle-tree kept tree={} dirs=0 bytes=0 reason=live-cargo",
                tree.display()
            );
            println!("{line}");
            report.lines.push(line);
            continue;
        }
        let reclaimed = reclaim_tree_build_output(&tree, now, apply);
        if let Some(reason) = reclaimed.unread {
            report.unread = Some(format!("unread:{reason}"));
            let line = format!(
                "idle-tree kept tree={} dirs=0 bytes=0 reason=unread:{reason}",
                tree.display()
            );
            println!("{line}");
            report.lines.push(line);
            continue;
        }
        let bytes: u64 = reclaimed.dirs.iter().map(|(_, bytes)| *bytes).sum();
        if !reclaimed.dirs.is_empty() {
            if apply {
                report.reclaimed += reclaimed.dirs.len();
                report.reclaimed_bytes += bytes;
            }
            let command = if apply { "reclaimed" } else { "would-reclaim" };
            let line = format!(
                "idle-tree {command} tree={} dirs={} bytes={} reason=-",
                tree.display(),
                reclaimed.dirs.len(),
                bytes
            );
            println!("{line}");
            report.lines.push(line);
        }
        for (dir, reason) in reclaimed.kept {
            let line = format!(
                "idle-tree kept tree={} dirs=1 bytes={} reason={reason} path={}",
                tree.display(),
                crate::reclaim::tree_bytes(&dir),
                dir.display()
            );
            println!("{line}");
            report.lines.push(line);
        }
    }
    let unread = report.unread.as_deref().unwrap_or("-");
    let line = format!(
        "idle-trees mode={} candidates={} occupied={} reclaimed={} reclaimed_bytes={} candidate_bytes={} unread={unread}",
        if apply { "apply" } else { "dry-run" },
        report.candidates,
        report.occupied,
        report.reclaimed,
        report.reclaimed_bytes,
        report.candidate_bytes
    );
    println!("{line}");
    report.lines.push(line);
    report
}

pub fn reclaim_idle_trees(root: &Path, apply: bool, now: SystemTime) -> IdleTreeReport {
    if idle_candidates(root, now).is_empty() {
        return empty_idle_report(apply);
    }
    let registry = crate::paths::AgentsHome::from_env_opt()
        .ok_or_else(|| "registry-unread".to_string())
        .and_then(|home| {
            crate::state::load_registry(&home.registry_json())
                .map_err(|_| "registry-unread".to_string())
        });
    let roster = crate::claude_roster::read_all_agents_union_fresh();
    let grace_secs = crate::agents_config::retire_grace_secs(root) as i64;
    idle_trees_with(
        root,
        apply,
        now,
        registry,
        roster,
        &|ids| {
            if ids.is_empty() {
                return Some(HashMap::new());
            }
            let (probes, outcome) = crate::truth_probe::family1_truth_probe_many_measured(ids);
            match outcome {
                crate::truth_probe::BatchOutcome::Measured => Some(
                    ids.iter()
                        .map(|id| {
                            (
                                id.clone(),
                                probes.get(id).and_then(|probe| {
                                    probe.last_activity_age_s.map(|age| age.max(0.0) as i64)
                                }),
                            )
                        })
                        .collect(),
                ),
                crate::truth_probe::BatchOutcome::NotMeasured => None,
            }
        },
        grace_secs,
    )
}

#[cfg(test)]
#[path = "cargo_build_dirs_tests.rs"]
mod tests;
