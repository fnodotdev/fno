//! The per-project profile: `[mods.switches]` in a project's
//! `.fno/config.toml` and the one rule that answers "is this component on
//! here". A project file can switch anything off, can lift a no-code
//! component on, and a code mod reads on only where this Mac already has
//! it on (AC13). A table in the global file is ignored and
//! named, so the registry stays the one machine switch. An unparsable file
//! or an unknown id changes nothing and is named (AC14): machine switches
//! apply.
//!
//! The reader never sees the registry and the rule never sees a manifest:
//! `decide` answers from a one-machine switch and an optional project
//! entry, so the security row is provable exhaustively, without a pack.

use crate::trusted_config::{same_file, TrustedFile};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Who decided a component's state in the focused project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecidedBy {
    /// No project entry names it: the machine switch is in force.
    Machine,
    /// The project's entry decides: any off, or a no-code on.
    Project,
    /// A code mod on here because this Mac already had it on; the project's
    /// ask matches what this Mac allows.
    ThisMac,
    /// The project asks a code mod on over this Mac's off (AC13).
    ProjectRequest,
}

impl DecidedBy {
    /// The `decided_by` value `ls --json` carries.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Project => "project",
            Self::ThisMac => "this_mac",
            Self::ProjectRequest => "project_request",
        }
    }
}

/// One component's state: the effective switch and who decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub enabled: bool,
    pub decided_by: DecidedBy,
}

/// The one rule for on-here. `project` is the component's entry in the
/// focused project's `[mods.switches]` table, `None` when it names none.
///
/// The table rows, in the order the rule consults them:
///
/// | Machine | Project | Runs code | On? | Decided by |
/// |---|---|---|---|---|
/// | any | not named | any | machine switch | `Machine` |
/// | any | off | any | off | `Project` |
/// | any | on | no | on | `Project` |
/// | on | on | yes | on | `ThisMac` |
/// | off | on | yes | off | `ProjectRequest` (AC13) |
pub fn decide(machine_on: bool, project: Option<bool>, runs_code: bool) -> Decision {
    let (enabled, decided_by) = match (project, runs_code) {
        (None, _) => (machine_on, DecidedBy::Machine),
        (Some(false), _) => (false, DecidedBy::Project),
        (Some(true), false) => (true, DecidedBy::Project),
        (Some(true), true) if machine_on => (true, DecidedBy::ThisMac),
        (Some(true), true) => (false, DecidedBy::ProjectRequest),
    };
    Decision {
        enabled,
        decided_by,
    }
}

/// What one project's profile says: the switches and the notes for
/// everything ignored or unreadable.
#[derive(Debug, Clone, Default)]
pub struct Profile {
    /// `PACK/COMPONENT` -> on/off, from `[mods.switches]`.
    pub switches: BTreeMap<String, bool>,
    /// One line per ignored thing, each naming its entry or file.
    pub notes: Vec<String>,
    /// The project file consulted; `None` when no project was asked.
    pub project_file: Option<String>,
}

impl Profile {
    /// The component's entry in the project's table.
    pub fn switch(&self, key: &str) -> Option<bool> {
        self.switches.get(key).copied()
    }
}

/// Read the focused project's profile. A missing file is an empty profile;
/// an unreadable or unparsable one is also empty, plus one note (AC14).
pub fn read(project: Option<&Path>) -> Profile {
    read_with(project, TrustedFile::from_env().path())
}

/// [`read`](crate::spawn::plugins::profile::read) with the global file
/// injected, so a test names its own file.
pub fn read_with(project: Option<&Path>, global: Option<&Path>) -> Profile {
    let Some(project) = project else {
        return Profile::default();
    };
    let path = checkout_root(project).join(".fno").join("config.toml");
    let mut profile = Profile::default();
    if let Some(global) = global {
        note_global_table(global, &mut profile.notes);
        // A project rooted at the home folder has the machine file as its
        // project file: it names no project and switches nothing.
        if same_file(global, &path) {
            return profile;
        }
    }
    profile.project_file = Some(path.display().to_string());
    match std::fs::read_to_string(&path) {
        Ok(text) => profile.switches = table_from(&text, &path, &mut profile.notes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => profile.notes.push(format!(
            "{} is unreadable ({e}); machine switches apply",
            path.display()
        )),
    }
    profile
}

/// The checkout root holding `dir`: the nearest ancestor with a `.git`,
/// which is where `config set --local` writes. A linked worktree is its own
/// root. A folder outside any checkout is its own project.
fn checkout_root(dir: &Path) -> PathBuf {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let root = dir.ancestors().find(|d| d.join(".git").exists());
    root.map_or_else(|| dir.clone(), Path::to_path_buf)
}

/// `config.toml` typed at the boundary (R1): only the section this module
/// reads, with a `mods.switches` value that refused to be a table kept raw
/// so the caller can name it (AC14).
#[derive(Deserialize)]
struct ConfigDoc {
    mods: Option<ModsSection>,
}

#[derive(Deserialize)]
struct ModsSection {
    #[serde(default)]
    switches: Option<Switches>,
}

/// A `mods.switches` value: either its table, or the raw value that stood
/// in its place.
#[derive(Deserialize)]
#[serde(untagged)]
enum Switches {
    Table(BTreeMap<String, toml::Value>),
    /// Held only so the parse succeeds; the note names the file.
    NotATable(#[allow(dead_code)] toml::Value),
}

/// A `[mods.switches]` table in the global file is ignored and named: the
/// registry stays the one machine switch, and only a project file switches
/// per project.
fn note_global_table(global: &Path, notes: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(global) else {
        return;
    };
    let Ok(doc) = toml::from_str::<ConfigDoc>(&text) else {
        return;
    };
    if doc.mods.and_then(|mods| mods.switches).is_some() {
        notes.push(format!(
            "{} carries a mods.switches table; only a project's .fno/config.toml switches per project, so it is ignored",
            global.display()
        ));
    }
}

/// `[mods.switches]` from one file's text. A file that does not parse
/// switches nothing and is named; so are a table that is not a table and an
/// entry that is not a boolean (AC14).
fn table_from(text: &str, path: &Path, notes: &mut Vec<String>) -> BTreeMap<String, bool> {
    let doc: ConfigDoc = match toml::from_str(text) {
        Ok(doc) => doc,
        Err(e) => {
            notes.push(format!(
                "{} is not valid TOML ({e}); machine switches apply",
                path.display()
            ));
            return BTreeMap::new();
        }
    };
    let mut out = BTreeMap::new();
    let switches = doc.mods.and_then(|mods| mods.switches);
    match switches {
        // The everyday file: no mods section, or no switches table in it.
        None => {}
        Some(Switches::NotATable(_)) => notes.push(format!(
            "mods.switches in {} is not a table; machine switches apply",
            path.display()
        )),
        Some(Switches::Table(table)) => {
            for (key, value) in table {
                match value.as_bool() {
                    Some(on) => {
                        out.insert(key, on);
                    }
                    None => notes.push(format!(
                        "mods.switches.\"{key}\" in {} is not true or false; that entry is ignored",
                        path.display()
                    )),
                }
            }
        }
    }
    out
}
