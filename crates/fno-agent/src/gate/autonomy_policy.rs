//! `autonomy.mode`: may this fleet action run without another user decision?
//!
//! This module is the one owner of that answer. Each door keeps its own
//! eligibility checks (CI, review, claims, holds); the mode only decides
//! whether the door may act unasked. An unreadable or malformed mode reads
//! `ask`, so a broken config can never widen authority.

use std::path::Path;

use serde_json::{json, Value};

use crate::agents_config::{config_candidates, global_config_path, parse_config};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Ask,
    Balanced,
    Yolo,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Mode::Ask => "ask",
            Mode::Balanced => "balanced",
            Mode::Yolo => "yolo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Restart,
    Merge,
    Law,
}

impl Action {
    fn word(self) -> &'static str {
        match self {
            Action::Restart => "restart",
            Action::Merge => "merge",
            Action::Law => "law",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// The door acts unasked.
    Auto,
    /// The door defers to its own standing config (merge: `auto_merge.*`).
    ConfigDecides,
    /// The door holds until the user decides.
    Ask,
}

impl Disposition {
    fn word(self) -> &'static str {
        match self {
            Disposition::Auto => "auto",
            Disposition::ConfigDecides => "config",
            Disposition::Ask => "ask",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub mode: Mode,
    pub allow: Vec<Action>,
    pub source: String,
}

impl Policy {
    /// The ruled matrix, in one place.
    pub fn disposition(&self, action: Action) -> Disposition {
        let allowed = self.allow.contains(&action);
        match (self.mode, action) {
            (Mode::Ask, Action::Merge) if allowed => Disposition::ConfigDecides,
            (Mode::Ask, _) if allowed => Disposition::Auto,
            (Mode::Ask, _) => Disposition::Ask,
            (Mode::Balanced, Action::Restart) => Disposition::Auto,
            (Mode::Balanced, Action::Merge) => Disposition::ConfigDecides,
            (Mode::Balanced, Action::Law) => Disposition::Ask,
            (Mode::Yolo, _) => Disposition::Auto,
        }
    }
}

fn fail_closed(source: String) -> Policy {
    Policy {
        mode: Mode::Ask,
        allow: Vec::new(),
        source,
    }
}

/// The parsed `[autonomy]` table, when present and well-formed.
fn autonomy_block(table: &toml::Table) -> Option<&toml::Table> {
    table.get("autonomy")?.as_table()
}

/// One candidate's raw `mode`/`allow` leaves, the ONE place `resolve`,
/// `resolve_for_merge`, and the ignored-leaf warning below all read them, so
/// none of the three can read this block differently.
fn autonomy_leaves(table: &toml::Table) -> (Option<&toml::Value>, Option<&toml::Value>) {
    match autonomy_block(table) {
        Some(block) => (block.get("mode"), block.get("allow")),
        None => (None, None),
    }
}

/// The first candidate carrying a leaf decides that leaf, the precedence
/// `auto_merge_enabled` reads. A file that cannot be read or parsed could be
/// the one narrowing authority, so it fails closed rather than falling through.
pub fn resolve(cwd: &Path) -> Policy {
    let mut mode = None;
    let mut allow = None;
    for path in config_candidates(cwd) {
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return fail_closed(path.display().to_string()),
        };
        let Some(table) = parse_config(&content) else {
            return fail_closed(path.display().to_string());
        };
        let (mode_leaf, allow_leaf) = autonomy_leaves(&table);
        if mode.is_none() {
            if let Some(leaf) = mode_leaf {
                mode = Some((parse_mode(leaf), path.display().to_string()));
            }
        }
        if allow.is_none() {
            allow = allow_leaf.map(parse_allow);
        }
    }
    let (mode, source) = mode.unwrap_or((Mode::Balanced, "default".to_string()));
    Policy {
        mode,
        allow: allow.unwrap_or_default(),
        source,
    }
}

/// `resolve`, but scoped to the main checkout's file
/// (`crate::paths::main_checkout_config_path`) then the global one, for the
/// merge disposition only: `autonomy.mode`/`autonomy.allow` decide whether a
/// merge may run unasked, so a worktree's own file may never move them, same
/// as every other merge-deciding leaf. The restart and law dispositions keep
/// reading the worktree-first `resolve` above - only the merge action moved.
pub fn resolve_for_merge(cwd: &Path) -> Policy {
    let cwd_local_path = cwd.join(".fno/config.toml");
    let scope_path = crate::paths::main_checkout_config_path(cwd);
    if crate::paths::resolve_loose(&scope_path) != crate::paths::resolve_loose(&cwd_local_path) {
        if let Ok(content) = std::fs::read_to_string(&cwd_local_path) {
            if let Some(table) = parse_config(&content) {
                let (mode_leaf, allow_leaf) = autonomy_leaves(&table);
                if mode_leaf.is_some() {
                    crate::paths::warn_main_checkout_only_once(
                        "autonomy.mode",
                        &cwd_local_path,
                        &scope_path,
                    );
                }
                if allow_leaf.is_some() {
                    crate::paths::warn_main_checkout_only_once(
                        "autonomy.allow",
                        &cwd_local_path,
                        &scope_path,
                    );
                }
            }
        }
    }
    let mut mode = None;
    let mut allow = None;
    for path in std::iter::once(scope_path).chain(global_config_path()) {
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return fail_closed(path.display().to_string()),
        };
        let Some(table) = parse_config(&content) else {
            return fail_closed(path.display().to_string());
        };
        let (mode_leaf, allow_leaf) = autonomy_leaves(&table);
        if mode.is_none() {
            if let Some(leaf) = mode_leaf {
                mode = Some((parse_mode(leaf), path.display().to_string()));
            }
        }
        if allow.is_none() {
            allow = allow_leaf.map(parse_allow);
        }
    }
    let (mode, source) = mode.unwrap_or((Mode::Balanced, "default".to_string()));
    Policy {
        mode,
        allow: allow.unwrap_or_default(),
        source,
    }
}

