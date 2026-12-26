//! What physical memory the pane stack, the daemon, the fleet and the Claude
//! spare pool hold: `ri_phys_footprint`, never summed RSS, which counts each
//! shared page once per process. Contract: docs/architecture/machine-footprint.md.

use crate::census::ProcRow;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The physical footprint of `pid` now and the kernel's lifetime peak, in
/// bytes. `None` for a pid that exited or that this user cannot read.
pub fn phys_footprint(pid: u32) -> Option<(u64, u64)> {
    crate::daemon_memory::read_pid(pid).map(|sample| (sample.footprint, sample.peak))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Server,
    Client,
    Keeper,
    Daemon,
    SparePool,
}

/// The group a process row belongs to, from argv[0]'s basename and the
/// nested lane argv. Never a substring scan: a session whose prompt names
/// `--server` is a session.
pub fn classify(command: &str) -> Option<Group> {
    let argv: Vec<&str> = command.split_whitespace().collect();
    let bin = argv.first()?.rsplit('/').next().unwrap_or_default();
    let first = argv.get(1).copied();
    match bin {
        "fno" if first == Some("--server") => Some(Group::Server),
        // An attached client is bare `fno`, `fno --session <name>` or
        // `fno mux attach ...`; every other `fno` argv is a short CLI call.
        "fno"
            if first.is_none()
                || first == Some("--session")
                || (first == Some("mux") && argv.get(2) == Some(&"attach")) =>
        {
            Some(Group::Client)
        }
        // The keeper and daemon lanes ride the fno image at the nested lane
        // argv; `--pane` stays the pane keeper's marker.
        "fno"
            if argv.get(1..5) == Some(&["agent", "internal", "runtime", "worker"][..])
                && argv.get(5) == Some(&"--pane") =>
        {
            Some(Group::Keeper)
        }
        "fno" if argv.get(1..5) == Some(&["agent", "internal", "runtime", "daemon"][..]) => {
            Some(Group::Daemon)
        }
        // The shapes `footprint.is_claude_spare_pool` counts, so the memory
        // line and the spare-pool process count name the same processes.
        "claude"
            if matches!(
                first,
                Some("bg-spare" | "bg-pty-host" | "--bg-spare" | "--bg-pty-host")
            ) && !spare_claimed(&argv) =>
        {
            Some(Group::SparePool)
        }
        _ => None,
    }
}

/// True when a pool-shaped argv belongs to a claimed session: Claude Code
/// removes a spare's claim socket (the token after its last `--bg-spare`,
/// on the pty host's argv too) when a session takes the spare, and the
/// process keeps the pre-warm argv. Measured 2026-10-22: 29 of 30 live
/// `bg-spare` processes had no socket, and each was a working session. An
/// argv with no socket token keeps its pool reading.
pub fn spare_claimed(argv: &[&str]) -> bool {
    argv.iter()
        .rposition(|t| *t == "bg-spare" || *t == "--bg-spare")
        .and_then(|at| argv.get(at + 1))
        .filter(|sock| sock.ends_with(".claim.sock"))
        .is_some_and(|sock| !std::path::Path::new(sock).exists())
}

#[derive(Debug, Default, Clone, Copy)]
struct Sum {
    procs: u64,
    bytes: u64,
    peak: u64,
    unread: u64,
}

impl Sum {
    fn add(&mut self, reading: Option<(u64, u64)>) {
        self.procs += 1;
        match reading {
            Some((now, peak)) => {
                self.bytes = self.bytes.saturating_add(now);
                self.peak = self.peak.max(peak);
            }
            None => self.unread += 1,
        }
    }

    fn mb(&self) -> f64 {
        self.bytes as f64 / 1024.0 / 1024.0
    }
}

