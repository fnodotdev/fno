//! Whether a checkout has tracking turned on: a signal set by a person, never
//! by install, mux, join, or mail (D4258). [`chosen`] answers the question
//! for an ordinary session; [`governed`] answers it for a session already
//! running a governed workflow, which stays tracked regardless of the repo.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// `chosen`'s answer: `On` and `Off` decide tracking; `Unreadable` names a
/// config file that exists but would not parse, so the caller can tell the
/// user instead of silently treating the repo as untracked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    On,
    Off,
    Unreadable(PathBuf),
}

enum ConfigSignal {
    On,
    Off,
    Unreadable(PathBuf),
}

/// Whether tracking is chosen here. First match wins:
/// 1. The repo's own `.fno/config.toml` (or legacy `settings.yaml`), checked
///    in this worktree then the main checkout, holds a non-empty
///    `project.id` or `backlog.id_prefix`: On. Skipped entirely when `cwd`
///    IS `$HOME` - the global config there is not a project signal.
/// 2. The work map names this repo's project, and the graph already holds a
///    node of that project with a row in `pull_requests`: On.
/// 3. A config file that exists and will not parse, with no On above:
///    Unreadable(path).
/// 4. Otherwise: Off.
pub fn chosen(cwd: &Path) -> Choice {
    let mut unreadable: Option<PathBuf> = None;
    if !is_home(cwd) {
        match config_signal(cwd) {
            ConfigSignal::On => return Choice::On,
            ConfigSignal::Unreadable(path) => unreadable = Some(path),
            ConfigSignal::Off => {}
        }
    }
    if graph_signal(cwd) {
        return Choice::On;
    }
    match unreadable {
        Some(path) => Choice::Unreadable(path),
        None => Choice::Off,
    }
}

/// Whether this session is governed: its join marker names Target, Lead,
/// Blueprint or Execute, or `owner_ladder::role_now` answers Lead or Worker.
/// Never reads `FNO_AGENT_SELF` alone: an agent opened from the mux carries
/// it too without being governed.
pub(crate) fn governed(root: &Path, harness: &str, session_id: &str, cwd: &Path) -> bool {
    if super::join_marker::marker_is_governed(root, harness, session_id) {
        return true;
    }
    let home = crate::paths::AgentsHome::at(root);
    matches!(
        crate::owner_ladder::role_now(session_id, &home, cwd),
        crate::owner_ladder::Role::Lead | crate::owner_ladder::Role::Worker
    )
}

/// Canonicalize for comparison, falling back to the path as given when it
/// does not resolve (the same fallback `canonical_repo_root` itself uses).
fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn is_home(cwd: &Path) -> bool {
    canon(&crate::paths::dirs_home()) == canon(cwd)
}

/// The repo-local config candidates only: this worktree's own `.fno`, then
/// the main checkout's (through the same main-checkout resolver
/// `create_cli::detect_project` uses for repo identity). Never the global
/// `~/.fno` file - that is not a project signal. `is_home(cwd)` alone misses
/// a dotfiles HOME: a plain subfolder with no `.git` of its own resolves its
/// main checkout root to HOME itself, and the global file would otherwise
/// read as that root's repo-local config. Drop any candidate that
/// canonicalizes to the global file, by path, however it was reached.
fn repo_config_candidates(cwd: &Path) -> Vec<PathBuf> {
    let mut out = local_config_candidates(cwd);
    if let Some(main) = crate::paths::canonical_repo_root(cwd) {
        if canon(&main) != canon(cwd) {
            out.extend(local_config_candidates(&main));
        }
    }
    let global: Vec<PathBuf> = global_config_paths().iter().map(|p| canon(p)).collect();
    out.retain(|p| !global.contains(&canon(p)));
    out
}

/// The global config's own two candidate spellings (config.toml preferred,
/// settings.yaml legacy), the same file `door_global_path` names for the
/// ordinary settings chain - never a project signal here.
fn global_config_paths() -> Vec<PathBuf> {
    let yaml = super::settings::door_global_path();
    vec![yaml.with_file_name("config.toml"), yaml]
}

fn local_config_candidates(dir: &Path) -> Vec<PathBuf> {
    vec![
        dir.join(".fno").join("config.toml"),
        dir.join(".fno").join("settings.yaml"),
    ]
}

/// The first On, over every repo-local candidate; an unreadable candidate is
/// remembered but does not stop the walk, so a readable candidate further
/// down (e.g. the main checkout, after an unreadable worktree-local file)
/// still wins.
fn config_signal(cwd: &Path) -> ConfigSignal {
    let mut unreadable: Option<PathBuf> = None;
    for path in repo_config_candidates(cwd) {
        if !path.exists() {
            continue;
        }
        match super::settings::read_flat_result(&path) {
            Ok(value) => {
                if tracking_doc_signals_on(&value) {
                    return ConfigSignal::On;
                }
            }
            Err(_) => {
                if unreadable.is_none() {
                    unreadable = Some(path);
                }
            }
        }
    }
    match unreadable {
        Some(path) => ConfigSignal::Unreadable(path),
        None => ConfigSignal::Off,
    }
}

#[derive(serde::Deserialize, Default)]
struct TrackingDoc {
    #[serde(default)]
    project: ProjectBlock,
    #[serde(default)]
    backlog: BacklogBlock,
}

#[derive(serde::Deserialize, Default)]
struct ProjectBlock {
    id: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct BacklogBlock {
    id_prefix: Option<String>,
}

fn tracking_doc_signals_on(value: &Value) -> bool {
    let doc: TrackingDoc = serde_json::from_value(value.clone()).unwrap_or_default();
    doc.project.id.is_some_and(|id| !id.trim().is_empty())
        || doc
            .backlog
            .id_prefix
            .is_some_and(|prefix| !prefix.trim().is_empty())
}

/// The second On: the work map names this repo's project, and the graph
/// already holds one node of that project with a delivered pull request. An
/// absent or unreadable graph is no evidence, never an error.
fn graph_signal(cwd: &Path) -> bool {
    let Some(project) = super::create_cli::detect_project(cwd) else {
        return false;
    };
    let graph = super::settings::graph_path_at(Some(cwd));
    let db_path = super::database_path(&graph);
    let Some(conn) = super::graph_store::open_read_only_wal_safe(&db_path) else {
        return false;
    };
    conn.query_row(
        "SELECT 1 FROM nodes n JOIN pull_requests p ON p.node_id = n.id \
         WHERE n.project = ?1 LIMIT 1",
        rusqlite::params![project],
        |_| Ok(()),
    )
    .is_ok()
}

#[cfg(test)]
#[path = "tracking_tests.rs"]
mod tests;
