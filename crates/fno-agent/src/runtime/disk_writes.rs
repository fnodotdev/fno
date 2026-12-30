//! The disk-write meter: which process families write how many bytes on
//! this machine right now, and which vault paths they rewrite. The sibling
//! of [`spawn_rate_command`](crate::footprint_cause::spawn_rate_command):
//! a one-shot windowed reading, never a persisted history (ruling D3867
//! keeps the persistent sampler out of this node).
//!
//! Attribution walks per-pid cumulative write counters across the window's
//! ticks. A pid that leaves banks its last cumulative reading, its lifetime
//! total, the same unit the operator's ioreg hand-measurement used. Pid
//! reuse is proven by the `ri_proc_start_abstime` start-time token, never
//! inferred from counter state: a falling counter alone would credit a
//! recycled pid's heavier new occupant to the dead process. The counter
//! fallback covers a platform that reads the token as 0.
//!
//! The sampling surface is macOS-only (`proc_pid_rusage`). The pure
//! attribution layer compiles on every platform, gated
//! `any(macos, test)`, so the sum-pinned tests run in Linux CI too.

#[cfg(any(target_os = "macos", test))]
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "macos")]
use serde::Serialize;

#[cfg(target_os = "macos")]
use crate::census::{process_table, ProcRow};

#[cfg(target_os = "macos")]
pub(crate) const DISK_WRITES_WINDOW_MIN_S: u64 = 1;
#[cfg(target_os = "macos")]
pub(crate) const DISK_WRITES_WINDOW_MAX_S: u64 = 30;
#[cfg(target_os = "macos")]
pub(crate) const DISK_WRITES_WINDOW_DEFAULT_S: u64 = 5;
#[cfg(target_os = "macos")]
const DISK_WRITES_TICK: Duration = Duration::from_millis(250);
/// Obsidian's sick steady state measured 63 MB/min; the alarm floor sits
/// six times under it, at the level where churn is already real.
#[cfg(target_os = "macos")]
const OBSIDIAN_ALARM_MB_PER_MIN: f64 = 10.0;
#[cfg(target_os = "macos")]
const VAULT_TOP_PATHS: usize = 5;
#[cfg(target_os = "macos")]
const PROGRAM_TOP: usize = 10;
#[cfg(target_os = "macos")]
const MB: f64 = 1_048_576.0;
#[cfg(target_os = "macos")]
const GB: f64 = 1_073_741_824.0;

#[cfg(target_os = "macos")]
pub(crate) fn disk_writes_window_clamp(secs: u64) -> u64 {
    secs.clamp(DISK_WRITES_WINDOW_MIN_S, DISK_WRITES_WINDOW_MAX_S)
}

/// The family bucket for a write meter row, from argv[0]. Wider than the
/// spawn-rate buckets: cargo and Obsidian are write-heavy fleets the spawn
/// meter never counts.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn disk_writes_family(argv0: &str) -> &'static str {
    let program = crate::footprint_cause::basename(argv0);
    if crate::footprint_cause::FNO_BINARIES.contains(&program) {
        "fno"
    } else if program == "claude" {
        "claude"
    } else if program == "cargo" {
        "cargo"
    } else if program.eq_ignore_ascii_case("Obsidian") {
        "obsidian"
    } else {
        "other"
    }
}

/// argv[0] as its own field: `command` is argv joined by spaces, so a path
/// such as `/Applications/Google Chrome.app/...` cannot be cut back out of
/// it. Falls back to the first token when argv is unreadable.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn disk_writes_argv0(argv: Option<&[String]>, command: &str) -> String {
    argv.and_then(|a| a.first())
        .filter(|a| !a.is_empty())
        .map_or_else(
            || command.split_whitespace().next().unwrap_or("").to_string(),
            Clone::clone,
        )
}

