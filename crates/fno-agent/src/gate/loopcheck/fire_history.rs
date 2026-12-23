//! What did earlier fires record, and how does this fire record itself.

use super::*;

pub(super) fn make_fingerprint(
    head_sha: &str,
    pr_state: &str,
    ci_conclusion: &str,
    latest_ts: &str,
) -> String {
    // An absent latest-review time renders "none", the pre-read's form; two shapes reset the streak.
    let latest_ts = if latest_ts.is_empty() {
        "none"
    } else {
        latest_ts
    };
    format!("{head_sha}|{pr_state}|{ci_conclusion}|{latest_ts}")
}

/// Observe edits without writing Git's index or including ignored runtime journals.
pub(super) fn working_tree_digest(git_bin: &str, cwd: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    use std::process::Command;

    let read = |args: &[&str]| {
        let mut command = Command::new(git_bin);
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .current_dir(cwd)
            .args(args);
        let output = crate::bounded_cmd::output_with_timeout(command, 5)?;
        output.status.success().then_some(output.stdout)
    };
    let mut digest = blake3::Hasher::new();
    for args in [
        vec!["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--binary",
            "HEAD",
            "--",
        ],
    ] {
        let bytes = read(&args)?;
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(&bytes);
    }
    let untracked = read(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in untracked
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let path = cwd.join(OsStr::from_bytes(name));
        let kind = path.symlink_metadata().ok()?.file_type();
        let bytes = if kind.is_symlink() {
            std::fs::read_link(&path)
                .ok()?
                .as_os_str()
                .as_bytes()
                .to_vec()
        } else if kind.is_file() {
            std::fs::read(&path).ok()?
        } else {
            return None;
        };
        digest.update(&(name.len() as u64).to_le_bytes());
        digest.update(name);
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(&bytes);
    }
    Some(digest.finalize().to_hex().to_string())
}

/// Default debounce window: an unchanged fingerprint seen again inside this many
/// seconds is the SAME observation, not a new one. The streak counts independent
/// observations of an unchanged world, not stop-hook fires -- a session taking
/// short turns used to burn a 5-fire backstop in 109 seconds while its CI run
/// still had 7 minutes to go, which no external wait can outrun. The effective
/// floor becomes `(backstop_n - 1) * gap`: 10 minutes unattended, 20 attended.
/// Override with `FNO_LOOPCHECK_MIN_FIRE_GAP_SECS` (0 restores fire counting).
pub(super) const MIN_FIRE_GAP_SECS: i64 = 300;

/// Resolve the debounce window from the env seam, falling back to the default.
/// Mirrors the `FNO_LOOPCHECK_GH_BIN` / `_NO_NOTIFY` / `_NO_COMMENT` seams.
pub(super) fn min_fire_gap_secs() -> i64 {
    std::env::var("FNO_LOOPCHECK_MIN_FIRE_GAP_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(MIN_FIRE_GAP_SECS)
}

/// This session's loop_check history from the journal's store: the exact
/// total plus the newest 200 lines, newest first. A stop fire reads this
/// once, through the `events_session_id` index, so the cost stays
/// O(this session's fires) however long the journal grows - materializing
/// every row of the type per fire was most of the stop hook's wall time on a
/// busy machine (measured 2026-11-30 from the hook latency log). None when the store
/// cannot be read.
pub(super) struct SessionFires {
    pub total: u64,
    /// Newest first. The streak walk breaks at the first fingerprint change;
    /// the window only truncates past 200 consecutive same-fingerprint
    /// observations, which every backstop fires long before.
    pub newest_first: Vec<String>,
}

pub(super) fn read_session_fires(journal: &Path, session_id: &str) -> Option<SessionFires> {
    crate::event_store::import_all(journal).ok()?;
    let total =
        crate::event_store::count_session_rows(journal, &["loop_check"], session_id).ok()?;
    let newest_first =
        crate::event_store::newest_session_lines(journal, &["loop_check"], session_id, 200).ok()?;
    Some(SessionFires {
        total,
        newest_first,
    })
}

/// How many of this session's newest `loop_check` rows in a row recorded a
/// failed read. The first clean read ends the run.
pub(super) fn failed_read_streak(rows: Option<&SessionFires>, session_id: &str) -> u32 {
    let Some(rows) = rows else {
        return 0;
    };
    rows.newest_first
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|val| val.pointer("/data/session_id").and_then(Value::as_str) == Some(session_id))
        .take_while(|val| {
            val.pointer("/data/fp_read_failed").and_then(Value::as_bool) == Some(true)
        })
        .count() as u32
}

