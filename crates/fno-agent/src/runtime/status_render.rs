//! The `fno-agent status` render cluster, moved byte for byte out of `bin/
//! client.rs` (the file sat at 4,995 of the 5,000-line budget; the family
//! doors were about to land there). The arms readout, the attention set, the
//! degraded payload, and the human render; `run_status` in client.rs calls
//! them through `crate::status_render`.

use serde_json::{json, Value};

use crate::paths::AgentsHome;
use crate::runtime::arm_pass::served::{self, JobPass};
use crate::spawn_gate::machine_reading_notes;

/// The control-plane arms rows from the arm journals plus the pr_watch tick
/// trace the readout's cause rules consult.
/// The reader's `now`, one place for the served and local folds.
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn arms_readout(
    home: &AgentsHome,
) -> (
    Vec<crate::tick_ledger::ArmStatus>,
    crate::tick_ledger::TickTrace,
) {
    let now_unix = now_unix();
    // The journal list is owned by tick_ledger::journals, so the readout
    // and the arm_watch fold the same files and cannot drift.
    let journals = crate::tick_ledger::journals(home);
    let arms = crate::tick_ledger::read_arms_starved(&journals, now_unix);
    let trace = crate::tick_ledger::read_tick_trace_live(&journals, &arms, now_unix);
    (arms, trace)
}

/// The Rust-owned attention set: rows needing operator attention (unobserved,
/// stale, or failing), selected by the one predicate in `tick_ledger`. The
/// Python doctor consumes this list as its `red` set and never re-derives the
/// verdict from the legacy booleans.
pub fn arms_attention(
    arms: &[crate::tick_ledger::ArmStatus],
) -> Vec<crate::tick_ledger::ArmStatus> {
    arms.iter()
        .filter(|r| crate::tick_ledger::needs_attention(r))
        .cloned()
        .collect()
}

/// The degraded status payload (daemon down or unreachable): the arms readout
/// stands on its own, carrying both the full row list and the Rust-owned
/// attention set, so a daemon's health never changes the payload schema.
pub fn degraded_status_payload(home: &AgentsHome, arms: &[crate::tick_ledger::ArmStatus]) -> Value {
    json!({
        "schema_version": 1,
        "daemon": null,
        "arms": arms,
        "arms_attention": arms_attention(arms),
        "background_band": crate::priority_band::status_value(home, None),
        "stuck_work": crate::stuck_work::status_value(
            &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        ),
    })
}

/// The arms + trace for a status run whose daemon answered: the daemon's
/// served fold when the payload carries one that describes this reader's
/// journals (and its schema is understood), the local journal fold
/// otherwise. One assembly for the up-path; the degraded paths (daemon
/// down/unreachable) fold locally through [`arms_readout`].
pub fn arms_for_status(
    home: &AgentsHome,
    result: &Value,
) -> (
    Vec<crate::tick_ledger::ArmStatus>,
    crate::tick_ledger::TickTrace,
) {
    let (mut arms, trace) = folded_arms(home, result);
    if let Some(passes) = result
        .pointer("/arm_passes")
        .and_then(|v| serde_json::from_value::<Vec<JobPass>>(v.clone()).ok())
    {
        served::overlay(&mut arms, &passes);
    }
    (arms, trace)
}

fn folded_arms(
    home: &AgentsHome,
    result: &Value,
) -> (
    Vec<crate::tick_ledger::ArmStatus>,
    crate::tick_ledger::TickTrace,
) {
    if let Some(fold) = result
        .get("arms_fold")
        .and_then(|v| serde_json::from_value::<crate::tick_ledger::ArmFoldServed>(v.clone()).ok())
    {
        let now = now_unix();
        if let Some(assembled) = crate::tick_ledger::arms_from_served(&fold, home, now) {
            return assembled;
        }
    }
    arms_readout(home)
}