/// One per-tick sighting of one pid. `readable: false` marks a rusage read
/// that failed (a pid this caller cannot read), which no family may count.
#[cfg(any(target_os = "macos", test))]
pub(crate) struct DiskSighting {
    pub(crate) pid: u32,
    /// `ri_proc_start_abstime`; 0 when the platform will not say.
    pub(crate) start_token: u64,
    /// Cumulative `ri_diskio_byteswritten`.
    pub(crate) bytes_written: u64,
    pub(crate) family: &'static str,
    /// argv[0] basename: names the writer inside a family.
    pub(crate) program: String,
    pub(crate) readable: bool,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct FamilyBytes {
    pub(crate) survivors: u64,
    pub(crate) exited: u64,
}

#[cfg(any(target_os = "macos", test))]
impl FamilyBytes {
    fn total(&self) -> u64 {
        self.survivors + self.exited
    }
}

/// The sum-pinned attribution: each family's survivors plus exited totals
/// sum to `sampled_bytes_total`, and no pid is counted twice.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct DiskWritesAggregation {
    pub(crate) families: BTreeMap<&'static str, FamilyBytes>,
    /// Bytes and distinct pids per program, so launch counts times bytes
    /// shows where short-lived `sh`/`git` writers sit inside `other`.
    pub(crate) programs: BTreeMap<String, (u64, u64)>,
    pub(crate) unreadable_pids: u64,
    pub(crate) sampled_bytes_total: u64,
}

/// Fold the window's per-tick sightings into per-family totals. Pure, so
/// tests feed synthetic timelines and no syscall runs. Presence in the
/// final tick means alive; a survivor contributes only its window delta,
/// a departed pid banks its last cumulative reading (lifetime total).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn disk_writes_aggregation(ticks: &[Vec<DiskSighting>]) -> DiskWritesAggregation {
    let last = match ticks.last() {
        Some(t) => t,
        None => return DiskWritesAggregation::default(),
    };
    let alive: BTreeSet<u32> = last.iter().map(|s| s.pid).collect();
    let mut seen_pids: BTreeSet<u32> = BTreeSet::new();
    let mut readable_pids: BTreeSet<u32> = BTreeSet::new();
    let mut by_pid: BTreeMap<u32, Vec<(u64, u64)>> = BTreeMap::new();
    for tick_rows in ticks {
        for s in tick_rows {
            seen_pids.insert(s.pid);
            if s.readable {
                readable_pids.insert(s.pid);
                by_pid
                    .entry(s.pid)
                    .or_default()
                    .push((s.start_token, s.bytes_written));
            }
        }
    }
    let mut first_seen: BTreeMap<u32, &DiskSighting> = BTreeMap::new();
    for s in ticks.iter().flat_map(|t| t.iter()).filter(|s| s.readable) {
        first_seen.entry(s.pid).or_insert(s);
    }
    let at_start: BTreeSet<u32> = ticks.first().into_iter().flatten().map(|s| s.pid).collect();
    let mut out = DiskWritesAggregation {
        unreadable_pids: seen_pids
            .iter()
            .filter(|pid| !readable_pids.contains(pid))
            .count() as u64,
        ..Default::default()
    };
    for (pid, sightings) in &by_pid {
        let mut exited_banks = 0u64;
        let mut reuses = 0u64;
        let mut cur_delta = 0u64;
        let mut iter = sightings.iter();
        let mut prev = *iter.next().expect("a readable pid has one sighting");
        for &(token, bytes) in iter {
            if token != prev.0 || bytes < prev.1 {
                // Reuse proven by the start-time token, or the token-0
                // fallback where the counter fell: the old occupant banks
                // its lifetime reading, the new one starts fresh.
                exited_banks += prev.1;
                reuses += 1;
                cur_delta = 0;
            } else {
                cur_delta += bytes - prev.1;
            }
            prev = (token, bytes);
        }
        let mut fb = FamilyBytes::default();
        if alive.contains(pid) {
            fb.survivors = cur_delta;
            fb.exited = exited_banks;
        } else {
            fb.exited = exited_banks + prev.1;
        }
        out.sampled_bytes_total += fb.total();
        let first = first_seen.get(pid).copied();
        let slot = out
            .families
            .entry(first.map_or("other", |s| s.family))
            .or_default();
        slot.survivors += fb.survivors;
        slot.exited += fb.exited;
        let prog = out
            .programs
            .entry(first.map_or_else(String::new, |s| s.program.clone()))
            .or_default();
        prog.0 += fb.total();
        // A pid already running at tick 0 is not a launch in this window.
        prog.1 += u64::from(!at_start.contains(pid)) + reuses;
    }
    out
}

