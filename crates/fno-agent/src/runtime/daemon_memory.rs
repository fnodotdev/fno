//! The daemon's own memory, read at every 5 s fleet tick, and the warm-up
//! gate that lets the fleet arms first fire one per tick.
//!
//! `machine_sample` already records the daemon's footprint and lifetime peak
//! every 300 s. That grain cannot name the arm behind a step: footprint moves
//! by a GB inside one sample. This arm reads the same counters each tick and
//! writes a `daemon_memory_step` row when footprint or peak rose by
//! [`STEP_BYTES`]. During warm-up only one arm first-fires per tick, so a
//! step row names the arm that made it.
//!
//! Footprint, never resident size, is the honest reading: libmalloc's nano
//! zone keeps freed pages resident until the kernel needs them, and
//! `malloc_zone_pressure_relief` returns none of them (measured 2026-11-29:
//! 35,029 relief passes, zero cut resident size). The daemon binary turns the
//! nano zone off at launch instead (`bin/daemon.rs`).

use crate::paths::AgentsHome;
use serde_json::{json, Value};

const MIB: u64 = 1024 * 1024;

/// A rise this large between two ticks writes a step row.
pub const STEP_BYTES: u64 = 64 * MIB;

/// One reading of a process's memory, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sample {
    /// `ri_phys_footprint`: dirty and compressed pages the process owns.
    pub footprint: u64,
    /// `ri_lifetime_max_phys_footprint`: the kernel's high-water mark.
    pub peak: u64,
    /// `ri_resident_size`: what `ps -o rss` reports.
    pub resident: u64,
}

/// The memory a long-lived daemon may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bound {
    pub footprint: u64,
    pub peak: u64,
    pub resident: u64,
}

pub const BOUND: Bound = Bound {
    footprint: 512 * MIB,
    peak: 1024 * MIB,
    resident: 1536 * MIB,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Within,
    Over {
        field: &'static str,
        value: u64,
        limit: u64,
    },
}

/// The first field of `sample` over its limit, in footprint, peak, resident
/// order.
pub fn verdict(sample: Sample, bound: Bound) -> Verdict {
    [
        ("phys_footprint", sample.footprint, bound.footprint),
        ("phys_footprint_peak", sample.peak, bound.peak),
        ("rss", sample.resident, bound.resident),
    ]
    .into_iter()
    .find(|(_, value, limit)| value > limit)
    .map_or(Verdict::Within, |(field, value, limit)| Verdict::Over {
        field,
        value,
        limit,
    })
}

/// The memory of `pid`, or `None` for a pid that exited, one this user
/// cannot read, or a platform with no `proc_pid_rusage`.
pub fn read_pid(pid: u32) -> Option<Sample> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: rusage_info_v4 is a plain C struct of integers, so the
        // all-zero bit pattern is a valid value.
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        // The prototype says `rusage_info_t *`, but the kernel copies the
        // whole struct to that address. Pass the struct itself: the address
        // of a pointer local lets 296 bytes overwrite the saved registers.
        // SAFETY: `info` is a live, writable RUSAGE_INFO_V4 struct, the size
        // the flavor tells the kernel to copy.
        let result = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V4,
                (&mut info as *mut libc::rusage_info_v4).cast(),
            )
        };
        (result == 0).then_some(Sample {
            footprint: info.ri_phys_footprint,
            peak: info.ri_lifetime_max_phys_footprint,
            resident: info.ri_resident_size,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

/// True when footprint or peak rose by [`STEP_BYTES`] or more.
fn stepped(before: Sample, now: Sample) -> bool {
    now.footprint >= before.footprint.saturating_add(STEP_BYTES)
        || now.peak >= before.peak.saturating_add(STEP_BYTES)
}

fn mb(bytes: u64) -> u64 {
    bytes / MIB
}

/// The step row's data. `first_fired` is the arm that first fired in the
/// tick before this reading; `null` on the first reading means the step
/// came from startup work before any arm ran. `over` names the first field
/// past [`BOUND`] and is absent while every field is within it.
fn step_row(before: Sample, now: Sample, first_fired: Option<&str>) -> Value {
    let row = json!({
        "footprint_mb_before": mb(before.footprint),
        "footprint_mb": mb(now.footprint),
        "peak_mb_before": mb(before.peak),
        "peak_mb": mb(now.peak),
        "rss_mb": mb(now.resident),
        "first_fired": first_fired,
    });
    let Verdict::Over {
        field,
        value,
        limit,
    } = verdict(now, BOUND)
    else {
        return row;
    };
    let mut fields = match row {
        Value::Object(fields) => fields,
        other => return other,
    };
    fields.insert(
        "over".to_string(),
        json!({"field": field, "value_mb": mb(value), "limit_mb": mb(limit)}),
    );
    Value::Object(fields)
}

/// The previous tick's reading. The first reading compares against zero, so
/// startup work before the first tick writes one row when it was large.
#[derive(Default)]
pub struct Arm {
    last: Option<Sample>,
}

/// Read this process and write a step row when the reading rose. A platform
/// with no reading writes nothing and keeps no state. The read is one
/// syscall; the append goes off the select loop, because a step lands in a
/// burst, when other arms hold the events store.
pub fn maybe_tick(arm: &mut Arm, home: &AgentsHome, first_fired: Option<&str>) {
    let Some(row) = step(arm, read_pid(std::process::id()), first_fired) else {
        return;
    };
    let events = home.events_jsonl();
    tokio::task::spawn_blocking(move || {
        if let Err(error) =
            crate::events::EventEmitter::new(events, "daemon").emit("daemon_memory_step", &row)
        {
            eprintln!("fno-agent-daemon: daemon_memory_step not recorded: {error}");
        }
    });
}

/// The step row owed for `reading`, if any, with the reading kept for the
/// next tick.
fn step(arm: &mut Arm, reading: Option<Sample>, first_fired: Option<&str>) -> Option<Value> {
    let now = reading?;
    let before = arm.last.replace(now).unwrap_or_default();
    stepped(before, now).then(|| step_row(before, now, first_fired))
}

/// Warm-up admission for the fleet arms: on tick `t` the arms in slots
/// `0..=t` run, so arm `k` first fires on tick `k` and no two arms first fire
/// in one tick. Once every slot is reached, every arm runs every tick.
pub struct Warmup {
    tick: u64,
    slot: u64,
    first: Option<&'static str>,
}

impl Warmup {
    pub fn new(tick: u64) -> Self {
        Self {
            tick,
            slot: 0,
            first: None,
        }
    }

    /// Whether the next arm in call order runs on this tick.
    pub fn admit(&mut self, arm: &'static str) -> bool {
        let slot = self.slot;
        self.slot += 1;
        if slot == self.tick {
            self.first = Some(arm);
        }
        slot <= self.tick
    }

    /// The arm whose first fire landed on this tick, if any.
    pub fn first_fired(&self) -> Option<&'static str> {
        self.first
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[path = "daemon_memory_tests.rs"]
mod tests;
