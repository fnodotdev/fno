//! Exec launch cost: the wall time of a no-op launch of the binaries the
//! fleet runs most, against `/bin/echo`, beside the CPU of the two daemons
//! that assess a launch. On 2026-12-14 every non-system binary took 7 to 19
//! seconds to start while syspolicyd sat near 75 percent CPU. `fno-agent
//! --version` read 19.28 s wall and 0.00 s CPU: the cost is the exec, not the
//! program, so no process-table reading can name it. A naming row, never a
//! gate.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{json, Value};

use super::footprint_cause::{basename, ps_columns};
use crate::bounded_cmd::OutputBounded;

/// A launch over this reads slow. A healthy machine starts each probe in
/// tens of milliseconds; the 2026-12-14 readings sat at 7 to 19 seconds.
pub(crate) const SLOW_LAUNCH_MS: u64 = 1000;
/// Each probe's bound. A launch that reaches it reads at the bound, which is
/// slow by any measure.
const LAUNCH_BOUND_SECS: u64 = 30;
const PROBED: [&str; 3] = ["fno", "fno-agent", "gh"];
const BASELINE: &str = "/bin/echo";
/// Gatekeeper's assessment daemon and the certificate trust daemon it calls.
const ASSESSORS: [&str; 2] = ["syspolicyd", "trustd"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Launch {
    pub name: String,
    pub path: Option<String>,
    pub ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Assessor {
    pub name: String,
    pub pid: u32,
    pub cpu_pct: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LaunchCost {
    pub baseline: Launch,
    pub launches: Vec<Launch>,
    pub assessors: Vec<Assessor>,
}

/// Time one `--version` launch. stdin is closed and output discarded, so the
/// figure is exec plus the program's own near-zero work.
fn time_launch(name: &str, path: Option<PathBuf>, arg: &str) -> Launch {
    let Some(path) = path else {
        return Launch {
            name: name.to_string(),
            path: None,
            ms: None,
            error: Some("not found on PATH".into()),
        };
    };
    let started = Instant::now();
    // The unadmitted door: a version probe spends no GitHub budget, and the
    // gh ledger must not refuse the reading that diagnoses a slow exec.
    let result = Command::new(&path)
        .arg(arg)
        .stdin(Stdio::null())
        .output_bounded_unadmitted(LAUNCH_BOUND_SECS);
    let ms = started.elapsed().as_millis() as u64;
    let (ms, error) = match result {
        Ok(_) => (Some(ms), None),
        Err(e) => (None, Some(e.to_string())),
    };
    Launch {
        name: name.to_string(),
        path: Some(path.display().to_string()),
        ms,
        error,
    }
}

/// Parse `ps -axo pid=,pcpu=,comm=` text into the assessor rows, matched on
/// the command path's basename. trustd runs one root and one per-user
/// instance, so a name can carry more than one row.
pub(crate) fn assessors_from_ps(text: &str) -> Vec<Assessor> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let Some((pid, cpu_pct, comm)) = ps_columns(line) else {
            continue;
        };
        let (Ok(pid), Ok(cpu_pct)) = (pid.parse::<u32>(), cpu_pct.parse::<f64>()) else {
            continue;
        };
        let name = basename(comm);
        if ASSESSORS.contains(&name) {
            rows.push(Assessor {
                name: name.to_string(),
                pid,
                cpu_pct,
            });
        }
    }
    rows
}

/// The live reading. Both daemons run as root, which the census table's
/// libproc walk drops, so one bounded `ps` reads them. `ps` is a platform
/// binary, which the assessment skips, so the read stays fast under the
/// very load it names.
pub(crate) fn measure() -> LaunchCost {
    let baseline = time_launch(BASELINE, Some(PathBuf::from(BASELINE)), "ok");
    let launches = PROBED
        .iter()
        .map(|name| time_launch(name, resolve(name), "--version"))
        .collect();
    let assessors = Command::new("ps")
        .args(["-axo", "pid=,pcpu=,comm="])
        .output_bounded_unadmitted(crate::bounded_cmd::LOCAL_SECS)
        .map(|out| assessors_from_ps(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default();
    LaunchCost {
        baseline,
        launches,
        assessors,
    }
}

/// PATH first, as a caller's shell would launch it; then a sibling of this
/// binary, so a PATH-stripped context still times the installed pair.
fn resolve(name: &str) -> Option<PathBuf> {
    crate::loop_dispatch::which_binary(name).or_else(|| {
        let exe = std::env::current_exe().ok()?;
        let sibling = exe.parent().map(|dir: &Path| dir.join(name))?;
        sibling.is_file().then_some(sibling)
    })
}

impl LaunchCost {
    pub(crate) fn slow(&self) -> bool {
        self.launches
            .iter()
            .any(|l| l.ms.is_some_and(|ms| ms > SLOW_LAUNCH_MS))
    }

    pub(crate) fn remedies(&self) -> Vec<String> {
        if !self.slow() {
            return Vec::new();
        }
        if !cfg!(target_os = "macos") {
            return vec!["a no-op exec over 1 s: read the machine's exec path (antivirus, file-system hooks)".into()];
        }
        let restart = match self.assessors.iter().find(|a| a.name == "syspolicyd") {
            Some(a) => format!(
                "restart the assessment daemon: sudo kill {} (launchd relaunches syspolicyd)",
                a.pid
            ),
            None => {
                "restart the assessment daemon: sudo killall syspolicyd (launchd relaunches it)"
                    .into()
            }
        };
        vec![
            restart,
            "exempt the terminal: System Settings > Privacy & Security > Developer Tools, add your terminal app and restart it, so what it launches skips the assessment (spctl developer-mode enable-terminal shows the pane when it is missing)".into(),
            "stop local cargo builds: every fresh binary is assessed on its first launch, so leave building and testing to CI".into(),
        ]
    }

    pub(crate) fn to_json(&self) -> Value {
        let launch =
            |l: &Launch| json!({"name": l.name, "path": l.path, "ms": l.ms, "error": l.error});
        json!({
            "threshold_ms": SLOW_LAUNCH_MS,
            "baseline": launch(&self.baseline),
            "launches": self.launches.iter().map(launch).collect::<Vec<_>>(),
            "slow": self.slow(),
            "assessors": self.assessors.iter().map(|a| json!({"name": a.name, "pid": a.pid, "cpu_pct": a.cpu_pct})).collect::<Vec<_>>(),
            "remedies": self.remedies(),
        })
    }

    /// The human readout: one launch line, one assessor line, one line per
    /// remedy when slow.
    pub(crate) fn lines(&self) -> Vec<String> {
        let fmt = |l: &Launch| match (l.ms, &l.error) {
            (Some(ms), _) => format!("{} {ms} ms", l.name),
            (None, Some(e)) => format!("{} unmeasured ({e})", l.name),
            (None, None) => format!("{} unmeasured", l.name),
        };
        let launches: Vec<String> = self.launches.iter().map(fmt).collect();
        let verdict = if self.slow() {
            format!(" (SLOW EXEC: over {SLOW_LAUNCH_MS} ms)")
        } else {
            String::new()
        };
        let mut out = vec![format!(
            "launch cost: {} against {}{verdict}",
            launches.join(", "),
            fmt(&self.baseline),
        )];
        if self.assessors.is_empty() {
            out.push("exec assessors: none running".into());
        } else {
            let rows: Vec<String> = ASSESSORS
                .iter()
                .filter_map(|name| {
                    let mine: Vec<&Assessor> =
                        self.assessors.iter().filter(|a| a.name == *name).collect();
                    let busiest = mine.iter().max_by(|a, b| a.cpu_pct.total_cmp(&b.cpu_pct))?;
                    let total: f64 = mine.iter().map(|a| a.cpu_pct).sum();
                    Some(format!(
                        "{name} {total:.1}% CPU ({} process(es), busiest pid {})",
                        mine.len(),
                        busiest.pid
                    ))
                })
                .collect();
            out.push(format!("exec assessors: {}", rows.join(", ")));
        }
        out.extend(
            self.remedies()
                .into_iter()
                .map(|r| format!("  remedy: {r}")),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(name: &str, ms: Option<u64>) -> Launch {
        Launch {
            name: name.into(),
            path: ms.map(|_| format!("/x/{name}")),
            ms,
            error: ms.is_none().then(|| "not found on PATH".into()),
        }
    }

    /// Assessors parse by basename, keep every trustd instance, and an
    /// unrelated row or a malformed line never takes a slot.
    #[test]
    fn assessors_parse_ps_text_by_basename() {
        let text = "  412  76.5 /usr/libexec/syspolicyd\n   98   2.0 /usr/libexec/trustd\n 5120  19.8 /usr/libexec/trustd\n  279   0.0 /usr/libexec/trustdFileHelper\n  777  50.0 /tmp/not-syspolicyd-x\nbogus line\n";
        let rows = assessors_from_ps(text);
        assert_eq!(
            rows.iter()
                .map(|a| (a.name.as_str(), a.pid))
                .collect::<Vec<_>>(),
            vec![("syspolicyd", 412), ("trustd", 98), ("trustd", 5120)]
        );
        assert_eq!(rows.first().map(|a| a.cpu_pct), Some(76.5));
        assert!(assessors_from_ps("").is_empty());
    }

    /// Over 1 s flags SLOW EXEC and the remedies name the live syspolicyd
    /// pid; at or under it, or with a probe missing, nothing is flagged.
    #[test]
    fn a_launch_over_one_second_flags_slow_with_remedies() {
        let assessors = vec![Assessor {
            name: "syspolicyd".into(),
            pid: 412,
            cpu_pct: 76.5,
        }];
        let slow = LaunchCost {
            baseline: launch(BASELINE, Some(4)),
            launches: vec![launch("fno", Some(19_280)), launch("gh", None)],
            assessors: assessors.clone(),
        };
        assert!(slow.slow());
        let text = slow.lines().join("\n");
        assert!(
            text.contains(
                "fno 19280 ms, gh unmeasured (not found on PATH) against /bin/echo 4 ms (SLOW EXEC"
            ),
            "{text}"
        );
        assert!(
            text.contains("syspolicyd 76.5% CPU (1 process(es), busiest pid 412)"),
            "{text}"
        );
        if cfg!(target_os = "macos") {
            assert!(text.contains("sudo kill 412"), "{text}");
            assert!(text.contains("Developer Tools"), "{text}");
        }
        assert_eq!(slow.to_json().pointer("/slow"), Some(&json!(true)));

        let healthy = LaunchCost {
            baseline: launch(BASELINE, Some(4)),
            launches: vec![launch("fno", Some(SLOW_LAUNCH_MS)), launch("gh", None)],
            assessors,
        };
        assert!(!healthy.slow());
        assert!(healthy.remedies().is_empty());
        assert!(!healthy.lines().join("\n").contains("SLOW"));
    }
}