fn parse_mode(leaf: &toml::Value) -> Mode {
    match leaf.as_str().map(str::trim) {
        Some("balanced") => Mode::Balanced,
        Some("yolo") => Mode::Yolo,
        _ => Mode::Ask,
    }
}

fn parse_allow(leaf: &toml::Value) -> Vec<Action> {
    leaf.as_array()
        .into_iter()
        .flatten()
        .filter_map(|word| match word.as_str().map(str::trim) {
            Some("restart") => Some(Action::Restart),
            Some("merge") => Some(Action::Merge),
            Some("law") => Some(Action::Law),
            _ => None,
        })
        .collect()
}

/// May an unattended restart run here? The recovery and master switches stay
/// with each caller: they veto in every mode.
pub fn restart_allowed(cwd: &Path) -> bool {
    resolve(cwd).disposition(Action::Restart) == Disposition::Auto
}

/// Does a session's law write here need the user's words?
pub fn law_needs_quote(cwd: &Path) -> bool {
    resolve(cwd).disposition(Action::Law) == Disposition::Ask
}

/// Apply the merge disposition over one standing `auto_merge` value. `None`
/// means no config set the value, which yolo reads as yes and an explicit
/// `Some(false)` stays a hold in every mode.
pub fn merge_value(disposition: Disposition, configured: Option<bool>) -> bool {
    match disposition {
        Disposition::Ask => false,
        Disposition::ConfigDecides => configured == Some(true),
        Disposition::Auto => configured != Some(false),
    }
}

/// The `policy` block of `fno agent admit autonomy status --json`.
pub fn status_json(cwd: &Path) -> Value {
    let policy = resolve(cwd);
    let word = |action| policy.disposition(action).word();
    json!({
        "mode": policy.mode.word(),
        "allow": policy.allow.iter().map(|a| a.word()).collect::<Vec<_>>(),
        "source": policy.source,
        "restart": word(Action::Restart),
        // Merge reads its own, main-checkout-only resolve: `auto_merge_enabled`
        // below resolves through `resolve_for_merge`, and this field must agree
        // with the authority it reports on, not with the worktree-first
        // `policy` above.
        "merge": resolve_for_merge(cwd).disposition(Action::Merge).word(),
        "law": word(Action::Law),
        "merge_enabled": crate::agents_config::auto_merge_enabled(cwd),
    })
}

#[cfg(test)]
#[path = "autonomy_policy_tests.rs"]
mod tests;