/// Fold this session's fire history ([`read_session_fires`]). Returns
/// (total_fires, consecutive_unchanged_count, last_fingerprint_in_log,
/// streak_window_secs).
///
/// `current_fp` is the fingerprint computed this fire (used for streak matching).
/// `last_fp` is the most recent fingerprint recorded in the events log for this
/// session -- used for carry-forward when the gh pre-read fails this fire.
/// `streak_window_secs` is the span from the oldest COUNTED fire to `now`; it is
/// what makes a streak count falsifiable from the events log.
///
/// The streak is debounced by `min_gap_secs`: walking backwards from `now`, a
/// matching fire closer than the gap to the last counted one is skipped
/// TRANSPARENTLY and does not advance the cursor, so a burst collapses to a
/// single observation. The asymmetry is deliberate and load-bearing: a CHANGED
/// fingerprint breaks the streak at any spacing, because real progress is real
/// progress at any speed -- only the *absence* of change needs time to be
/// credible.
pub(super) fn read_prior_fires(
    fires: Option<&SessionFires>,
    current_fp: Option<&str>,
    now: DateTime<Utc>,
    min_gap_secs: i64,
) -> (u64, u64, Option<String>, i64) {
    let Some(fires) = fires else {
        return (0, 0, None, 0);
    };
    let total = fires.total;

    // The streak walks the session's own newest rows, newest first; the input
    // is already session-scoped, so no per-line identity filter runs here.
    // Calculate consecutive streak from the newest row (how many recent fires
    // share current_fp) and capture the most recent fp recorded. `next_ts` is
    // the cursor: it starts at `now` and only moves to a fire that was
    // COUNTED, which is what collapses a rapid burst into one observation.
    let mut consecutive: u64 = 0;
    let mut last_fp: Option<String> = None;
    let mut next_ts = now;
    let mut oldest_counted_ts: Option<DateTime<Utc>> = None;
    for line in fires.newest_first.iter() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if val.get("type").and_then(|v| v.as_str()) != Some("loop_check") {
            continue;
        }
        if val
            .pointer("/data/session_id")
            .and_then(|v| v.as_str())
            .is_none()
        {
            continue;
        }
        // US4: gh-errored fires are TRANSPARENT to the streak - they neither
        // advance nor reset the consecutive count (their recorded fp is just
        // a carry-forward, not an observation). After an outage clears, the
        // streak resumes from its pre-outage value (AC4-FR).
        if val
            .pointer("/data/fp_read_failed")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            continue;
        }
        let fp = val
            .pointer("/data/fingerprint")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // Capture the most recent fp (first match in reverse order)
        if last_fp.is_none() && !fp.is_empty() {
            last_fp = Some(fp.to_string());
        }
        // With no explicit reference, the streak counts against the NEWEST
        // recorded fingerprint: the journal IS the observation history when
        // this fire reads no PR state .
        let reference = match current_fp {
            Some(fp) => fp,
            None => last_fp.as_deref().unwrap_or(""),
        };
        // A CHANGED fingerprint breaks the streak at ANY spacing - progress is
        // never debounced. This check precedes the gap check on purpose.
        if fp != reference {
            break;
        }
        // Debounce. A fire we cannot place in time is skipped transparently
        // rather than counted: giving up on a parse error must fail AWAY from
        // an irreversible NoProgress, matching classify_bot_nudge's precedent.
        let Some(ts) = val
            .get("ts")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<DateTime<Utc>>().ok())
        else {
            continue;
        };
        let gap = (next_ts - ts).num_seconds();
        // gap < 0 means clock skew (a fire stamped after `now`); count it rather
        // than invent a debounce from a bad clock - status quo, no crash.
        if gap < 0 || gap >= min_gap_secs {
            consecutive += 1;
            next_ts = ts;
            oldest_counted_ts = Some(ts);
        }
        // else: same observation seen twice; skip WITHOUT advancing next_ts.
    }

    let streak_window_secs = oldest_counted_ts
        .map(|t| (now - t).num_seconds().max(0))
        .unwrap_or(0);

    (total, consecutive, last_fp, streak_window_secs)
}

