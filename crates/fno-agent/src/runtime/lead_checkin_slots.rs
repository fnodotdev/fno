//! The check-in's slot answer: how many worker slots are free, who holds the
//! rest, and what frees one. Every figure is the spawn gate's own, read from
//! `fno agent admit status`, so the beat and a spawn cannot disagree.

use super::de::{GatePayload, Lane};

/// What the gate counted. `None` when it did not: a refusal ahead of the
/// count carries no slots, and an unreadable registry degrades the count to
/// zero held with no `dropped` tally. Neither may print as free slots.
struct Counted {
    free: u64,
    held: u64,
    cap: u64,
}

fn counted(gate: &GatePayload) -> Option<Counted> {
    gate.dropped.as_ref()?;
    Some(Counted {
        free: gate.headroom?,
        held: gate.slots?,
        cap: gate.effective?,
    })
}

/// The free slots of one lane: what its own cap leaves, never more than the
/// fleet has. A lane at its quota has none.
fn lane_free(lane: &Lane, fleet: Option<u64>) -> Option<u64> {
    let fleet = fleet?;
    if lane
        .quota
        .as_deref()
        .is_some_and(|q| q.starts_with("capped"))
    {
        return Some(0);
    }
    match lane.cap {
        Some(cap) => Some(cap.saturating_sub(lane.live?).min(fleet)),
        None => Some(fleet),
    }
}

/// One entry per provider lane: its free number first, then the count behind
/// it and the quota state.
pub(super) fn lanes_text(gate: &GatePayload) -> String {
    let fleet = counted(gate).map(|c| c.free);
    let rows: Vec<String> = gate
        .lanes
        .iter()
        .flatten()
        .filter(|(provider, _)| provider.as_str() != "quota_source")
        .map(|(provider, lane)| {
            let Some(live) = lane.live else {
                return format!("{provider} unknown");
            };
            let free = lane_free(lane, fleet).map_or("unknown".into(), |n| n.to_string());
            let cap = lane
                .cap
                .map_or("no lane cap".into(), |cap| format!("lane cap {cap}"));
            let quota = lane.quota.as_deref().unwrap_or("unmeasured");
            let blocked = if lane.quota_blocked.is_empty() {
                String::new()
            } else {
                format!(" blocked: {}", lane.quota_blocked.join(", "))
            };
            format!("{provider} {free} free ({live} live, {cap}) {quota}{blocked}")
        })
        .collect();
    if rows.is_empty() {
        return "unknown (lanes unreadable)".into();
    }
    rows.join(", ")
}

/// The `slots:` lines: the free number, the held count and the one cap in
/// force, then each holder and what frees a slot.
pub(super) fn slot_lines(gate: &GatePayload) -> Vec<String> {
    let Some(count) = counted(gate) else {
        let why = match gate.reason.as_deref() {
            Some(reason) => format!("the gate refused on {reason} before it counted"),
            None => "the gate could not read the registry".into(),
        };
        return vec![format!("slots: unknown ({why})")];
    };
    let hold = gate
        .headroom_note
        .as_deref()
        .map(|note| format!(" ({note})"))
        .unwrap_or_default();
    let cap = match gate.effective_ceiling {
        Some(ceiling) if count.cap < ceiling => {
            format!(
                "cap {} (in force under agents.max_live {ceiling})",
                count.cap
            )
        }
        _ => format!("cap {} (agents.max_live)", count.cap),
    };
    let mut lines = vec![format!(
        "slots: {} free{hold}, {} held, {cap}; {} lead(s) take none",
        count.free,
        count.held,
        gate.leads.unwrap_or(0)
    )];
    let holders: Vec<String> = gate
        .slot_rows
        .iter()
        .map(|row| {
            let name = row.name.as_deref().unwrap_or("unnamed");
            match (row.kind.as_deref(), row.node.as_deref()) {
                (Some("reservation"), _) => format!("{name} (reserved)"),
                (_, Some(node)) => format!("{name} on {node}"),
                _ => format!("{name} (no node)"),
            }
        })
        .collect();
    if !holders.is_empty() {
        lines.push(format!("  held by: {}", holders.join(", ")));
    }
    let done = gate
        .dropped
        .as_ref()
        .and_then(|dropped| dropped.reported_done)
        .unwrap_or(0);
    lines.push(format!(
        "  a held slot frees when its worker reports done or its session ends, a reserved one when its claim ends; {done} worker(s) reported done and hold none"
    ));
    lines
}

#[cfg(test)]
#[path = "lead_checkin_slots_tests.rs"]
mod tests;
