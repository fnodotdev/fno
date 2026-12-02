//! What a forced spawn passed. `--force` passes the soft limits and never the
//! RAM floor. This module words the one line a forced spawn prints.

use std::path::Path;

use crate::spawn_gate::{check_cpu_axis, footprint_cause_raw, slot_reading, NOTE};

/// The line for a forced spawn: each soft limit it passed, then the cap the
/// loop reads. `provider` names a lane cap the spawn passed, when it did.
pub(crate) fn report(
    registry_path: &Path,
    config_cwd: &Path,
    prefetched: Option<&str>,
    probe_err: Option<&str>,
    provider: Option<String>,
) -> String {
    let learned = crate::capacity::effective_for(config_cwd);
    let mut warnings = Vec::new();
    let (live, reservations) = slot_reading(registry_path, &mut warnings);
    let slots = live.len() + reservations.len();
    let mut passed = Vec::new();
    if slots >= learned.cap {
        passed.push(format!("the slot cap, {slots} live of {}", learned.cap));
    }
    passed.extend(provider);
    let cpu = check_cpu_axis(prefetched, probe_err);
    if cpu.verdict == "hold" {
        passed.push(format!("the fleet CPU hold ({})", cpu.reason));
    }
    let tail = match passed.is_empty() {
        true => "no soft limit was in the way".to_string(),
        false => format!("passed {}", passed.join(", ")),
    };
    format!(
        "{NOTE} forced (--force): {tail}. {}. The RAM floor still applies.",
        learned.clause()
    )
}

/// [`report`] for a caller that has not read the footprint probe yet.
pub(crate) fn report_probing(registry_path: &Path, config_cwd: &Path) -> String {
    let (raw, why) = match footprint_cause_raw() {
        Ok(raw) => (Some(raw), None),
        Err(why) => (None, Some(why)),
    };
    report(
        registry_path,
        config_cwd,
        raw.as_deref(),
        why.as_deref(),
        None,
    )
}

#[cfg(test)]
#[path = "spawn_gate_forced_tests.rs"]
mod tests;