/// When the session's last stop declared this same wait, that stop's stamp.
/// Only the newest row counts: any other stop in between is a changed reply.
pub(super) fn repeated_wait(fires: Option<&SessionFires>, key: &str) -> Option<String> {
    let row: Value = serde_json::from_str(fires?.newest_first.first()?).ok()?;
    (row.pointer("/data/wait_key").and_then(Value::as_str) == Some(key)).then(|| {
        row.pointer("/ts")
            .and_then(Value::as_str)
            .unwrap_or("an earlier stop")
            .to_string()
    })
}

/// The newest recorded loop_check row's `pr_state`/`ci` components for this
/// session: the journal's copy of the last observed world, so a fire that
/// reads no PR state can still record comparable row fields .
pub(super) fn read_last_row_fields(fires: Option<&SessionFires>) -> (String, String) {
    let Some(fires) = fires else {
        return ("none".to_string(), "none".to_string());
    };
    for line in fires.newest_first.iter() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if val.get("type").and_then(|v| v.as_str()) != Some("loop_check") {
            continue;
        }
        return (
            val.pointer("/data/pr_state")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .to_string(),
            val.pointer("/data/ci")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .to_string(),
        );
    }
    ("none".to_string(), "none".to_string())
}

/// Envelope struct for target-stream events. Field order ts,type,source,data is
/// preserved because serde_json serializes struct fields in declaration order.
/// Method is named `append_loop_event` (NOT .emit / .emit_fields) so the
/// production-emit scanner test in lib.rs does not capture it and force
/// registration in KNOWN_EVENT_KINDS (which is the Branch B / fno-agent
/// daemon stream, not the target stream that these events belong to).
#[derive(Debug, Serialize)]
pub(super) struct LoopEventEnvelope<'a> {
    pub(super) ts: String,
    #[serde(rename = "type")]
    pub(super) event_type: &'a str,
    pub(super) source: &'static str,
    pub(super) data: serde_json::Value,
}

