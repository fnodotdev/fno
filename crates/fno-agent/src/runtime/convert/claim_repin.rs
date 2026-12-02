//! Carrying a session's claims across a writer change.
//!
//! The two handoff strategies stop one process and start another. A claim
//! pinned to the stopped pid reads STALE in that window, and a stale claim
//! is stealable - which is how a converted session loses its node to a
//! passing dispatcher halfway through its own conversion.
//!
//! So the claims move in two hops, and the daemon holds them in between:
//! re-pin to the daemon BEFORE the old writer stops, re-pin to the new
//! writer AFTER it is live. The daemon is alive for both hops, so at no
//! point is a live claim pinned to a dead process.
//!
//! Both hops are a same-holder re-acquire, which the claim store treats as
//! idempotent: the holder string never changes, so nothing is stolen and
//! nothing is released. Only the recorded pid moves.

use serde_json::Value;

/// One claim this session holds, reduced to what a re-pin needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldClaim {
    pub key: String,
    pub holder: String,
    pub pid: Option<u32>,
}

/// The claims to carry: every LIVE claim whose recorded pid is the writer
/// about to stop. A claim pinned to some other pid belongs to another
/// session and is never touched, and a claim with no pid has nothing to
/// re-pin.
///
/// Sound for the FIRST hop only. The pane child pid belongs to exactly one
/// session, so filtering by it selects that session's claims and no others.
/// The daemon pid does not: a codex thread parks its claims there for the
/// life of the session, and a concurrent conversion parks its own there
/// mid-move. So the second hop never calls this. It moves the exact set the
/// first hop returned, which is why [`repin_all`] takes a list rather than
/// a pid to search by.
pub fn claims_to_carry(rows: &Value, writer_pid: u32) -> Vec<HeldClaim> {
    let Some(rows) = rows.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let pid = u32::try_from(row.get("pid")?.as_u64()?).ok()?;
            if pid != writer_pid {
                return None;
            }
            Some(HeldClaim {
                key: row.get("key")?.as_str()?.to_string(),
                holder: row.get("holder")?.as_str()?.to_string(),
                pid: Some(pid),
            })
        })
        .collect()
}

/// Re-pin every claim to `pid`, under the SAME holder. Returns the keys
/// that could not be moved, in order.
///
/// A failure here is reported, never swallowed, and never retried blind: a
/// claim the conversion could not carry is one the operator must see, and
/// the caller's refusal names it. The re-pins that DID land stay landed -
/// undoing them would pin a live claim back to a process that is stopping.
pub fn repin_all(
    claims: &[HeldClaim],
    pid: u32,
    acquire: &dyn Fn(&str, &str, u32) -> Result<(), String>,
) -> Vec<(String, String)> {
    let mut failures = Vec::new();
    for claim in claims {
        if let Err(error) = acquire(&claim.key, &claim.holder, pid) {
            failures.push((claim.key.clone(), error));
        }
    }
    failures
}

/// The production re-pin: a same-holder acquire with an explicit pid.
pub fn repin(key: &str, holder: &str, pid: u32) -> Result<(), String> {
    match crate::claims::acquire(
        key,
        holder,
        crate::claims::AcquireOpts {
            pid: Some(pid),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Acquired(_) => Ok(()),
        // Another live holder took it while the conversion was mid-move.
        // That is a real loss, not a retryable hiccup: the caller reports
        // it rather than stealing the claim back.
        crate::claims::AcquireOutcome::HeldByOther { holder, .. } => {
            Err(format!("now held by {holder}"))
        }
        crate::claims::AcquireOutcome::Error(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "claim_repin_tests.rs"]
mod tests;
