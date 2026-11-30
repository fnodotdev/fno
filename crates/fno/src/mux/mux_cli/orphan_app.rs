//! Orphaned fno-app attaches: a machine-launched app whose launcher died.
//! One pid 90070 (`fno-app --session demo --mode chat`) ran orphaned for
//! 6.5 days because workers may not stop a pid they did not start, so the
//! reaping has to be machine-driven here: the doctor names each orphan with
//! its pid and age (read-only), and `workspace prune --shot-pins` stops it.
//!
//! The registry is the app's own pid files (`fno-app-<session>.pid`, one
//! per session, written at open), never a process-table sweep. An orphan
//! is a LIVE pid from that registry whose parent is init (the launcher is
//! gone) and whose argv carries `--session`: the flag only `app open`
//! and the shot door pass. A Finder launch carries neither, so a user's
//! own app never matches even though launchd is its parent from birth.

use super::*;

/// One orphaned attach, named for the doctor and the prune receipt.
pub(crate) struct OrphanApp {
    /// The mux session the pid file names.
    pub(crate) session: String,
    /// The pid the app itself wrote at open.
    pub(crate) pid: u32,
    /// Seconds since process start; `None` when the host cannot read it.
    pub(crate) age_secs: Option<u64>,
}

/// What the host could read about one pid. Every field stays an `Option`
/// or a plain bool: an unreadable read never invents a verdict.
#[derive(Clone)]
pub(crate) struct Probe {
    pub(crate) alive: bool,
    pub(crate) ppid: Option<u32>,
    pub(crate) argv: Option<Vec<String>>,
}

/// Pure: does this argv name an fno-app attach launched against a session?
/// The binary leaf must be `fno-app` (a stale pid file whose pid another
/// process reused names something else) and `--session` must be present.
fn argv_names_attach(argv: &[String]) -> bool {
    let self_named = argv.first().is_some_and(|a| {
        std::path::Path::new(a).file_name() == Some(std::ffi::OsStr::new("fno-app"))
    });
    self_named && argv.iter().any(|a| a == "--session")
}

/// Pure: an orphan is a live machine-launched attach whose launcher is
/// gone (reparented to init). Unit-tested for every shape, including the
/// orphan with ppid 1 the done-when names.
pub(crate) fn classify(probe: &Probe) -> bool {
    probe.alive && probe.ppid == Some(1) && probe.argv.as_deref().is_some_and(argv_names_attach)
}

/// Read one pid through the host seams the crate already owns: liveness
/// by signal 0, the parent pid, and argv via `KERN_PROCARGS2` (no `ps`).
fn probe_pid(pid: u32) -> Probe {
    let parsed = crate::pid::Pid::new(pid);
    Probe {
        alive: parsed.is_some_and(|p| p.probe()),
        ppid: parsed.and_then(|p| p.parent_pid()),
        argv: crate::pane_argv::process_argv(pid),
    }
}

/// Every orphan the pid-file registry names under `dir`, sorted by
/// session so a receipt reads the same twice in a row.
pub(crate) fn collect(dir: &std::path::Path) -> Vec<OrphanApp> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let now = crate::squad_store::now_epoch_secs().unwrap_or_default() as f64;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(session) = name
            .strip_prefix("fno-app-")
            .and_then(|s| s.strip_suffix(".pid"))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(pid) = text.trim().parse::<u32>() else {
            continue;
        };
        let probe = probe_pid(pid);
        if !classify(&probe) {
            continue;
        }
        let age_secs = crate::pid::Pid::new(pid)
            .and_then(|p| p.started_epoch())
            .map(|start| (now - start).max(0.0) as u64);
        out.push(OrphanApp {
            session: session.to_string(),
            pid,
            age_secs,
        });
    }
    out.sort_by(|a, b| a.session.cmp(&b.session));
    out
}

/// How a stop ended. `DryRun` never signals; `Gone` means the process died
/// on its own between the collect and the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Quit,
    Term,
    Kill,
    Gone,
    Reused,
    Refused,
    DryRun,
}

impl How {
    pub(crate) fn word(self) -> &'static str {
        match self {
            How::Quit => "quit",
            How::Term => "term",
            How::Kill => "kill",
            How::Gone => "gone",
            How::Reused => "reused",
            How::Refused => "refused",
            How::DryRun => "dry-run",
        }
    }

    /// True when the rung actually ended the process: the rung the
    /// nothing-to-prune headline reads, and the only rows that remove a
    /// pid file.
    pub(crate) fn stopped(self) -> bool {
        matches!(self, How::Quit | How::Term | How::Kill | How::Gone)
    }
}