/// `ri_diskio_byteswritten` and the reuse token for one pid, or `None` for
/// a pid that exited, one this user cannot read, or a platform with no
/// `proc_pid_rusage`.
#[cfg(target_os = "macos")]
fn read_pid_disk_writes(pid: u32) -> Option<(u64, u64)> {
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
    (result == 0).then_some((info.ri_diskio_byteswritten, info.ri_proc_start_abstime))
}

#[cfg(target_os = "macos")]
fn sample_tick() -> (Vec<DiskSighting>, usize) {
    let (table, unreadable) = process_table();
    let sightings = table
        .into_iter()
        .map(|row: ProcRow| {
            let argv = crate::census::argv_of(row.pid);
            let argv0 = disk_writes_argv0(argv.as_deref(), &row.command);
            let family = disk_writes_family(&argv0);
            // Argv words are exact; a split command line can end argv[0]
            // inside a folder name that holds a space.
            let program = if argv.is_some() {
                crate::footprint_cause::basename(&argv0).to_string()
            } else {
                crate::footprint_cause::program_name(&row.command)
            };
            match read_pid_disk_writes(row.pid) {
                Some((bytes, token)) => DiskSighting {
                    pid: row.pid,
                    start_token: token,
                    bytes_written: bytes,
                    family,
                    program,
                    readable: true,
                },
                None => DiskSighting {
                    pid: row.pid,
                    start_token: 0,
                    bytes_written: 0,
                    family,
                    program,
                    readable: false,
                },
            }
        })
        .collect();
    (sightings, unreadable)
}

/// Every vault file whose mtime sits at or after the window start, with
/// its latest mtime and size. Only the root's read failure propagates; a
/// subtree that cannot be read is skipped.
#[cfg(target_os = "macos")]
fn vault_snapshot(
    root: &Path,
    cutoff: SystemTime,
) -> std::io::Result<BTreeMap<PathBuf, (SystemTime, u64)>> {
    let mut out = BTreeMap::new();
    vault_walk(root, cutoff, &mut out)?;
    Ok(out)
}

#[cfg(target_os = "macos")]
fn vault_walk(
    dir: &Path,
    cutoff: SystemTime,
    out: &mut BTreeMap<PathBuf, (SystemTime, u64)>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            vault_walk(&path, cutoff, out).ok();
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(mtime) = meta.modified() else { continue };
        if mtime < cutoff {
            continue;
        }
        out.insert(path, (mtime, meta.len()));
    }
    Ok(())
}

