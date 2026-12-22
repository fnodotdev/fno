//! Durable at-most-once admission for device writes.
use super::pairing::{self, PairError};
use crate::paths::AgentsHome;
use fno_proto::session_link::{ActReply, GatewayAct};
use serde::{Deserialize, Serialize};

const KEEP: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error(transparent)]
    Store(#[from] PairError),
    #[error("unreadable act ledger: {0}")]
    Json(#[from] serde_json::Error),
    #[error("request id was used with a different body")]
    Changed,
    #[error("request has no started ledger row")]
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Begin {
    Run,
    Replay(ActReply),
}

#[derive(Serialize, Deserialize)]
struct Row {
    device: String,
    id: String,
    digest: String,
    state: State,
}
#[derive(Serialize, Deserialize)]
enum State {
    Started,
    Finished { at: u64, reply: ActReply },
}

fn saved_reply(
    rows: &[Row],
    device: &str,
    id: &str,
    digest: &str,
    now: u64,
) -> Result<Option<ActReply>, LedgerError> {
    let Some(row) = rows.iter().find(|r| {
        r.device == device
            && r.id == id
            && !matches!(&r.state, State::Finished {at, ..} if now.saturating_sub(*at) > KEEP)
    }) else {
        return Ok(None);
    };
    if row.digest != digest {
        return Err(LedgerError::Changed);
    }
    Ok(Some(match &row.state {
        State::Started => ActReply::Unknown,
        State::Finished { reply, .. } => reply.clone(),
    }))
}

/// Read a durable receipt before resolving a target that may already have closed.
pub fn replay(
    home: &AgentsHome,
    device: &str,
    id: &str,
    act: &GatewayAct,
    now: u64,
) -> Result<Option<ActReply>, LedgerError> {
    let digest = digest(act)?;
    let _lock = pairing::lock_remote(home)?;
    saved_reply(&load(home)?, device, id, &digest, now)
}

fn digest(act: &GatewayAct) -> Result<String, LedgerError> {
    Ok(blake3::hash(&serde_json::to_vec(act)?).to_hex().to_string())
}

fn load(home: &AgentsHome) -> Result<Vec<Row>, LedgerError> {
    match pairing::read_private(&home.remote_ledger_json())? {
        None => Ok(Vec::new()),
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
    }
}
fn save(home: &AgentsHome, rows: &[Row]) -> Result<(), LedgerError> {
    pairing::write_private(&home.remote_ledger_json(), &serde_json::to_vec(rows)?)?;
    Ok(())
}

/// The lock covers admission and durable persistence, never execution or audit.
pub fn begin(
    home: &AgentsHome,
    device: &str,
    id: &str,
    act: &GatewayAct,
    now: u64,
) -> Result<Begin, LedgerError> {
    let digest = digest(act)?;
    let _lock = pairing::lock_remote(home)?;
    let mut rows = load(home)?;
    rows.retain(
        |r| !matches!(&r.state, State::Finished { at, .. } if now.saturating_sub(*at) > KEEP),
    );
    if let Some(reply) = saved_reply(&rows, device, id, &digest, now)? {
        return Ok(Begin::Replay(reply));
    }
    rows.push(Row {
        device: device.into(),
        id: id.into(),
        digest,
        state: State::Started,
    });
    save(home, &rows)?;
    Ok(Begin::Run)
}

pub fn finish(
    home: &AgentsHome,
    device: &str,
    id: &str,
    act: &GatewayAct,
    reply: &ActReply,
    now: u64,
) -> Result<(), LedgerError> {
    let digest = digest(act)?;
    let _lock = pairing::lock_remote(home)?;
    let mut rows = load(home)?;
    let row = rows
        .iter_mut()
        .find(|r| r.device == device && r.id == id)
        .ok_or(LedgerError::Missing)?;
    if row.digest != digest {
        return Err(LedgerError::Changed);
    }
    if matches!(reply, ActReply::Unknown) {
        return Ok(());
    }
    if matches!(row.state, State::Started) {
        row.state = State::Finished {
            at: now,
            reply: reply.clone(),
        };
        save(home, &rows)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_survive_reconnect_and_started_never_reexecutes() {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().to_path_buf());
        let act = fno_proto::session_link::GatewayAct::Answer {
            item: "q-test".into(),
            option: 2,
        };
        assert_eq!(replay(&home, "device", "request", &act, 1).unwrap(), None);
        assert_eq!(
            begin(&home, "device", "request", &act, 1).unwrap(),
            Begin::Run
        );
        assert_eq!(
            begin(&home, "device", "request", &act, 2).unwrap(),
            Begin::Replay(ActReply::Unknown)
        );
        let reply = ActReply::Refused {
            reason: "closed".into(),
        };
        finish(&home, "device", "request", &act, &reply, 3).unwrap();
        assert_eq!(
            begin(&home, "device", "request", &act, 4).unwrap(),
            Begin::Replay(reply.clone())
        );
        assert_eq!(
            replay(&home, "device", "request", &act, 4).unwrap(),
            Some(reply)
        );
        let changed = fno_proto::session_link::GatewayAct::Answer {
            item: "q-test".into(),
            option: 1,
        };
        assert!(matches!(
            begin(&home, "device", "request", &changed, 4),
            Err(LedgerError::Changed)
        ));
        assert!(matches!(
            replay(&home, "device", "request", &changed, 4),
            Err(LedgerError::Changed)
        ));
        assert_eq!(
            begin(&home, "device", "uncertain", &act, 4).unwrap(),
            Begin::Run
        );
        finish(&home, "device", "uncertain", &act, &ActReply::Unknown, 5).unwrap();
        assert_eq!(
            replay(&home, "device", "uncertain", &act, KEEP + 6).unwrap(),
            Some(ActReply::Unknown)
        );
        assert_eq!(
            replay(&home, "device", "request", &act, KEEP + 6).unwrap(),
            None
        );
    }
}
