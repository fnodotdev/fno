//! What a paired device may do, and where: the capabilities and scopes its
//! record carries, and the one check that reads them.
//!
//! A device the door paired holds no capability. It keeps the door's four
//! reads and nothing else, until its owner pairs it again with a gateway
//! offer. Scope checks run here, before any socket opens.

use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::pairing::Device;

/// One thing a device may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read layouts, frames, chat, the fleet and HQ.
    Observe,
    /// Answer an open question.
    Answer,
    /// Send a message to an agent.
    Message,
    /// Start and stop agents.
    Launch,
    /// Type into a pane.
    Terminal,
    /// Answer a permission prompt.
    Approve,
    /// Pair and revoke devices.
    ManageDevices,
}

impl Capability {
    pub const ALL: [Self; 7] = [
        Self::Observe,
        Self::Answer,
        Self::Message,
        Self::Launch,
        Self::Terminal,
        Self::Approve,
        Self::ManageDevices,
    ];

    /// The word the store, the audit trail and `--grant` use.
    pub fn word(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Answer => "answer",
            Self::Message => "message",
            Self::Launch => "launch",
            Self::Terminal => "terminal",
            Self::Approve => "approve",
            Self::ManageDevices => "manage_devices",
        }
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

/// A word no grant or scope answers to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadGrant {
    #[error("unknown capability {0:?}; one of observe, answer, message, launch, terminal, approve, manage_devices")]
    Capability(String),
    #[error("unknown scope {0:?}; use *, project:<id or repo root>, folder:<absolute path> or session:<mux session>")]
    Scope(String),
}

impl FromStr for Capability {
    type Err = BadGrant;

    fn from_str(word: &str) -> Result<Self, BadGrant> {
        Self::ALL
            .into_iter()
            .find(|c| c.word() == word)
            .ok_or_else(|| BadGrant::Capability(word.to_string()))
    }
}

/// Where a device may use its capabilities. On disk and on the command line
/// it is one string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Scope {
    /// The whole machine.
    All,
    /// One project, by the id its config declares or by its repo root.
    Project(String),
    /// One folder and everything under it.
    Folder(String),
    /// One mux session, by name.
    Session(String),
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::All => f.write_str("*"),
            Self::Project(p) => write!(f, "project:{p}"),
            Self::Folder(p) => write!(f, "folder:{p}"),
            Self::Session(s) => write!(f, "session:{s}"),
        }
    }
}

impl FromStr for Scope {
    type Err = BadGrant;

    fn from_str(text: &str) -> Result<Self, BadGrant> {
        if text == "*" {
            return Ok(Self::All);
        }
        let bad = || BadGrant::Scope(text.to_string());
        let (kind, name) = text.split_once(':').ok_or_else(bad)?;
        match kind {
            _ if name.is_empty() => Err(bad()),
            "project" => Ok(Self::Project(name.to_string())),
            // A relative folder would match nothing, silently.
            "folder" if Path::new(name).is_absolute() => Ok(Self::Folder(name.to_string())),
            "session" => Ok(Self::Session(name.to_string())),
            _ => Err(bad()),
        }
    }
}

impl TryFrom<String> for Scope {
    type Error = BadGrant;

    fn try_from(text: String) -> Result<Self, BadGrant> {
        text.parse()
    }
}

impl From<Scope> for String {
    fn from(scope: Scope) -> Self {
        scope.to_string()
    }
}

/// What one pairing hands a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub capabilities: Vec<Capability>,
    pub scopes: Vec<Scope>,
}

/// Where a chat session runs, read from its registry row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub project_root: String,
    pub project_id: Option<String>,
    pub folder: String,
    /// The mux session its pane sits in.
    pub session: Option<String>,
}

/// What one request reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A whole mux session. It can hold panes of many projects, so only a
    /// `*` or a matching `session:` scope covers it.
    MuxSession(String),
    /// One chat transcript. `place` is None when no registry row names it.
    Chat { key: String, place: Option<Place> },
    /// A read that spans the machine: the fleet methods and HQ.
    Machine(&'static str),
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MuxSession(s) => write!(f, "mux session {s}"),
            Self::Chat { key, .. } => write!(f, "chat {key}"),
            Self::Machine(what) => write!(f, "{what} (machine-wide)"),
        }
    }
}

impl Scope {
    fn covers(&self, target: &Target) -> bool {
        let place = match target {
            Target::Chat { place, .. } => place.as_ref(),
            Target::MuxSession(_) | Target::Machine(_) => None,
        };
        match self {
            Self::All => true,
            Self::Session(own) => match target {
                Target::MuxSession(s) => s == own,
                _ => place.and_then(|p| p.session.as_ref()) == Some(own),
            },
            Self::Project(own) => {
                place.is_some_and(|p| p.project_root == *own || p.project_id.as_ref() == Some(own))
            }
            // Path::starts_with compares whole components, so /a/bc is
            // outside folder:/a/b.
            Self::Folder(own) => place.is_some_and(|p| Path::new(&p.folder).starts_with(own)),
        }
    }
}

/// Why a paired device may not do one thing. Its text goes to the device,
/// so it names no local path the device did not send.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantRefusal {
    #[error("this device lacks the {0} capability; pair it again with `fno config remote pair --grant {0}`")]
    Lacks(Capability),
    #[error("{target} is outside this device's scope")]
    OutOfScope { target: String },
}

/// Whether `device` may use `need` on `target`.
pub fn decide(device: &Device, need: Capability, target: &Target) -> Result<(), GrantRefusal> {
    if !device.capabilities.contains(&need) {
        return Err(GrantRefusal::Lacks(need));
    }
    if !device.scopes.iter().any(|s| s.covers(target)) {
        return Err(GrantRefusal::OutOfScope {
            target: target.to_string(),
        });
    }
    Ok(())
}