/// The human render: one owned line per arm (red rows first-class), then the
/// daemon block the JSON payload carries. `explain` filled every row's
/// `line`, so the render prints them without re-formatting.
pub fn print_status_human(result: &Value, arms: &[crate::tick_ledger::ArmStatus]) {
    println!("control-plane arms:");
    for arm in arms {
        println!("  {}", arm.line);
    }
    // The readout teaches its own detail command (the loops table).
    println!("  loop detail: fno agent loop control table");
    if let Some(stuck) = result.get("stuck_work") {
        for line in crate::stuck_work::render_lines(stuck) {
            println!("{line}");
        }
    }
    let Some(daemon) = result.get("daemon").and_then(Value::as_object) else {
        return;
    };
    let state = daemon.get("state").and_then(Value::as_str).unwrap_or("?");
    let pid = daemon.get("pid").and_then(Value::as_u64);
    let uptime = daemon.get("uptime_secs").and_then(Value::as_u64);
    println!(
        "daemon: {state}{}{}",
        pid.map(|p| format!(" pid={p}")).unwrap_or_default(),
        uptime
            .map(|u| format!(" uptime={}s", u))
            .unwrap_or_default(),
    );
    #[derive(serde::Deserialize)]
    struct CpuEnvelope {
        cpu: Option<CpuStatus>,
    }
    if let Some(cpu) = result
        .pointer("/daemon")
        .and_then(|value| serde_json::from_value::<CpuEnvelope>(value.clone()).ok())
        .and_then(|value| value.cpu)
    {
        println!("{}", cpu_line(&cpu));
    }
    if let Some(agents) = result.get("agents").and_then(Value::as_object) {
        println!(
            "agents: total={} by_status={}",
            agents.get("total").and_then(Value::as_u64).unwrap_or(0),
            agents
                .get("by_status")
                .map(|s| s.to_string())
                .unwrap_or_else(|| "{}".into())
        );
    }
    // Best-effort: a machine footprint cannot be read prints no line
    // rather than a stale or fabricated one. The keeper note names the path
    // the live store keeper runs from, beside the footer (AC13).
    let (machine_line, keeper_note) = machine_reading_notes();
    if let Some(line) = machine_line {
        println!("machine: {line}");
    }
    if let Some(note) = keeper_note {
        println!("{note}");
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct JobCpu {
    pub name: String,
    pub cores: Option<f64>,
    pub launches: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CpuStatus {
    pub cores: f64,
    #[serde(default)]
    pub window_seconds: f64,
    #[serde(default)]
    pub jobs: Vec<JobCpu>,
    #[serde(default)]
    pub alarm: Option<String>,
    pub lifetime: f64,
    pub graph_read_cpu_ns: Option<u64>,
    pub children: f64,
    pub wake: f64,
    pub background: f64,
    #[serde(default)]
    pub exact_background: f64,
    pub other: f64,
    pub top: Vec<(String, f64)>,
    pub slowed: Vec<(String, f64, f64)>,
}

pub(crate) fn cpu_line(cpu: &CpuStatus) -> String {
    let top = cpu
        .top
        .iter()
        .map(|(name, rate)| format!("{name} {rate:.2}"))
        .collect::<Vec<_>>()
        .join(", ");
    let slowed = cpu
        .slowed
        .iter()
        .map(|(name, interval, gap)| format!("{name} {interval:.0}s->{gap:.0}s"))
        .collect::<Vec<_>>()
        .join(", ");
    let alarm = cpu.alarm.as_deref().unwrap_or("clear or still measuring");
    format!("cpu: {:.2} cores (target 0.40) wake {:.2} background {:.2} exact {:.2} other {:.2} children {:.2} top {top} slowed {slowed} alarm {alarm}", cpu.cores, cpu.wake, cpu.background, cpu.exact_background, cpu.other, cpu.children)
}

#[cfg(test)]
mod cpu_tests {
    use super::*;

    #[test]
    fn cpu_line_reports_lanes_children_and_delayed_arms() {
        let cpu = CpuStatus {
            cores: 0.38,
            window_seconds: 600.0,
            jobs: (0..6)
                .map(|i| JobCpu {
                    name: format!("job{i}"),
                    cores: Some(0.01),
                    launches: Some(i),
                })
                .collect(),
            alarm: Some("over target for 30m".into()),
            lifetime: 0.39,
            graph_read_cpu_ns: Some(1_500_000),
            children: 0.90,
            wake: 0.21,
            background: 0.10,
            exact_background: 0.03,
            other: 0.04,
            top: vec![("codex_watch".into(), 0.08)],
            slowed: vec![("retirement_sweep".into(), 300.0, 1140.0)],
        };
        let serialized = serde_json::to_value(&cpu).unwrap();
        let restored: CpuStatus = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.jobs.len(), 6);
        assert_eq!(restored.jobs.get(5).unwrap().launches, Some(5));
        let line = cpu_line(&cpu);
        assert!(!line.contains("job5"));
        assert!(line.contains("0.38 cores (target 0.40)"));
        assert!(line.contains("wake 0.21 background 0.10 exact 0.03 other 0.04 children 0.90"));
        assert!(line.contains("top codex_watch 0.08"));
        assert!(line.contains("slowed retirement_sweep 300s->1140s"));
        assert!(line.contains("alarm over target for 30m"));
    }
}