/// The typed shape the command prints and tests assert, so no reader goes
/// back through JSON field indexing.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FamilyRate {
    pub survivors: u64,
    pub exited: u64,
    pub total: u64,
    pub mb_per_min: f64,
    pub gb_per_day: f64,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ProgramRate {
    pub program: String,
    pub total: u64,
    pub launches: u64,
    pub mb_per_min: f64,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct VaultPath {
    pub path: String,
    pub hits: u64,
    pub bytes: u64,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct VaultChurn {
    pub root: String,
    pub top: Vec<VaultPath>,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DiskWritesReading {
    pub window_seconds: f64,
    pub sampled_bytes_total: u64,
    pub unreadable_pids: u64,
    pub families: BTreeMap<String, FamilyRate>,
    /// Top writers by program basename. A process that lives under one
    /// 250 ms tick is never sighted, so this is a floor, not the total.
    pub programs: Vec<ProgramRate>,
    /// `Some` when a vault root resolved; otherwise the skip or miss reason.
    pub vault_skipped: Option<String>,
    pub vault: Option<VaultChurn>,
}

#[cfg(target_os = "macos")]
impl DiskWritesReading {
    fn payload(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// `census --disk-writes` / `fno doctor footprint --disk-writes`: the
/// per-family disk-write meter. One JSON payload under `--json`, else the
/// human table. A naming row never changes the exit code.
pub fn disk_writes_command(json_output: bool, secs: Option<u64>, vault: Option<&Path>) -> i32 {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (json_output, secs, vault);
        println!("disk writes: unavailable: proc_pid_rusage has no disk counters on this platform");
        return crate::footprint_cause::EXIT_UNAVAILABLE;
    }
    #[cfg(target_os = "macos")]
    {
        let clamped = disk_writes_window_clamp(secs.unwrap_or(DISK_WRITES_WINDOW_DEFAULT_S));
        let window = Duration::from_secs(clamped);
        let vault_root: Option<PathBuf> = vault.map(Path::to_path_buf).or_else(|| {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            crate::agents_config::resolve_agents_value(cwd.as_path(), "footprint_vault_root")
                .map(PathBuf::from)
        });
        let started = Instant::now();
        let cutoff = SystemTime::now();
        let mut ticks: Vec<Vec<DiskSighting>> = Vec::new();
        let mut vault_prev: Option<BTreeMap<PathBuf, (SystemTime, u64)>> = None;
        let mut vault_hits: BTreeMap<PathBuf, (u64, u64)> = BTreeMap::new();
        let mut vault_miss: Option<String> = None;
        loop {
            let (sightings, unreadable) = sample_tick();
            if ticks.is_empty() && sightings.is_empty() && unreadable > 0 {
                println!("disk writes: process table unreadable ({unreadable} rows unreadable)");
                return crate::footprint_cause::EXIT_UNAVAILABLE;
            }
            ticks.push(sightings);
            if let Some(root) = &vault_root {
                if vault_miss.is_none() {
                    match vault_snapshot(root, cutoff) {
                        Ok(map) => {
                            if let Some(prev) = &vault_prev {
                                for (path, (mtime, size)) in &map {
                                    let rewritten = match prev.get(path) {
                                        Some((prev_mtime, _)) => prev_mtime < mtime,
                                        None => true,
                                    };
                                    if rewritten {
                                        let slot =
                                            vault_hits.entry(path.clone()).or_insert((0, *size));
                                        slot.0 += 1;
                                        slot.1 = *size;
                                    }
                                }
                            }
                            vault_prev = Some(map);
                        }
                        Err(err) => {
                            vault_miss = Some(format!("{}: {err}", root.display()));
                        }
                    }
                }
            }
            if started.elapsed() >= window {
                break;
            }
            let remain = window - started.elapsed();
            std::thread::sleep(DISK_WRITES_TICK.min(remain));
        }
        let window_s = started.elapsed().as_secs_f64().max(0.001);
        let agg = disk_writes_aggregation(&ticks);
        let reading =
            disk_writes_reading(agg, window_s, vault_root.as_deref(), vault_hits, vault_miss);
        disk_writes_print(&reading, json_output);
        0
    }
}

/// Fold the sampled window into the typed reading: per-family rates, the
/// vault churn top list, and the skip reason when the vault never walked.
#[cfg(target_os = "macos")]
fn disk_writes_reading(
    agg: DiskWritesAggregation,
    window_s: f64,
    vault_root: Option<&Path>,
    vault_hits: BTreeMap<PathBuf, (u64, u64)>,
    vault_miss: Option<String>,
) -> DiskWritesReading {
    let mut families: BTreeMap<String, FamilyRate> = BTreeMap::new();
    for (name, fb) in &agg.families {
        let total = fb.total();
        families.insert(
            (*name).to_string(),
            FamilyRate {
                survivors: fb.survivors,
                exited: fb.exited,
                total,
                mb_per_min: total as f64 / window_s * 60.0 / MB,
                gb_per_day: total as f64 / window_s * 86_400.0 / GB,
            },
        );
    }
    let mut programs: Vec<ProgramRate> = agg
        .programs
        .iter()
        .map(|(program, (total, launches))| ProgramRate {
            program: program.clone(),
            total: *total,
            launches: *launches,
            mb_per_min: *total as f64 / window_s * 60.0 / MB,
        })
        .collect();
    programs.sort_by(|a, b| b.total.cmp(&a.total).then(a.program.cmp(&b.program)));
    programs.truncate(PROGRAM_TOP);
    let vault_churn = vault_root.filter(|_| vault_miss.is_none()).map(|root| {
        let mut top: Vec<VaultPath> = vault_hits
            .iter()
            .map(|(path, (hits, bytes))| VaultPath {
                path: path.display().to_string(),
                hits: *hits,
                bytes: *bytes,
            })
            .collect();
        top.sort_by(|a, b| {
            b.hits
                .cmp(&a.hits)
                .then(b.bytes.cmp(&a.bytes))
                .then(a.path.cmp(&b.path))
        });
        top.truncate(VAULT_TOP_PATHS);
        VaultChurn {
            root: root.display().to_string(),
            top,
        }
    });
    let vault_skipped = vault_miss.clone().or_else(|| {
        vault_root
            .is_none()
            .then(|| "no vault root: pass --vault or set agents.footprint_vault_root".to_string())
    });
    DiskWritesReading {
        window_seconds: window_s,
        sampled_bytes_total: agg.sampled_bytes_total,
        unreadable_pids: agg.unreadable_pids,
        families,
        programs,
        vault_skipped,
        vault: vault_churn,
    }
}

/// One JSON payload under `--json`, else the human table with the
/// obsidian churn alarm. A naming row never changes the exit code.
#[cfg(target_os = "macos")]
fn disk_writes_print(reading: &DiskWritesReading, json_output: bool) {
    if json_output {
        println!(
            "{}",
            crate::footprint_cause::sorted_json(&reading.payload())
        );
        return;
    }
    println!(
        "disk writes over {:.1}s: sampled {:.1} MB total (~{:.1} GB/day)",
        reading.window_seconds,
        reading.sampled_bytes_total as f64 / MB,
        reading.sampled_bytes_total as f64 / reading.window_seconds * 86_400.0 / GB,
    );
    for (name, rate) in &reading.families {
        println!(
            "  {name}: {:.1} MB/min (~{:.1} GB/day; survivors {:.1} MB, exited {:.1} MB)",
            rate.mb_per_min,
            rate.gb_per_day,
            rate.survivors as f64 / MB,
            rate.exited as f64 / MB,
        );
    }
    println!("top writers by program:");
    for p in &reading.programs {
        println!(
            "  {}: {:.1} MB/min ({} launches)",
            p.program, p.mb_per_min, p.launches
        );
    }
    println!("unreadable pids: {}", reading.unreadable_pids);
    if reading
        .families
        .iter()
        .any(|(name, rate)| name == "obsidian" && rate.mb_per_min > OBSIDIAN_ALARM_MB_PER_MIN)
    {
        println!(
            "obsidian: {:.1} MB/min OVER ALARM (above {OBSIDIAN_ALARM_MB_PER_MIN}): \
             steady rewrites, see the vault churn section",
            reading.families["obsidian"].mb_per_min,
        );
    }
    match (&reading.vault, &reading.vault_skipped) {
        (Some(churn), _) => {
            println!(
                "vault churn (root {}): top rewritten paths by ticks:",
                churn.root
            );
            for p in &churn.top {
                println!(
                    "  {} ({} ticks, {:.1} MB)",
                    p.path,
                    p.hits,
                    p.bytes as f64 / MB
                );
            }
            if churn.top.is_empty() {
                println!("  none rewritten since window start");
            }
        }
        (None, Some(reason)) => {
            println!("vault churn skipped: {reason}");
        }
        (None, None) => {}
    }
}

#[cfg(test)]
#[path = "disk_writes_tests.rs"]
mod tests;