// pub(crate): the `finalize` command (step 6, ) reuses this so its
// `session_finalized` events carry the identical RFC3339 timestamp shape.
pub(crate) fn now_rfc3339_utc() -> String {
    // Millisecond precision prevents distinct same-second events from sharing
    // the content-derived id that makes a true byte-identical retry idempotent.
    let now = chrono::Utc::now();
    now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Append a target-stream event through the shared Branch-A mkdir mutex.
/// Failure is loud on stderr but never fatal to the decision.
pub(super) fn append_loop_event(path: &Path, event_type: &str, data: serde_json::Value) {
    let env = LoopEventEnvelope {
        ts: now_rfc3339_utc(),
        event_type,
        source: "hook",
        data,
    };
    let Ok(event) = serde_json::to_value(&env) else {
        eprintln!("loop-check: failed to serialize event {event_type}");
        return;
    };
    // One store commit is the acknowledgement: the journal lock-timeout and
    // maintenance retry legs retired with the mutex they served.
    if let Err(error) =
        crate::claims::append_event_line(path, &event, std::time::Duration::from_secs(2))
    {
        eprintln!(
            "loop-check: failed to write event {event_type} to {}: {error}",
            path.display()
        );
    }
}

/// Append to both project and global event logs; `finalize` ships its
/// session events through the same writer, so all envelopes stay identical.
pub(crate) fn emit_to_both(
    project_events: &Path,
    global_events: &Path,
    event_type: &str,
    data: serde_json::Value,
) {
    append_loop_event(project_events, event_type, data.clone());
    if project_events != global_events {
        append_loop_event(global_events, event_type, data);
    }
}

/// `emit_to_both` that reports a failed append: on every harness the
/// `loop_check_watch_idle` event IS the daemon's watch registration, so a
/// write that did not land must refuse the idle (AC4-ERR) instead of parking
/// a session nobody will wake. The project write is best-effort as always;
/// the GLOBAL journal is the one the daemon consumes.
pub(crate) fn emit_to_both_checked(
    project_events: &Path,
    global_events: &Path,
    event_type: &str,
    data: serde_json::Value,
) -> Result<(), String> {
    if project_events != global_events {
        append_loop_event(project_events, event_type, data.clone());
    }
    append_event_checked(global_events, event_type, data)
}

fn append_event_checked(
    path: &Path,
    event_type: &str,
    data: serde_json::Value,
) -> Result<(), String> {
    let env = LoopEventEnvelope {
        ts: now_rfc3339_utc(),
        event_type,
        source: "hook",
        data,
    };
    let event = serde_json::to_value(&env)
        .map_err(|error| format!("failed to serialize event {event_type}: {error}"))?;
    crate::claims::append_event_line(path, &event, std::time::Duration::from_secs(2)).map_err(
        |error| {
            format!(
                "failed to write event {event_type} to {}: {error}",
                path.display()
            )
        },
    )
}

pub(crate) fn observe_shadow_transition(
    run_log: &Path,
    session_id: &str,
    event: crate::run_state::RunEvent,
    project_events: &Path,
    global_events: &Path,
) -> bool {
    if !is_full_run_id(session_id) {
        emit_transition_rejection(
            session_id,
            event,
            "invalid_run_id",
            "manifest carries no valid full run id".to_string(),
            None,
            run_log,
            project_events,
            global_events,
        );
        return false;
    }

    let Err(error) = crate::run_state::append_transition(run_log, session_id, event) else {
        return true;
    };
    let (kind, from) = match &error {
        crate::run_state::RunStateError::InvalidTransition(invalid) => (
            "invalid_transition",
            Some(serde_json::to_value(invalid.from).unwrap_or(serde_json::Value::Null)),
        ),
        _ => ("observer_io", None),
    };
    emit_transition_rejection(
        session_id,
        event,
        kind,
        error.to_string(),
        from,
        run_log,
        project_events,
        global_events,
    );
    false
}

pub(super) fn emit_transition_rejection(
    session_id: &str,
    event: crate::run_state::RunEvent,
    kind: &str,
    error: String,
    from: Option<serde_json::Value>,
    run_log: &Path,
    project_events: &Path,
    global_events: &Path,
) {
    let event_name = serde_json::to_value(event)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    let mut data = serde_json::json!({
        "session_id": session_id,
        "kind": kind,
        "event": event_name,
        "error": error,
        "run_log": run_log.display().to_string(),
    });
    if let Some(from) = from {
        data["from"] = from;
    }
    emit_to_both(project_events, global_events, "transition_rejected", data);
}

pub(crate) fn is_full_run_id(value: &str) -> bool {
    static SESSION_ID: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    SESSION_ID
        .get_or_init(|| {
            regex::Regex::new(
                r"^(?:\d{8}T\d{6}Z-[a-z]{0,2}\d+-[0-9a-f]{6}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$",
            )
            .expect("full run id regex is valid")
        })
        .is_match(value)
}

/// True when a `wake` row for this session is newer than the session's
/// newest loop_check row in the same journal: the wake door journals one
/// row per injected resume protocol, so this fire is the
/// woken turn's FIRST observation and the no-progress streak restarts.
/// Timestamps are the envelope's RFC3339 UTC with millisecond precision,
/// one format for every writer, so a lexical compare is the ordering.
/// An unreadable journal reads false (no grace) - the streak behaves
/// exactly as before.
pub(super) fn woke_since_last_fire(journal: &Path, session_id: &str) -> bool {
    // The ordering reads two indexed newest-1 lookups; the row parse lives
    // in newest_session_ts (Rust rule R1: one parse per surface).
    let last_fire = newest_session_ts(journal, session_id, "loop_check");
    let last_wake = newest_session_ts(journal, session_id, "wake");
    matches!((last_wake, last_fire), (Some(w), Some(f)) if w > f)
}

/// The envelope ts of this session's newest committed row of one type, or
/// None when the journal is unreadable or holds none of that type: the one
/// lookup the wake-grace ordering reads, through the same indexed
/// session-scoped reader as the fire history (measured 2026-11-30 from the
/// hook latency log).
fn newest_session_ts(journal: &Path, session_id: &str, ty: &str) -> Option<String> {
    crate::event_store::import_all(journal).ok()?;
    #[derive(serde::Deserialize, Default)]
    struct WakeCheckRow {
        #[serde(default)]
        ts: String,
    }
    crate::event_store::newest_session_lines(journal, &[ty], session_id, 1)
        .ok()
        .and_then(|lines| lines.first().cloned())
        .and_then(|line| serde_json::from_str::<WakeCheckRow>(&line).ok())
        .map(|row| row.ts)
        .filter(|ts| !ts.is_empty())
}