/// The reading over `rows`, with `fleet` the pids the live sessions own.
/// `read` is the per-pid reader; tests pass a fixed one.
pub fn group_reading(
    rows: &[ProcRow],
    fleet: &HashSet<u32>,
    read: impl Fn(u32) -> Option<(u64, u64)>,
) -> Value {
    let (mut server, mut client, mut keepers) = (Sum::default(), Sum::default(), Sum::default());
    let (mut daemon, mut spare, mut fleet_sum) = (Sum::default(), Sum::default(), Sum::default());
    let mut daemon_pid = None;
    for row in rows {
        // A pid a live session owns is fleet even while it still wears its
        // claimed spare's bg-spare argv.
        let group = classify(&row.command)
            .filter(|group| !(*group == Group::SparePool && fleet.contains(&row.pid)));
        let sum = match group {
            Some(Group::Server) => &mut server,
            Some(Group::Client) => &mut client,
            Some(Group::Keeper) => &mut keepers,
            Some(Group::Daemon) => {
                daemon_pid.get_or_insert(row.pid);
                &mut daemon
            }
            Some(Group::SparePool) => &mut spare,
            None if fleet.contains(&row.pid) => &mut fleet_sum,
            None => continue,
        };
        sum.add(read(row.pid));
    }
    let stack_mb = server.mb() + client.mb() + keepers.mb();
    let per_pane = (keepers.procs > 0).then(|| stack_mb / keepers.procs as f64);
    let unread: u64 = [server, client, keepers, daemon, spare, fleet_sum]
        .iter()
        .map(|sum| sum.unread)
        .sum();
    let mut line = format!(
        "memory (physical footprint): pane stack {stack_mb:.0} MB for {} panes{} \
         (server {:.0}, clients {:.0}, keepers {:.0}); daemon {}; fleet {:.0} MB in {} processes; \
         claude spare pool {:.0} MB in {} processes (not fleet)",
        keepers.procs,
        per_pane.map_or_else(String::new, |mb| format!(", {mb:.0} MB a pane")),
        server.mb(),
        client.mb(),
        keepers.mb(),
        if daemon.procs == 0 {
            "not running".to_string()
        } else {
            format!(
                "{:.0} MB, peak {:.0} MB",
                daemon.mb(),
                daemon.peak as f64 / 1024.0 / 1024.0
            )
        },
        fleet_sum.mb(),
        fleet_sum.procs,
        spare.mb(),
        spare.procs,
    );
    if unread > 0 {
        line.push_str(&format!("; {unread} processes unreadable, not counted"));
    }
    json!({
        "basis": "phys_footprint",
        "pane_stack": {
            "mb": stack_mb,
            "server_mb": server.mb(),
            "client_mb": client.mb(),
            "clients": client.procs,
            "keeper_mb": keepers.mb(),
            "panes": keepers.procs,
            "per_pane_mb": per_pane,
        },
        "daemon": {
            "pid": daemon_pid,
            "mb": (daemon.procs > 0).then(|| daemon.mb()),
            "peak_mb": (daemon.procs > 0).then(|| daemon.peak as f64 / 1024.0 / 1024.0),
        },
        "fleet": { "mb": fleet_sum.mb(), "procs": fleet_sum.procs },
        "spare_pool": { "mb": spare.mb(), "procs": spare.procs },
        "unread": unread,
        "line": line,
    })
}

/// The live reading: the fleet is every pid a live registry session owns.
pub fn reading(home: &crate::paths::AgentsHome, rows: &[ProcRow]) -> Value {
    reading_for(rows, &crate::session_cost::session_roots(home, rows))
}

/// The same reading over roots the caller already resolved.
pub fn reading_for(rows: &[ProcRow], roots: &[crate::session_cost::SessionRoot]) -> Value {
    if !cfg!(target_os = "macos") {
        return json!({
            "basis": "unavailable",
            "line": "memory: unavailable (physical footprint is read on macOS only)",
        });
    }
    let fleet = crate::session_cost::owned_pids(rows, roots);
    group_reading(rows, &fleet, phys_footprint)
}

#[cfg(test)]
#[path = "memory_groups_tests.rs"]
mod tests;
