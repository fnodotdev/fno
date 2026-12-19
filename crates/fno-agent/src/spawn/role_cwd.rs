//! A titled lead's role commands run against the role's project, never the
//! shell's cwd: a beat from a job tmp dir journaled into the wrong space and
//! nothing refused. [`rebind`] runs before the first `current_dir()` read.

use std::path::{Path, PathBuf};

use crate::paths::{canonical_repo_root, worktree_repo_root, AgentsHome};
use crate::state::RegistryEntry;

/// What a role command does with its cwd.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// No titled row, or the cwd is already in the role's space.
    Stay,
    /// The cwd is in another space: run from the role's project root.
    Move(PathBuf),
    /// The role's root is gone: refuse, naming both.
    Refuse(String),
}

fn space_key(path: &Path) -> PathBuf {
    canonical_repo_root(path).unwrap_or_else(|| worktree_repo_root(path))
}

/// The pure decision over one registry snapshot.
pub fn decide(command: &str, session_id: &str, entries: &[RegistryEntry], cwd: &Path) -> Decision {
    let row = entries.iter().find(|e| {
        e.role_scope.as_deref().is_some_and(|s| !s.is_empty())
            && (e.session_id.as_deref() == Some(session_id)
                || e.harness_session_id.as_deref() == Some(session_id))
    });
    let Some(row) = row else {
        return Decision::Stay;
    };
    let root = if row.project_root.is_empty() {
        row.cwd.as_str()
    } else {
        row.project_root.as_str()
    };
    if root.is_empty() {
        return Decision::Stay;
    }
    let root = PathBuf::from(root);
    let scope = row.role_scope.as_deref().unwrap_or_default();
    if !root.is_dir() {
        // A stale root (a pruned worktree the row fell back to) must not lock
        // out a lead whose shell already sits in a checkout.
        if worktree_repo_root(cwd).join(".git").exists() {
            return Decision::Stay;
        }
        return Decision::Refuse(format!(
            "{command}: cwd {} is outside role {scope}'s project {}, and that project does not exist; fix the role row's project_root",
            cwd.display(),
            root.display()
        ));
    }
    if space_key(cwd) == space_key(&root) {
        return Decision::Stay;
    }
    Decision::Move(root)
}

/// Resolve this session's role and move the process into its project when
/// the shell sits elsewhere. `Err` carries the refusal text.
pub fn rebind(command: &str) -> Result<(), String> {
    let Some((session_id, _)) = crate::mail_cli::send::own_identity() else {
        return Ok(());
    };
    let Ok(registry) = crate::state::load_registry(&AgentsHome::from_env().registry_json()) else {
        return Ok(());
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match decide(command, &session_id, &registry.entries, &cwd) {
        Decision::Stay => Ok(()),
        Decision::Refuse(message) => Err(message),
        Decision::Move(root) => {
            std::env::set_current_dir(&root).map_err(|e| {
                format!(
                    "{command}: cannot enter role project {}: {e}",
                    root.display()
                )
            })?;
            eprintln!(
                "{command}: cwd {} is outside the role's space; running from {}",
                cwd.display(),
                root.display()
            );
            Ok(())
        }
    }
}

#[cfg(test)]
#[path = "role_cwd_tests.rs"]
mod tests;