/// One receipt row: the orphan, and which rung of the ladder ended it.
pub(crate) struct OrphanStop {
    pub(crate) orphan: OrphanApp,
    pub(crate) how: How,
}

/// True when no row of this pass actually stopped a process: the rung the
/// nothing-to-prune headline reads.
pub(crate) fn none_stopped(stops: &[OrphanStop]) -> bool {
    stops.iter().all(|s| !s.how.stopped())
}

/// Poll `probe()` until the pid is gone or the budget runs out.
fn wait_gone(pid: crate::pid::Pid, budget_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(budget_ms);
    loop {
        if !pid.probe() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Does this pid still name an fno-app attach? The identity re-check each
/// escalation rung runs, so a pid reused inside the wait never takes a signal.
fn still_the_app(pid: u32) -> bool {
    crate::pane_argv::process_argv(pid)
        .as_deref()
        .is_some_and(argv_names_attach)
}

/// Stop one orphan: the control channel's Quit first (the same
/// save-on-quit path the red close button rides, so app state lands), then
/// SIGTERM, then SIGKILL. The pid file goes with a confirmed death.
fn stop_one(orphan: &OrphanApp) -> How {
    let Some(pid) = crate::pid::Pid::new(orphan.pid) else {
        return How::Gone;
    };
    if !pid.probe() {
        return How::Gone;
    }
    if crate::app_control::append(&orphan.session, &crate::app_control::AppCommand::Quit).is_ok()
        && wait_gone(pid, 2_000)
    {
        return How::Quit;
    }
    if !pid.probe() {
        return How::Gone;
    }
    if !still_the_app(orphan.pid) {
        return How::Reused;
    }
    if matches!(pid.signal(libc::SIGTERM), crate::pid::SignalResult::Sent) && wait_gone(pid, 1_000)
    {
        return How::Term;
    }
    if !pid.probe() {
        return How::Gone;
    }
    if !still_the_app(orphan.pid) {
        return How::Reused;
    }
    if matches!(pid.signal(libc::SIGKILL), crate::pid::SignalResult::Sent) && wait_gone(pid, 500) {
        return How::Kill;
    }
    How::Refused
}

/// The `--shot-pins` arm: name every orphan; a real run stops each one
/// through the ladder above. A dry run signals nothing. Any other prune
/// scope returns nothing: the orphan stop rides the shot-residue pass.
pub(crate) fn stop_pass(shot_pins: bool, dry_run: bool) -> Vec<OrphanStop> {
    let Some(dir) = crate::app_control::support_dir() else {
        return Vec::new();
    };
    if !shot_pins {
        return Vec::new();
    }
    let orphans = collect(&dir);
    if orphans.is_empty() {
        return Vec::new();
    }
    orphans
        .into_iter()
        .map(|orphan| {
            let how = if dry_run {
                How::DryRun
            } else {
                stop_one(&orphan)
            };
            if how.stopped() {
                let path = dir.join(format!("fno-app-{}.pid", orphan.session));
                std::fs::remove_file(&path).ok();
                // A rung past Quit ended a poll-dead app nobody will drain;
                // the control file goes with it, so a stale Quit row can
                // never fire at the session's next launch.
                if let Some(control) = crate::app_control::control_path(&orphan.session) {
                    std::fs::remove_file(&control).ok();
                }
            }
            OrphanStop { orphan, how }
        })
        .collect()
}

/// The text receipt: one line per orphan, would-stop on a dry run, a
/// survived-the-ladder line on stderr so a scripted stdout reader never
/// reads a failed stop as success.
pub(crate) fn print_receipt(stops: &[OrphanStop], dry_run: bool) {
    for s in stops {
        let age = s
            .orphan
            .age_secs
            .map(age_words)
            .unwrap_or_else(|| "?".to_string());
        let who = format!(
            "orphaned fno-app session={} pid={} up={}",
            s.orphan.session, s.orphan.pid, age
        );
        if dry_run {
            println!("would stop {who}");
        } else if s.how.stopped() {
            println!("stopped {who} via {}", s.how.word());
        } else {
            eprintln!(
                "fno mux workspace prune: {who} survived the stop ladder ({})",
                s.how.word()
            );
        }
    }
}

/// Human age: the granularity a 6.5-day orphan and a 90-second one both
/// read at a glance.
pub(crate) fn age_words(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86_400,
        (secs % 86_400) / 3_600,
        (secs % 3_600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

const ORPHAN_APP_CHECK_NAME: &str = "orphaned fno-app";

/// `fno mux doctor`'s orphaned-app check: every machine-launched attach
/// (argv carries `--session`) whose launcher is gone (ppid 1). Read-only:
/// doctor detects and names the remedy, it never prunes (Locked Decision 1).
pub(crate) fn doctor_check() -> Check {
    match crate::app_control::support_dir() {
        Some(dir) => doctor_verdict(&collect(&dir)),
        None => Check {
            name: ORPHAN_APP_CHECK_NAME.into(),
            verdict: Verdict::Na,
            detail: "no fno-app support dir".into(),
            remedy: None,
        },
    }
}

/// The orphaned-app verdict, pure so the ok/warn rendering is unit-testable
/// without a host probe: a named orphan carries session, pid and age, and
/// the remedy is the one prune that stops them.
fn doctor_verdict(orphans: &[OrphanApp]) -> Check {
    if orphans.is_empty() {
        return Check {
            name: ORPHAN_APP_CHECK_NAME.into(),
            verdict: Verdict::Ok,
            detail: "no orphaned fno-app attach".into(),
            remedy: None,
        };
    }
    let rows = orphans
        .iter()
        .map(|o| {
            let age = o.age_secs.map(age_words).unwrap_or_else(|| "?".to_string());
            format!("{} pid {} up {}", o.session, o.pid, age)
        })
        .collect::<Vec<_>>();
    Check {
        name: ORPHAN_APP_CHECK_NAME.into(),
        verdict: Verdict::Warn,
        detail: format!(
            "{} orphaned fno-app attach(es): {}",
            orphans.len(),
            rows.join(", ")
        ),
        remedy: Some(super::doctor::SHOT_PIN_REMEDY.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_orphan_is_alive_parented_to_init_with_a_session_argv() {
        // The done-when shape: live, ppid 1, launched with --session.
        let orphan = Probe {
            alive: true,
            ppid: Some(1),
            argv: Some(vec![
                "/usr/local/bin/fno-app".into(),
                "--session".into(),
                "demo".into(),
                "--mode".into(),
                "chat".into(),
            ]),
        };
        assert!(classify(&orphan));
        // A live parent owns its app; its launcher stops it.
        let parented = Probe {
            alive: true,
            ppid: Some(4242),
            argv: orphan.argv.clone(),
        };
        assert!(!classify(&parented));
        // A Finder launch has launchd as parent from birth and no --session.
        let user = Probe {
            alive: true,
            ppid: Some(1),
            argv: Some(vec!["/Applications/fno-app".into()]),
        };
        assert!(!classify(&user));
        // A stale pid file whose pid another binary reused.
        let reused = Probe {
            alive: true,
            ppid: Some(1),
            argv: Some(vec!["/bin/sleep".into(), "--session".into()]),
        };
        assert!(!classify(&reused));
        // An unreadable argv never invents an orphan.
        let unreadable = Probe {
            alive: true,
            ppid: Some(1),
            argv: None,
        };
        assert!(!classify(&unreadable));
        // Dead is dead.
        let mut dead = orphan.clone();
        dead.alive = false;
        assert!(!classify(&dead));
    }

    #[test]
    fn age_words_reads_at_a_glance_at_any_scale() {
        assert_eq!(age_words(45), "45s");
        assert_eq!(age_words(90 * 60), "1h30m");
        assert_eq!(age_words(6 * 86_400 + 13 * 3_600), "6d13h");
    }

    #[test]
    fn collect_reads_the_registry_and_skips_a_non_orphan_self() {
        // This test process is alive with a live parent, so a pid file
        // naming it must classify as no orphan; a missing dir is none.
        let dir = std::env::temp_dir().join(format!("fno-orphan-app-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("fno-app-selftest.pid"),
            std::process::id().to_string(),
        )
        .unwrap();
        assert!(collect(&dir).is_empty());
        assert!(collect(&dir.join("missing")).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn doctor_verdict_names_pid_and_age_with_the_prune_remedy() {
        let verdict = doctor_verdict(&[]);
        assert_eq!(verdict.verdict, Verdict::Ok);
        assert!(verdict.remedy.is_none());
        let orphans = vec![OrphanApp {
            session: "demo".into(),
            pid: 90070,
            age_secs: Some(6 * 86_400 + 12 * 3_600),
        }];
        let verdict = doctor_verdict(&orphans);
        assert_eq!(verdict.verdict, Verdict::Warn);
        assert!(verdict.detail.contains("pid 90070"), "{}", verdict.detail);
        assert!(verdict.detail.contains("up 6d12h"), "{}", verdict.detail);
        assert_eq!(
            verdict.remedy.as_deref(),
            Some("fno mux workspace prune --shot-pins")
        );
    }
}
