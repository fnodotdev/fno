//! The remote audit trail: one JSON line per pairing, revoke, session open
//! and refusal, for the door and the gateway alike. It never holds a key, a
//! secret or a payload.
//!
//! Any tailnet peer can cause a refusal row, so the file is capped: at
//! [`ROTATE_BYTES`] it moves to `audit.jsonl.1`, over the one before it.

use std::io::Write;

use serde::{Deserialize, Serialize};

use super::grant::Capability;
use super::pairing::{self, PairError, Transport};
use crate::paths::{self, AgentsHome};

const ROTATE_BYTES: u64 = 8 * 1024 * 1024;
/// A reason can quote what the device sent, so its length is bounded.
const REASON_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Refused,
}

/// One row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub ts: u64,
    pub transport: Transport,
    /// None for the owner's own act on this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub result: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Entry {
    /// An `ok` row for `action`, stamped now.
    pub fn new(transport: Transport, action: &str) -> Self {
        Self {
            ts: pairing::now_unix(),
            transport,
            device: None,
            action: action.to_string(),
            capability: None,
            target: None,
            result: Outcome::Ok,
            reason: None,
        }
    }

    pub fn device(mut self, id: &str) -> Self {
        self.device = Some(id.to_string());
        self
    }

    pub fn needs(mut self, capability: Capability) -> Self {
        self.capability = Some(capability);
        self
    }

    pub fn target(mut self, target: impl std::fmt::Display) -> Self {
        self.target = Some(target.to_string().chars().take(REASON_CHARS).collect());
        self
    }

    pub fn refused(mut self, reason: &str) -> Self {
        self.result = Outcome::Refused;
        self.reason = Some(reason.chars().take(REASON_CHARS).collect());
        self
    }
}

/// Append one row under the remote lock. Never call this from inside
/// [`pairing::with_store`]: both take that lock.
pub fn append(home: &AgentsHome, entry: &Entry) -> Result<(), PairError> {
    let _lock = pairing::lock_remote(home)?;
    let path = home.remote_audit_jsonl();
    let io = |source| PairError::Io {
        path: path.display().to_string(),
        source,
    };
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= ROTATE_BYTES) {
        std::fs::rename(&path, path.with_extension("jsonl.1")).map_err(io)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(io)?;
    paths::set_file_mode_0600(&path).map_err(io)?;
    let mut line = serde_json::to_vec(entry).expect("an audit row serializes");
    line.push(b'\n');
    file.write_all(&line).map_err(io)
}

/// [`append`], with a failure on stderr: a full disk must not turn a refusal
/// into an answer, nor lock the owner out of a revoke.
pub fn record(home: &AgentsHome, entry: &Entry) {
    if let Err(e) = append(home, entry) {
        eprintln!("fno remote: audit row {}: {e}", entry.action);
    }
}
