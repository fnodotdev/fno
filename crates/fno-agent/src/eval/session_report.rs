//! Session-start reports: what each harness session started as, into the
//! registry. A spawned row carrying its parent's identity is corrected when
//! the child reports its own session id.
//!
//! One thin per-harness hook (`hooks/register-session-start.sh` and its
//! per-harness siblings) posts its RAW SessionStart payload to the daemon via
//! `fno-agent report --kind session`; this module is both ends. The daemon side
//! stamps the matching registry row additively - an empty primary session id
//! fills (and promotes `spawning` to `live`), a second different id fills the
//! ONE optional related slot, a third distinct id refuses the write - and
//! records the transcript path + start source the harness itself named, so
//! mail and liveness stop guessing them from transcripts. The additive id
//! contract is claude-only: a non-claude row whose recorded id differs from
//! the reported one follows the lineage restamp instead (classify against
//! the recorded id's family-1 reachability, then succession in place or a
//! branch fork - the retired Python `restamp_harness_session_id`), and the
//! worker's own report heals the row's cwd (the retired `heal_own_cwd`).
//! The client side
//! never lazy-starts a daemon and spools to a capped file when the daemon is
//! down, so a session start never blocks and never loses its report.
//!
//! Same session-id matching as the inside-leg report (`handle_report`):
//! `entry_holds_session`, then the claude short-id backfill, then the row
//! NAME when the hook carries `FNO_AGENT_SELF` - the name is the durable key
//! a resumed worker corrects on, because the spawn-time id is not.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::events::EventEmitter;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;
use crate::protocol::{ErrorCode, Request, Response};
use crate::state::{self, RegistryEntry};
use crate::AgentStatus;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

/// Hard cap on the wait for a not-yet-written row (`--wait-row`): a pane
/// substrate's row is written by the spawner AFTER `mux pane run` returns, so
/// a fast-booting child can fire its SessionStart hook first. Same bound as
/// the retired Python restamp wait (`register_session._RESTAMP_ROW_WAIT_S`).
const WAIT_ROW_CAP: Duration = Duration::from_secs(10);
const WAIT_ROW_POLL: Duration = Duration::from_millis(250);
/// Same deadline as the inside-leg report's REPORT_TIMEOUT: a hook report to
/// an ALREADY-RUNNING daemon answers in milliseconds; anything longer is a
/// lost report, not a blocked session start.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Spool cap: frames, oldest dropped. A session-start fire is a few hundred
/// bytes, so this bounds the file well under a megabyte.
const SPOOL_CAP_FRAMES: usize = 128;
/// Raw hook payloads are small; refuse to read more off stdin.
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024;
/// The daemon's command for this report. The daemon arm matches this const and
/// the client builds its method from it: the two spellings once drifted
/// (`session_report` vs `session-report`), and every SessionStart report fell
/// to the unknown-command arm, so no adopt row was ever minted.
pub const SESSION_REPORT_COMMAND: &str = "session-report";
/// Set by a headless one-shot launcher to the child's own `FNO_AGENT_SELF`:
/// the session reports (so it joins) but mints no row. A `claude -p` run has
/// no thread to resume, so a row for it is a sidebar entry nothing can open.
/// Keyed on the name, like `FNO_AGENT_ROW_PENDING`, so a grandchild that
/// inherits it under a new name still mints.
pub const NO_ROW_ENV: &str = "FNO_AGENT_NO_ROW";

/// A `claude -p` or SDK run nobody spawned through fno: an eval, a script.
/// Claude marks print mode with `CLAUDE_CODE_ENTRYPOINT=sdk-cli`. Such a run
/// has no thread to resume, so it mints no row. An fno spawn carries its
/// own `FNO_AGENT_SELF` and keeps its row whatever the entrypoint reads.
fn print_mode_run(
    agent_self: Option<&str>,
    harness: Option<&str>,
    entrypoint: Option<&str>,
) -> bool {
    agent_self.is_none()
        && harness.map(Harness::parse) == Some(Harness::Claude)
        && entrypoint == Some("sdk-cli")
}

fn session_report_request(params: Value) -> Request {
    Request::new(1, format!("agent.{SESSION_REPORT_COMMAND}"), params)
}

// ---------------------------------------------------------------------------
// daemon side: agent.session_report

fn str_field(p: &Map<String, Value>, key: &str) -> Option<String> {
    p.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn payload_field<'a>(p: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    p.get("payload")
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// A params member that is itself an object (the claimed launch record rides
/// as one; a string member is not).
fn params_object<'a>(p: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    p.get(key).filter(|v| v.is_object())
}

/// A true flag in the report params. Absent and false read the same.
fn flag(p: &Map<String, Value>, key: &str) -> bool {
    p.get(key).and_then(Value::as_bool) == Some(true)
}

/// Which row a report lands on, and what the match means for the id.
pub(crate) enum Find {
    /// `entry_holds_session` already answers true: the row records this id.
    Holds(usize),
    /// A first real identity: a short-id backfill or an inherited spawn id.
    Backfill(usize),
    /// The named row (`FNO_AGENT_SELF`): the durable key a resumed worker
    /// corrects on.
    Named(usize),
}

pub(crate) fn find_row(
    entries: &[RegistryEntry],
    harness: &str,
    session_id: &str,
    agent_self: Option<&str>,
) -> Option<Find> {
    if let Some(i) = entries
        .iter()
        .position(|e| crate::daemon::entry_holds_session(e, session_id))
    {
        return Some(Find::Holds(i));
    }
    if harness.as_harness() == Harness::Claude || harness.as_harness() == Harness::Codex {
        match crate::daemon::find_uuid_backfill_row(entries, session_id) {
            crate::daemon::UuidBackfill::One(i) => return Some(Find::Backfill(i)),
            crate::daemon::UuidBackfill::Ambiguous => return None,
            crate::daemon::UuidBackfill::None => {}
        }
    }
    let agent_self = agent_self?;
    let i = entries.iter().position(|e| {
        e.harness_name() == harness
            && (e.name == agent_self || e.aliases.iter().any(|a| a == agent_self))
    })?;
    Some(Find::Named(i))
}

enum Outcome {
    Stored {
        related_filled: bool,
    },
    /// No row held the id and the handler minted one: a launch-record child
    /// (`native: true`) joins as the launcher's row; a session with no record
    /// is the user's own (decision D3 revised, recorded on the node): origin
    /// operator,
    /// an occupant toward the cap, never refused, managed or reaped.
    Minted {
        native: bool,
    },
    Unknown,
    IdCap {
        primary: String,
        related: String,
    },
}

/// Poll for a row that does not exist yet (pane race) before taking the write
/// lock. Plain reads; the write closure re-decides everything under the lock.
fn wait_for_row(
    path: &Path,
    harness: &str,
    session_id: &str,
    agent_self: Option<&str>,
    wait: Duration,
) {
    let deadline = Instant::now() + wait.min(WAIT_ROW_CAP);
    while Instant::now() < deadline {
        if let Ok(reg) = crate::daemon::load_registry_asserted(path) {
            if find_row(&reg.entries, harness, session_id, agent_self).is_some() {
                return;
            }
        }
        std::thread::sleep(WAIT_ROW_POLL);
    }
}

pub(crate) fn handle_session_report(
    home: &AgentsHome,
    emitter: &EventEmitter,
    req: &Request,
) -> Response {
    let Some(p) = req.params.as_object() else {
        return Response::err(req.id, ErrorCode::InvalidParams, "params must be an object");
    };
    let Some(harness) = str_field(p, "harness") else {
        return Response::err(req.id, ErrorCode::InvalidParams, "missing `harness`");
    };
    let session_id = payload_field(p, "session_id")
        .map(String::from)
        .or_else(|| str_field(p, "session_id"));
    let Some(session_id) = session_id else {
        return Response::err(
            req.id,
            ErrorCode::InvalidParams,
            "no session id in the payload or --session-id",
        );
    };
    // The sandbox relay names its host copy here. A sandbox row never gets
    // `transcript_path`: that field's readers trust user turns.
    let sandbox_transcript = str_field(p, "sandbox_transcript");
    let transcript_path = payload_field(p, "transcript_path")
        .map(String::from)
        .filter(|_| sandbox_transcript.is_none());
    let source = payload_field(p, "source")
        .map(String::from)
        .or_else(|| str_field(p, "source"));
    let agent_self = str_field(p, "agent_self");
    let report_cwd = payload_field(p, "cwd")
        .map(String::from)
        .or_else(|| str_field(p, "cwd"));
    // A claimed launch record rides the request (run_session_report
    // attaches it): the child that reported is the launcher's launch. The
    // record's own amended head refuses a disagreeing report outright, so
    // even a client that carries no job head cannot adopt a launch through
    // a record it is not.
    let launch_record: Option<crate::launch_record::Record> = {
        let parsed: Option<crate::launch_record::Record> =
            params_object(p, "launch_record").and_then(|v| serde_json::from_value(v.clone()).ok());
        match parsed {
            Some(record)
                if record.launch_short_id.as_deref().is_some_and(|short| {
                    crate::identity::canonical_handle(&session_id) != short
                }) =>
            {
                eprintln!(
                    "session-report: session {session_id} disagrees with the claimed \
                     record's launch head; birthing no row"
                );
                return Response::ok(
                    req.id,
                    json!({"stored": false, "dropped": "launch_head_mismatch"}),
                );
            }
            other => other,
        }
    };
    // A claude report whose job head names a different session carries
    // lineage, not identity (the daemon spare chain passes a dead
    // worker's env down the process tree). The id binds nothing: it
    // claims no record, fills no unbound row's primary, and births no
    // native row - the reporter stays unregistered until a report whose
    // id the launcher observed arrives. A resume names the row's own
    // older id and a non-bg session carries no job head, so neither is
    // refused. The refusal is the no_row shape: stored false, dropped
    // names the reason.
    let job_short = str_field(p, "job_short");
    let lineage_id = harness.as_harness() == Harness::Claude
        && source.as_deref() != Some("resume")
        && job_short.as_deref().is_some_and(|job| {
            !job.is_empty() && crate::identity::canonical_handle(&session_id) != job
        });
    if lineage_id {
        eprintln!(
            "session-report: session {session_id} names job head {}; \
             the id is inherited lineage, so it binds nothing",
            job_short.as_deref().unwrap_or_default()
        );
        return Response::ok(
            req.id,
            json!({"stored": false, "dropped": "launch_head_mismatch"}),
        );
    }
    let launch_child_name = str_field(p, "launch_child_name");
    // A proven pane claim rides as {session, pane_id}; anything else (absent,
    // malformed) is ignored - the report still stores normally, it just
    // binds no pane.
    let pane_claim: Option<crate::pane_claim::PaneClaim> =
        params_object(p, "pane").and_then(|v| serde_json::from_value(v.clone()).ok());
    let mut pane_rebind: Option<(Option<crate::state::MuxRef>, crate::state::MuxRef)> = None;
    // A daemon-hosted harness reports from the per-machine daemon, so the
    // client-side ancestry proof can never fire for it. When no claim rode
    // the report and the harness is opencode, or a hand-started codex, the
    // pane-side proof names the
    // pane instead: keeper panes whose subtree runs that harness's TUI at the
    // report's working directory. It shells out and must not hold the
    // registry lock, so it runs here, before the locked write. Every
    // failure is fail-soft: the row still registers through the arms below.
    // A spawned codex thread has no pane of its own, so only a report with
    // no launch evidence may take one.
    let hand_codex =
        harness.as_harness() == Harness::Codex && agent_self.is_none() && launch_record.is_none();
    let pane_side = match (
        hand_codex || harness.as_harness() == Harness::Opencode,
        pane_claim.as_ref(),
        report_cwd.as_deref(),
    ) {
        (true, None, Some(cwd)) => {
            let entries = state::load_registry(&home.registry_json())
                .unwrap_or_default()
                .entries;
            let claimed = crate::pane_claim::claimed_panes(&entries, &session_id);
            crate::pane_claim::remembered(&session_id)
                // OpenCode creates a session right behind the Enter that
                // asked for it, so that Enter names the pane.
                .or_else(|| {
                    let by_submit = harness.as_harness() == Harness::Opencode;
                    pane_side_lookup(&harness, cwd, &claimed, by_submit)
                })
        }
        _ => None,
    };
    let guessed = pane_claim.is_none() && harness.as_harness() == Harness::Opencode;
    let mut effective_claim = pane_claim.clone().or(pane_side);
    let wait_row = flag(p, "wait_row")
        .then_some(WAIT_ROW_CAP)
        .unwrap_or(Duration::ZERO);
    let watch_row = flag(p, "watch_row");
    if !wait_row.is_zero() {
        wait_for_row(
            &home.registry_json(),
            &harness,
            &session_id,
            agent_self.as_deref(),
            wait_row,
        );
    }

    // A spawned session is joined at birth, so its preamble carriers fire.
    // The `spawn` word is the law read's strongest cause: fleet work from
    // birth (user law D2402).
    if launch_record.is_some() || agent_self.is_some() {
        if let Err(err) =
            crate::join_marker::write_marker(home.root(), &harness, &session_id, "spawn")
        {
            eprintln!("fno: spawn birth join marker write failed: {err}");
        }
    }

    // A headless one-shot touches no row: not a mint, and not a stamp on an
    // older row that shares its name (a verifier name repeats per session),
    // which would read that row live again.
    if flag(p, "no_row") {
        return Response::ok(req.id, json!({"stored": false, "dropped": "no_row"}));
    }

    // The mint prediction runs BEFORE the locked write: building the row does
    // transcript IO (title, model), which must not hold the registry lock.
    // The write closure re-decides absence under the lock.
    let pending_mint = crate::native_adopt::prepare_mint(
        home,
        &harness,
        &session_id,
        launch_record.as_ref(),
        launch_child_name.as_deref(),
        agent_self.as_deref(),
        transcript_path.as_deref(),
        source.as_deref(),
        report_cwd.as_deref(),
        str_field(p, "agent_substrate").as_deref(),
    );

    // A claude session reporting against an id a row ALREADY holds
    // (`pending_mint` is `None` exactly in that case, per
    // `native_adopt::prepare_mint`) may now run as a live `claude --bg` job
    // even though the row's substrate/pid are stale (e.g. the old pane went
    // away and the session was resumed under the claude daemon). The roster
    // shellout must not run under the registry write lock (same reasoning as
    // `prepare_mint`'s own transcript IO above), so it runs here, gated to
    // the one case that needs it: an existing claude row.
    let bg_refresh: Option<(String, u32)> =
        if harness.as_harness() == Harness::Claude && pending_mint.is_none() {
            let short = job_short
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::client_commands::derived_short_id(&session_id));
            // The union reader, not the ambient-only one: a row launched under an
            // isolated `--account` never shows up in `~/.claude`'s own roster, so
            // the ambient read alone would leave such a row's stale substrate/pid
            // unrefreshed forever.
            crate::claude_roster::read_all_agents_union()
                .live_bg_pid(&short)
                .map(|pid| (short, pid))
        } else {
            None
        };

    // The non-claude lineage restamp's liveness evidence (the retired Python
    // `_predecessor_observation`): the named row's recorded id and its
    // family-1 reachability, read BEFORE the lock so the probe never runs
    // under it. `None` reachability classifies as deferred, never as death.
    // The locked write trusts the verdict only while the row still names the
    // probed predecessor.
    let lineage_probe: Option<(String, Option<bool>)> = if harness.as_harness() != Harness::Claude {
        let stale = state::load_registry(&home.registry_json())
            .unwrap_or_default()
            .entries
            .into_iter()
            .find(|e| {
                e.harness_name() == harness
                    && agent_self
                        .as_deref()
                        .is_some_and(|n| e.name == n || e.aliases.iter().any(|a| a == n))
            })
            .and_then(|e| e.harness_session_id)
            .filter(|s| !s.is_empty() && s != &session_id);
        stale.map(|stale| {
            let verdict = crate::truth_probe::family1_truth_probe(&stale).and_then(|probe| {
                match probe.reachability.as_deref() {
                    Some("reachable") => Some(true),
                    Some("unreachable") => Some(false),
                    _ => None,
                }
            });
            (stale, verdict)
        })
    } else {
        None
    };

    let mut outcome = Outcome::Unknown;
    let mut row_name: Option<String> = None;
    // The freshness stamp every report leaves on the row: the capacity
    // reader's liveness source for rows no probe reaches (d-d0c63de7).
    let now_stamp = crate::daemon::now_rfc3339_like();
    // Set when this report is the successor's first self-identification: the
    // primary id filled on a promoted row. The manifest arm runs after the
    // registry write commits.
    let mut manifest_arm: Option<ManifestArm> = None;
    // Set when this report fills an empty primary id on the worker's own
    // row: spawn_guard's parked pending sessions row (the deferred open)
    // opens here, the same trigger the retired Python
    // `_flush_pending_session_row` fired on its first fill.
    let mut first_fill_name: Option<String> = None;
    // (name, old, new) when the report moved the matched row's cwd; the
    // event fires after the write commits, off the lock.
    let mut cwd_healed: Option<(String, String, String)> = None;
    // (name, predecessor, successor, classification word) for one applied
    // lineage transition, surfaced as `session_transition_classified` after
    // the write commits, the way the retired Python `_emit_and_ask_on_branch`
    // did. A deferred in-place correction stays silent, as in Python.
    let mut applied_transition: Option<(String, String, String, &'static str)> = None;
    if let Err(e) = state::update_registry(&home.registry_json(), |r| {
        if harness.as_harness() == Harness::Claude && source.as_deref() == Some("resume") {
            if let Some(job) = job_short.as_deref().filter(|job| !job.is_empty()) {
                let _ = crate::claude_adopt::follow_job_session(
                    &mut r.entries,
                    job,
                    &session_id,
                    transcript_path.as_deref(),
                );
            }
        }
        let mut found = find_row(&r.entries, &harness, &session_id, agent_self.as_deref());
        if let Some(claim) = effective_claim.as_ref().filter(|_| guessed) {
            match crate::pane_claim::guessed_seat(&r.entries, claim, &session_id) {
                crate::pane_claim::Seat::Fill(i)
                    if found.is_none()
                        && r.entries
                            .get(i)
                            .is_some_and(|e| e.harness_name() == harness) =>
                {
                    found = Some(Find::Named(i));
                }
                crate::pane_claim::Seat::Taken => effective_claim = None,
                _ => {}
            }
        }
        let Some(mut find) = found else {
            match &pending_mint {
                // A retirement that landed after the pre-read still wins.
                Some(mint)
                    if !mint.native
                        || !crate::native_adopt::retired_session(
                            home,
                            &harness,
                            &session_id,
                            launch_record.as_ref(),
                        ) =>
                {
                    let mut entry = mint.entry.clone();
                    entry.watch = watch_row;
                    entry.name = crate::native_adopt::unique_name(&r.entries, &entry.name);
                    // The report that mints the row is its first report.
                    entry.last_report_at = Some(now_stamp.clone());
                    entry.sandbox_transcript = sandbox_transcript.clone();
                    crate::node_bind::bind_adopted_node(&mut entry);
                    row_name = Some(entry.name.clone());
                    r.entries.push(entry);
                    let new_idx = r.entries.len() - 1;
                    if let Some(claim) = &effective_claim {
                        pane_rebind = crate::pane_claim::bind(&mut r.entries, new_idx, claim);
                    }
                    outcome = Outcome::Minted {
                        native: mint.native,
                    };
                }
                _ => {
                    outcome = Outcome::Unknown;
                }
            }
            return;
        };
        let matched = match &find {
            Find::Holds(i) | Find::Backfill(i) | Find::Named(i) => *i,
        };
        let entry = r
            .entries
            .get_mut(matched)
            .expect("find_row returned an existing registry index");
        // A watched run that joins an older row by name makes that row watched.
        entry.watch |= watch_row;
        // A child cannot share its parent's conversation. This provenance
        // proves an inherited placeholder; UUID shape alone proves nothing.
        if entry.harness_name() == harness
            && entry.origin.as_deref() == Some("spawn")
            && entry.harness_session_id.as_deref().is_some_and(|primary| {
                !primary.is_empty()
                    && primary != session_id
                    && Some(primary) == entry.spawned_by_session.as_deref()
            })
        {
            if entry.session_id == entry.harness_session_id {
                entry.session_id = Some(session_id.clone());
            }
            if entry.related_session_id.as_deref() == Some(session_id.as_str()) {
                entry.related_session_id = None;
            }
            find = Find::Backfill(matched);
        }
        // Whether THIS report's session_id is becoming (or already is) the
        // row's PRIMARY harness_session_id, as opposed to filling or
        // matching the one optional RELATED slot. The bg-refresh stamp below
        // must only fire on the primary case: `to_claude_thread` writes
        // `harness_session_id`/`claude_session_uuid` from the id it is
        // handed, and stamping a related id there would overwrite the row's
        // real primary identity with a secondary one.
        let mut session_is_primary = true;
        let idx = match find {
            Find::Holds(i) => {
                // An operator row's own re-identification (`claude
                // --resume` typed into a pane); a worker's mux is the
                // keeper's business, not this report's.
                if r.entries[i].origin.as_deref() == Some("operator") {
                    if let Some(claim) = &effective_claim {
                        pane_rebind = crate::pane_claim::bind(&mut r.entries, i, claim);
                    }
                }
                // `entry_holds_session` matches today only through the
                // row's primary identity fields, never `related_session_id`
                // - but that is an invariant of its current definition, not
                // of this match arm, so the same primary-vs-related check
                // the Named arm makes below is repeated here rather than
                // trusted to stay true forever.
                if r.entries[i].harness_session_id.as_deref() != Some(session_id.as_str())
                    && r.entries[i].related_session_id.as_deref() == Some(session_id.as_str())
                {
                    session_is_primary = false;
                }
                i
            }
            Find::Backfill(i) => {
                // The same write the report store path makes: the canonical
                // id plus the in-memory alias, named by the ROW's harness.
                let entry = r
                    .entries
                    .get_mut(i)
                    .expect("find_row returned an existing registry index");
                entry.harness_session_id = Some(session_id.clone());
                entry.backfill_harness_aliases();
                promoted_first_fill(entry, &mut manifest_arm);
                first_fill_name = Some(entry.name.clone());
                // `wait_row` is the pane-worker marker (parity with the
                // retired Python heal's `FNO_AGENT_ROW_PENDING` gate): only a
                // pane-substrate worker's row may take a pane bind here.
                if !wait_row.is_zero() {
                    if let Some(claim) = &effective_claim {
                        pane_rebind = crate::pane_claim::bind(&mut r.entries, i, claim);
                    }
                }
                i
            }
            Find::Named(i) => {
                let entry = &r.entries[i];
                let primary = entry.harness_session_id.as_deref().unwrap_or("");
                let related = entry.related_session_id.as_deref().unwrap_or("");
                let mut target = i;
                if primary.is_empty() {
                    r.entries[i].harness_session_id = Some(session_id.clone());
                    promoted_first_fill(&r.entries[i], &mut manifest_arm);
                    first_fill_name = Some(r.entries[i].name.clone());
                } else if related == session_id.as_str() {
                    // already held additively; the field stamps below still
                    // land, but session_id names the RELATED id here, not
                    // the primary - the bg-refresh stamp must not run.
                    session_is_primary = false;
                } else if related.is_empty() {
                    // A callee-minted harness (agy) spawns on fno's provisional
                    // uuid: the report's id is the harness's own and promotes
                    // to primary instead of holding both.
                    let callee_minted = crate::harness_capabilities::HarnessContract::packaged()
                        .ok()
                        .and_then(|c| c.harness.get(entry.harness_name()).cloned())
                        .map(|arm| arm.session_binding.strategy == "callee-minted-read-back")
                        .unwrap_or(false);
                    if callee_minted {
                        r.entries[i].harness_session_id = Some(session_id.clone());
                    } else if harness.as_harness() != Harness::Claude {
                        // The lineage restamp (the retired Python
                        // `restamp_harness_session_id`): a non-claude row's
                        // re-minted id classifies against the recorded one's
                        // family-1 reachability and either moves the row in
                        // place (dead or unevidenced predecessor, no role) or
                        // forks an independently addressable branch (live
                        // predecessor; also a role row with no evidence,
                        // whose authority is never overwritten on a guess).
                        // The additive related slot stays claude-only.
                        let stale = primary.to_string();
                        let probed_mismatch = lineage_probe
                            .as_ref()
                            .is_some_and(|(probed, _)| probed != &stale);
                        if !probed_mismatch {
                            let reachable = lineage_probe
                                .as_ref()
                                .and_then(|(probed, verdict)| {
                                    (probed == &stale).then_some(*verdict)
                                })
                                .flatten();
                            let role_present = r.entries[i].role_level.is_some();
                            // An OpenCode `/new` comes from the row's own
                            // pane: the tab moved on, though the old session
                            // still reads reachable.
                            let same_pane = harness.as_harness() == Harness::Opencode
                                && pane_claim.as_ref().is_some_and(|claim| {
                                    r.entries
                                        .get(i)
                                        .and_then(|e| e.mux.as_ref())
                                        .is_some_and(|m| {
                                            m.session == claim.session && m.pane_id == claim.pane_id
                                        })
                                });
                            let classification = if same_pane {
                                state::SessionTransition::Succession
                            } else {
                                state::classify_session_transition(&stale, &session_id, reachable)
                            };
                            let branch_needed =
                                matches!(classification, state::SessionTransition::Branch)
                                    || (role_present
                                        && classification == state::SessionTransition::Deferred);
                            if branch_needed {
                                let branch_base = format!(
                                    "{}-branch-{}",
                                    r.entries[i].name,
                                    crate::identity::canonical_handle(&session_id)
                                );
                                let mut branch_name = branch_base.clone();
                                let mut suffix = 2;
                                while r.entries.iter().any(|e| e.name == branch_name) {
                                    branch_name = format!("{branch_base}-{suffix}");
                                    suffix += 1;
                                }
                                let branch = r.entries[i].fork_for_session(
                                    &branch_name,
                                    &session_id,
                                    &stale,
                                );
                                let branch_name = branch.name.clone();
                                r.entries.push(branch);
                                target = r.entries.len() - 1;
                                applied_transition =
                                    Some((branch_name, stale, session_id.clone(), "branch"));
                            } else {
                                if !r.entries[i].apply_succession(&stale, &session_id) {
                                    // The row changed under us mid-write; leave
                                    // it alone rather than corrupt the history.
                                    return;
                                }
                                if classification == state::SessionTransition::Succession {
                                    applied_transition = Some((
                                        r.entries[i].name.clone(),
                                        stale,
                                        session_id.clone(),
                                        "succession",
                                    ));
                                }
                            }
                        }
                    } else {
                        r.entries[i].related_session_id = Some(session_id.clone());
                        outcome = Outcome::Stored {
                            related_filled: true,
                        };
                        session_is_primary = false;
                    }
                } else {
                    // A third distinct id: nothing written, both ids named -
                    // the same cap record_session_observation enforces.
                    outcome = Outcome::IdCap {
                        primary: primary.to_string(),
                        related: related.to_string(),
                    };
                    return;
                }
                // Same pane-worker gate as the backfill arm above.
                if !wait_row.is_zero() {
                    if let Some(claim) = &effective_claim {
                        pane_rebind = crate::pane_claim::bind(&mut r.entries, target, claim);
                    }
                }
                target
            }
        };
        // The Stored default only stands for the fills that did not set it.
        if !matches!(outcome, Outcome::Stored { .. }) {
            outcome = Outcome::Stored {
                related_filled: false,
            };
        }
        // The transport-key backfill: a row born identity-pending (the spawn
        // transaction persists the birth before the harness hands out the
        // session) reports with an empty `short_id`, and every reader that
        // joins on the transport key (`ask`, logs, attach) then refuses with
        // "no short id on file". The derived claude jobId prefix fills it at
        // the worker's first report, hex-guarded, never over a taken address
        // (the same guard the operator register's fresh row applies).
        let short_backfill: Option<String> = {
            let derived = job_short
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::client_commands::derived_short_id(&session_id));
            let hex_guarded = harness.as_harness() == Harness::Claude
                && derived.chars().count() == 8
                && derived
                    .chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
            (hex_guarded
                && !r.entries.iter().enumerate().any(|(i, e)| {
                    i != idx
                        && crate::register::address_taken(std::slice::from_ref(e), &derived, false)
                }))
            .then(|| derived)
        };
        let inherited_node = r
            .entries
            .get(idx)
            .and_then(|entry| crate::native_adopt::inherited_node(entry, &r.entries));
        let entry = &mut r.entries[idx];
        if let Some(node) = inherited_node {
            entry.node = Some(node);
            entry.node_basis = Some("parent".to_string());
        }
        if entry.status == AgentStatus::Spawning {
            entry.status = AgentStatus::Live;
        }
        if let Some(tp) = &transcript_path {
            entry.transcript_path = Some(tp.clone());
        }
        if sandbox_transcript.is_some() {
            entry.sandbox_transcript = sandbox_transcript.clone();
        }
        if let Some(src) = &source {
            entry.start_source = Some(src.clone());
        }
        // A pane row's live ref is its `mux`; a transport key beside it is
        // refused at the write, which would drop the whole report.
        if entry.short_id.is_empty() && entry.mux.is_none() {
            if let Some(short) = &short_backfill {
                entry.short_id = short.clone();
            }
        }
        entry.last_report_at = Some(now_stamp.clone());
        // The worker's cwd heal (the retired Python `heal_own_cwd`): the
        // spawner mints the row with the spawn directory; the worker's own
        // report makes the registry's cwd answer "where does this worker
        // work" for every reader that joins on it. Keyed on --agent-self,
        // like the Python hook: an operator report never moves a row's cwd
        // (a daemon-hosted reporter's cwd is the serve daemon's, not the
        // session's).
        if let (true, Some(new_cwd)) = (agent_self.is_some(), report_cwd.as_deref()) {
            if entry.cwd != new_cwd {
                cwd_healed = Some((entry.name.clone(), entry.cwd.clone(), new_cwd.to_string()));
                entry.cwd = new_cwd.to_string();
            }
        }
        crate::pane_claim::record_pid(entry, effective_claim.as_ref(), pane_rebind.is_some());
        if let Some((short, pid)) = &bg_refresh {
            // A row already past its live lifetime (exited, retired, ...)
            // never gets reanimated by a roster hit on a recycled pid or
            // short id; only a row the status ladder still calls live-ish
            // takes the flip. Nor does a report naming the row's RELATED
            // (not primary) session id: `to_claude_thread` would overwrite
            // the real primary identity with the related one.
            if session_is_primary && crate::spawn_gate::status_is_liveish(&entry.status) {
                crate::convert::client_resume::to_claude_thread(
                    entry,
                    short,
                    Some(*pid),
                    &session_id,
                );
            }
        }
        row_name = Some(entry.name.clone());
    }) {
        // The heal's visible half on a failed write, the way the retired
        // Python `_heal_row_cwd` failed open: name the error, keep going.
        if let (true, Some(_)) = (agent_self.is_some(), report_cwd.as_deref()) {
            let _ = emitter.emit(
                "session_cwd_heal_failed",
                &json!({"provider": harness, "name": agent_self, "error": e.to_string()}),
            );
        }
        return Response::err(
            req.id,
            ErrorCode::Internal,
            format!("registry write failed during session report: {e}"),
        );
    }

    // The successor's first report is the manifest arm point (Python's
    // `_arm_role_after_identification`): spawn-time succession has no successor
    // id at settle, so the transfer leaves the manifest naming the outgoing
    // session and the successor holds with no levers until this rewrite names it.
    if let Some(arm) = manifest_arm {
        arm_role_manifest(
            &arm,
            &home.registry_json(),
            &session_id,
            row_name.as_deref(),
            emitter,
        );
    }

    // The row moved to a new pane: announce it, same kind and nested
    // old/new shape the retired Python heal already emitted
    // (`_heal_own_mux_ref`); the schema's legacy entry for this kind needs
    // no change. A repeat report on the same pane leaves this unset.
    if let Some((old, new)) = pane_rebind {
        let _ = emitter.emit(
            "session_pane_rebound",
            &json!({
                "old": old,
                "new": new,
                "name": row_name,
                "harness": harness,
            }),
        );
    }

    // The worker's report moved the row's cwd: announce it with old and new,
    // the same fields the retired Python heal emitted (register_session.py's
    // `session_cwd_healed`: provider, name, old, new).
    if let Some((name, old, new)) = cwd_healed {
        if harness.as_harness() == Harness::Codex {
            if let Err(error) = crate::launch_access::moved(&session_id, &new) {
                eprintln!("the new folder of {name} is not on record: {error}");
            }
        }
        let _ = emitter.emit(
            "session_cwd_healed",
            &json!({
                "provider": harness,
                "name": name,
                "old": old,
                "new": new,
            }),
        );
    }

    // One applied lineage transition, the fields the retired Python
    // `emit_session_transition` carried (name, harness, predecessor and
    // successor ids, classification, source).
    if let Some((name, predecessor, successor, classification)) = applied_transition {
        let _ = emitter.emit(
            "session_transition_classified",
            &json!({
                "name": name,
                "harness": harness,
                "predecessor_session_id": predecessor,
                "successor_session_id": successor,
                "classification": classification,
                "source": source,
            }),
        );
        // The only transition the operator hears about: a branch fork,
        // once per edge.
        if classification == "branch" {
            notify_branch_fork(&name, &harness, &predecessor, &successor);
        }
    }

    // The worker's first id observation opens spawn_guard's parked pending
    // sessions row, the trigger the retired Python `_flush_pending_session_row`
    // fired. The open touches the graph store, so it runs off the RPC path in
    // a thread; a provenance miss is never an error and never fails the
    // report.
    if let Some(name) = first_fill_name {
        spawn_pending_open(home, &name, &session_id);
    }

    // `/clear` and a fork mint a new claude id whose only link to the old
    // one is a transcript record claude writes after this hook returns.
    if harness.as_harness() == Harness::Claude
        && matches!(source.as_deref(), Some("clear" | "resume" | "startup"))
    {
        if let (Some(transcript), Some(src)) = (transcript_path.as_deref(), source.as_deref()) {
            crate::session_lineage::spawn_follow(home, emitter, &session_id, transcript, src);
        }
    }

    match outcome {
        Outcome::Minted { native } => {
            // A native launch's birth names its parent through the record and
            // carries `launch: "native"` (decision D7). Every key a spawned
            // birth carries is present (pid unknown at adopt rides null); the
            // superset test pins the rule.
            if native {
                if let Some(record) = &launch_record {
                    let lineage = crate::state::Lineage::captured((
                        Some(record.launcher_session.clone()),
                        record.launcher_harness.clone(),
                        record.launcher_cwd.clone(),
                    ));
                    let extras = json!({
                        "spawn_id": crate::launch_record::file_key(record),
                        "harness_session_id": session_id.clone(),
                        "cwd": record.launch.cwd.clone(),
                        "substrate": crate::launch_record::native_substrate_word(&harness),
                        "pid": Value::Null,
                        "launch": "native",
                    });
                    let name = row_name.clone().unwrap_or_default();
                    let _ = emitter.emit(
                        "agent_spawned",
                        &crate::spawn_edge::birth_event(&name, &lineage, extras),
                    );
                }
            }
            let _ = emitter.emit(
                "session_report_stored",
                &json!({
                    "name": row_name,
                    "harness": harness,
                    "session_id": session_id,
                    "related_filled": false,
                    "minted": if native { "native" } else { "operator" },
                    "source": source,
                }),
            );
            Response::ok(
                req.id,
                json!({"stored": true, "minted": if native { "native" } else { "operator" }}),
            )
        }
        Outcome::Stored { related_filled } => {
            let _ = emitter.emit(
                "session_report_stored",
                &json!({
                    "name": row_name,
                    "harness": harness,
                    "session_id": session_id,
                    "related_filled": related_filled,
                    "source": source,
                }),
            );
            Response::ok(
                req.id,
                json!({"stored": true, "related_filled": related_filled}),
            )
        }
        Outcome::Unknown => {
            // Ruling d-1538e896: a reaped worker whose mint was refused still
            // reports, so its harness session goes too. Other rowless
            // sessions are left alone.
            if harness.as_harness() == Harness::Claude
                && (launch_record.is_some() || agent_self.is_some())
                && crate::native_adopt::retired_session(
                    home,
                    &harness,
                    &session_id,
                    launch_record.as_ref(),
                )
            {
                remove_retired_claude_session(&session_id);
            }
            let _ = emitter.emit(
                "session_report_dropped",
                &json!({"harness": harness, "session_id": session_id, "reason": "unknown_session"}),
            );
            Response::ok(
                req.id,
                json!({"stored": false, "dropped": "unknown_session"}),
            )
        }
        Outcome::IdCap { primary, related } => {
            let _ = emitter.emit(
                "session_report_dropped",
                &json!({
                    "harness": harness,
                    "session_id": session_id,
                    "reason": "id_cap",
                    "recorded": [primary, related],
                }),
            );
            Response::ok(
                req.id,
                json!({"stored": false, "dropped": "id_cap", "recorded": [primary, related]}),
            )
        }
    }
}

/// The fields the pane-side lookup reads from `fno mux pane keeper list --json`.
#[derive(serde::Deserialize)]
struct KeeperRow {
    session: Option<String>,
    child_pid: Option<u64>,
    socket: Option<String>,
    stale: Option<Value>,
}

/// The pane-side lookup for a daemon-hosted harness: reads keeper pane truth
/// (`fno mux pane ls --json`, `fno mux pane keeper list --json`, joined on
/// child_pid; the keeper row supplies the mux session the pane row lacks)
/// and census process truth, then hands both to the pure
/// `pane_claim::from_pane_side`. Fail-soft by contract: a missing fno
/// binary, a downed mux, or unparseable output returns None, and the row
/// still registers through the report arms unbound.
pub(crate) fn pane_side_lookup(
    harness: &str,
    report_cwd: &str,
    claimed: &[(String, u64)],
    by_submit: bool,
) -> Option<crate::pane_claim::PaneClaim> {
    let fno = crate::loopcheck::loopcheck_fno_bin();
    let panes_out = std::process::Command::new(&fno)
        .args(["mux", "pane", "ls", "--json"])
        .env(crate::join_marker::NO_JOIN_ENV, "1")
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !panes_out.status.success() {
        return None;
    }
    let keepers_out = std::process::Command::new(&fno)
        .args(["mux", "pane", "keeper", "list", "--json"])
        .env(crate::join_marker::NO_JOIN_ENV, "1")
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !keepers_out.status.success() {
        return None;
    }
    let panes: Vec<Value> = serde_json::from_slice(&panes_out.stdout).ok()?;
    let keepers: Vec<KeeperRow> = serde_json::from_slice(&keepers_out.stdout).ok()?;
    let mut pane_rows: Vec<crate::pane_claim::PaneRow> = Vec::new();
    for keeper in &keepers {
        let (Some(session), Some(child)) = (keeper.session.as_deref(), keeper.child_pid) else {
            continue;
        };
        if keeper.stale.is_some() {
            continue;
        }
        let Some(pane_row) = panes
            .iter()
            .find(|p| p.get("child_pid").and_then(Value::as_u64) == Some(child))
        else {
            continue;
        };
        pane_rows.push(crate::pane_claim::PaneRow {
            session: session.to_string(),
            pane_id: pane_row.get("pane_id").and_then(Value::as_u64).unwrap_or(0),
            child_pid: child as u32,
            cwd: pane_row
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            alt_cwd: pane_row
                .get("pane_cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            // The mux stamps this file at each Enter into the pane.
            submit_age: keeper
                .socket
                .as_deref()
                .filter(|_| by_submit)
                .map(|sock| std::path::Path::new(sock).with_extension("submit"))
                .and_then(|stamp| {
                    std::fs::metadata(stamp)
                        .ok()?
                        .modified()
                        .ok()?
                        .elapsed()
                        .ok()
                }),
        });
    }
    let table = crate::census::process_table();
    crate::pane_claim::from_pane_side(&pane_rows, &table.0, report_cwd, harness, claimed)
}

/// The promoted-row fields a manifest arm needs, copied out before the
/// registry write lock drops.
pub(crate) struct ManifestArm {
    row: String,
    scope: String,
    cwd: String,
    harness: Option<String>,
    role_level: Option<u32>,
    role_grantor: Option<String>,
    model: Option<String>,
}

/// The promoted-row read that decides the arm: a role stamp plus a scope on
/// the row the report just identified, with the row's own harness so the
/// rebind never leaves the manifest naming the arming path's harness.
pub(crate) fn promoted_first_fill(entry: &RegistryEntry, out: &mut Option<ManifestArm>) {
    if entry.role_level.is_none() {
        return;
    }
    if let Some(scope) = entry.role_scope.as_deref().filter(|s| !s.is_empty()) {
        *out = Some(ManifestArm {
            row: entry.name.clone(),
            scope: scope.to_string(),
            cwd: entry.cwd.clone(),
            harness: entry.harness.clone().filter(|h| !h.trim().is_empty()),
            role_level: entry.role_level,
            role_grantor: entry.role_grantor.clone(),
            model: entry.requested_model.clone(),
        });
    }
}

/// Rebind one scope's lead manifest to the session that just identified
/// itself, fail-soft: a failed write emits `role_manifest_arm_failed` and
/// never fails the report. A scope with no manifest yet is the bg shape:
/// the settle could only pass the row's short id, the guard refused it, and
/// the receipt said the manifest was NOT armed. The heal just proved a
/// transcript-matchable id, so this is the arm point: the same guarded
/// writer the settle and grant paths run, which also keeps a lead loop
/// that is off writing nothing. `harness` rides when the row carries one,
/// so a manifest naming the predecessor's harness never outlives the
/// succession.
pub(crate) fn arm_role_manifest(
    arm: &ManifestArm,
    registry: &Path,
    session_id: &str,
    row_name: Option<&str>,
    emitter: &EventEmitter,
) {
    let scope = &arm.scope;
    let fail = |error: String| {
        let _ = emitter.emit(
            "role_manifest_arm_failed",
            &json!({
                "name": row_name,
                "scope": scope,
                "session_id": session_id,
                "error": error,
            }),
        );
    };
    // The stop hook matches the manifest id against the transcript basename,
    // so only a full uuid may name itself (the same shape the settle and
    // grant arms refuse).
    if !fno_mail::session::is_uuid_shape(session_id) {
        return;
    }
    let Some(space) = crate::paths::space_dir_opt(Path::new(&arm.cwd)) else {
        return;
    };
    let path = match crate::lead_state::manifest_path(&space, scope) {
        Ok(path) => path,
        Err(e) => return fail(e),
    };
    if !path.is_file() {
        // Never armed: write it fresh, carrying the role fields the settle
        // stamp would have used (the rebind below cannot run on a file that
        // is not there). Re-decide against the committed row first: a vacate
        // that committed while this report ran would otherwise re-arm a
        // scope whose role is gone (the vacate's own remove already ran, so
        // nothing would correct the phantom). An unreadable registry keeps
        // the write (fail-soft; the guarded writer stays the last word).
        if !role_still_stands(registry, &arm.row) {
            return;
        }
        let spec = crate::lead_state::ManifestSpec {
            scope: scope.clone(),
            harness_session_id: Some(session_id.to_string()),
            owner_cwd: Some(arm.cwd.clone()),
            role_level: arm.role_level.map(|l| json!(l)),
            role_scope: Some(scope.clone()),
            role_grantor: arm.role_grantor.clone(),
            model: arm.model.clone(),
            harness: arm.harness.clone(),
            ..Default::default()
        };
        let lead_on = crate::lead_state::lead_loop_enabled(Path::new(&arm.cwd));
        if let Err(e) = crate::lead_state::arm_manifest(&space, &spec, lead_on) {
            fail(e);
        }
        return;
    }
    let mut fields = vec![("harness_session_id", session_id)];
    if let Some(row_harness) = &arm.harness {
        fields.push(("harness", row_harness.as_str()));
    }
    if let Err(e) = crate::lead_state::set_manifest_fields(&space, scope, &fields, None) {
        fail(e);
    }
}

/// True while the named row still holds a role stamp: the concurrent-vacate
/// re-check the fresh arm runs against the committed registry just before it
/// writes. An unreadable registry reads true, so a transient read cannot
/// strand a role whose heal already proved its id (fail-soft, like every
/// arm here).
fn role_still_stands(registry: &Path, row_name: &str) -> bool {
    let Ok(doc) = crate::daemon::load_registry_asserted(registry) else {
        return true;
    };
    doc.entries.iter().any(|e| {
        e.name == row_name
            && e.role_level.is_some()
            && e.role_scope.as_deref().is_some_and(|s| !s.is_empty())
    })
}

// ---------------------------------------------------------------------------
// client side: fno-agent session-report

/// `--harness` (required), `--agent-self`, `--launch-name`, `--session-id`,
/// `--wait-row`.
fn build_session_report_params(rest: &[String]) -> Result<Value, String> {
    let mut params = Map::new();
    let mut it = crate::client_commands::expand_eq(rest).into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--harness" => {
                params.insert(
                    "harness".into(),
                    Value::String(it.next().ok_or("--harness needs a value")?),
                );
            }
            "--agent-self" => {
                params.insert(
                    "agent_self".into(),
                    Value::String(it.next().ok_or("--agent-self needs a value")?),
                );
            }
            "--agent-substrate" => {
                params.insert(
                    "agent_substrate".into(),
                    Value::String(it.next().ok_or("--agent-substrate needs a value")?),
                );
            }
            "--launch-name" => {
                params.insert(
                    "launch_name".into(),
                    Value::String(it.next().ok_or("--launch-name needs a value")?),
                );
            }
            "--session-id" => {
                params.insert(
                    "session_id".into(),
                    Value::String(it.next().ok_or("--session-id needs a value")?),
                );
            }
            "--wait-row" => {
                params.insert("wait_row".into(), Value::Bool(true));
            }
            "--origin-only" => {
                params.insert("origin_only".into(), Value::Bool(true));
            }
            other => return Err(format!("unknown flag: {other}")),
        }
    }
    if params.get("harness").and_then(Value::as_str).is_none() {
        return Err("session-report needs --harness".into());
    }
    Ok(Value::Object(params))
}

/// The raw hook payload rides on stdin verbatim; the daemon parses it. A
/// terminal (or unreadable) stdin means no payload - flags carry the report.
fn read_stdin_payload() -> Option<Value> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return None;
    }
    let mut buf = Vec::new();
    let read = std::io::stdin()
        .lock()
        .by_ref()
        .take(MAX_PAYLOAD_BYTES)
        .read_to_end(&mut buf);
    read.ok()?;
    serde_json::from_slice::<Value>(&buf)
        .ok()
        .filter(Value::is_object)
}

fn read_spool(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|raw| {
            raw.lines()
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn write_spool(path: &Path, lines: &[String]) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let tmp = parent.join(format!(".spool.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Exclusive lock over one spool read-modify-write. Concurrent reporters
/// (a fleet starting while the daemon is down, exactly when the spool is
/// needed) would otherwise each rename a private replacement over the
/// others' frames. Same sidecar-flock pattern as the registry.
fn spool_lock(path: &Path) -> Option<crate::chokepoint::Held> {
    crate::chokepoint::take(
        &crate::chokepoint::SESSION_SPOOL,
        &path.with_extension("lock"),
    )
    .ok()
}

/// Best-effort: a spool failure loses the frame rather than blocking the hook.
fn spool_request(home: &AgentsHome, req: &Request) {
    let line = json!({"method": req.method, "params": req.params}).to_string();
    let path = home.agent_hooks_spool();
    let _guard = spool_lock(&path);
    let mut lines = read_spool(&path);
    lines.push(line);
    if lines.len() > SPOOL_CAP_FRAMES {
        lines.drain(..lines.len() - SPOOL_CAP_FRAMES);
    }
    write_spool(&path, &lines);
}

enum Drain {
    /// Sent, or never going to send: drop the frame.
    Drop,
    /// Daemon down: keep the frame and stop draining.
    Keep,
}

async fn drain_attempt(home: &AgentsHome, line: &str) -> Drain {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Drain::Drop; // a frame we cannot parse can never send
    };
    let Some(method) = v.get("method").and_then(Value::as_str) else {
        return Drain::Drop;
    };
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    let req = Request::new(1, method.to_string(), params);
    match tokio::time::timeout(DRAIN_TIMEOUT, crate::client::call_if_running(home, &req)).await {
        Ok(Ok(_)) => Drain::Drop,
        // Down mid-drain: stop; the rest of the spool stays for next time.
        Ok(Err(crate::client::ClientError::DaemonNotRunning))
        | Ok(Err(crate::client::ClientError::DaemonUnresponsive { .. }))
        | Err(_) => Drain::Keep,
        // A real refusal (bad params) is not coming back: drop.
        Ok(Err(_)) => Drain::Drop,
    }
}

/// Pop the oldest frame under the lock; the caller sends it off-lock. A kill
/// between the pop and the send loses that one frame - the same bounded
/// window the rewrite-after-send shape had.
fn pop_spool(path: &Path) -> Option<String> {
    let _guard = spool_lock(path)?;
    let mut lines = read_spool(path);
    if lines.is_empty() {
        return None;
    }
    let line = lines.remove(0);
    write_spool(path, &lines);
    Some(line)
}

fn unpop_spool(path: &Path, line: &str) {
    if let Some(_guard) = spool_lock(path) {
        let mut lines = read_spool(path);
        lines.insert(0, line.to_string());
        write_spool(path, &lines);
    }
}

/// Replay the spool, FIFO. Called BEFORE the caller's own report is sent: a
/// spooled startup frame must land before a newer resume report, or the
/// replay would regress the row's transcript/source stamps to stale values.
async fn drain_spool(home: &AgentsHome) {
    let path = home.agent_hooks_spool();
    loop {
        let Some(line) = pop_spool(&path) else { return };
        if let Drain::Keep = drain_attempt(home, &line).await {
            unpop_spool(&path, &line);
            return;
        }
    }
}

/// Write the origin record beside this session's transcript (see
/// `crate::session_origin`). Best effort: an error never fails the hook. A
/// source of `resume` writes nothing: the record names the machine a session
/// BEGAN on, and a resume is not that machine's claim to make.
fn record_origin(params: &Value) {
    let payload = params.get("payload");
    let source = payload
        .and_then(|p| p.get("source"))
        .or_else(|| params.get("source"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if source == "resume" {
        return;
    }
    let harness = params
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let sid = payload
        .and_then(|p| p.get("session_id"))
        .or_else(|| params.get("session_id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if sid.is_empty() {
        return;
    }
    let transcript = payload
        .and_then(|p| p.get("transcript_path"))
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .or_else(|| {
            if harness.as_harness() == Harness::Codex {
                crate::codex_store::codex_rollout_path(None, sid)
            } else {
                None
            }
        });
    let Some(transcript) = transcript else {
        return;
    };
    let _ = crate::session_origin::write_if_absent(
        &crate::session_origin::SessionOrigin::for_this_machine(harness, sid, &transcript),
    );
}

/// Claim the launch record this session is the child of, and stamp its
/// node's first-launch edge (see `crate::launch_record`). Every harness sends
/// this report, so this is the one claim point. A resume is not a launch.
/// Returns the claimed record and the child's own name (the launch-record
/// claim already matched on it), so the report can carry both to the daemon
/// and the adopt overlays the record onto the minted row.
fn claim_launch(
    params: &Value,
    home: &AgentsHome,
) -> (Option<crate::launch_record::Record>, Option<String>) {
    let field = |key: &str| {
        params
            .get("payload")
            .and_then(|p| p.get(key))
            .or_else(|| params.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let session_id = field("session_id");
    if field("source") == "resume" || session_id.is_empty() {
        return (None, None);
    }
    let cwd = Some(field("cwd"))
        .filter(|c| !c.is_empty())
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|d| d.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    // The child's name: the env identity, else the claim-only name a reporter
    // with no env passes (the shared-serve title). It matches a NAMED record
    // or nothing; it never flavors a mint - agent_self keeps that monopoly.
    let child_name = crate::launch_record::child_name_from_env().or_else(|| {
        params
            .get("launch_name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    });
    let child = crate::launch_record::Child {
        harness: field("harness"),
        session_id,
        cwd,
        name: child_name.clone(),
        started_at_ms: crate::claims::now_ms(),
        job_short: crate::launch_record::claude_job_short(),
    };
    let record = crate::launch_record::claim_and_stamp(
        home.root(),
        &crate::backlog::settings::graph_path(),
        &child,
    );
    (record, child_name)
}

/// The `report` command's dispatcher. `--kind session` selects the SessionStart
/// transport; every other invocation is the inside-leg report, unchanged. The
/// SessionStart form rides the EXISTING action because the client action list
/// is shrink-only: no new command, only an argument on `report`.
pub async fn run_report_dispatch(rest: &[String], home: &AgentsHome) -> i32 {
    let args = crate::client_commands::expand_eq(rest);
    let mut is_session = false;
    let mut stripped: Vec<String> = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == "--kind" {
            match it.next() {
                Some(v) if v == "session" => {
                    is_session = true;
                    continue;
                }
                // The session join rides the same action: no command is added.
                Some(v) if v == "join" => {
                    let rest: Vec<String> = it.collect();
                    let mut join_args = stripped;
                    join_args.extend(rest);
                    return crate::join_marker::run_join(&join_args, home);
                }
                other => {
                    stripped.push(a);
                    if let Some(v) = other {
                        stripped.push(v);
                    }
                    continue;
                }
            }
        }
        stripped.push(a);
    }
    if !is_session {
        return crate::client_commands::run_report(rest, home).await;
    }
    run_session_report(&stripped, home).await
}

/// Stamp the three row words onto a session report, each decided once here.
/// `no_row` drops the row at the daemon, `watch_row` keeps a one-shot a person
/// asked to watch on the sideline, and `agent_substrate` files a hand-typed
/// print run as headless. `claimed` says a launch record names this session.
fn stamp_row_words(params: &mut Value, claimed: bool) {
    let agent_self = params.get("agent_self").and_then(Value::as_str);
    let harness = params.as_object().and_then(|p| str_field(p, "harness"));
    let no_row = agent_self.is_some() && std::env::var(NO_ROW_ENV).ok().as_deref() == agent_self;
    // A claimed launch record makes this an fno child even without an
    // FNO_AGENT_SELF, so only an unclaimed print-mode run drops its row.
    let print_mode = !claimed
        && print_mode_run(
            agent_self,
            harness.as_deref(),
            std::env::var("CLAUDE_CODE_ENTRYPOINT").ok().as_deref(),
        );
    // A row a person asked to watch keeps its sideline place. A headless
    // lane keeps every row but takes the watch opt-in off its claude child,
    // so the substrate word with no opt-in names an unwatched run.
    let show_row = std::env::var(crate::claude_ask::SHOW_ROW_ENV)
        .ok()
        .as_deref()
        == Some("1");
    let unwatched_headless =
        !show_row && std::env::var("FNO_AGENT_SUBSTRATE").ok().as_deref() == Some("headless");
    let watch_row = crate::claude_ask::watch_row_run(
        agent_self,
        harness.as_deref(),
        show_row,
        no_row || unwatched_headless,
    );
    // A print run typed by hand files as headless, so its row stays off the
    // sideline: nobody types into it, and it prints in the shell that started
    // it. A hand session mints a row here only under the auto-register config
    // or a law trigger it already carries. One adopted later mints through the
    // register door, which asks the same question.
    let hand_print = !claimed && crate::claude_ask::hand_typed_print_run(harness.as_deref());
    // An object write, never an index: the clippy ratchet refuses a new one.
    if let Some(obj) = params.as_object_mut() {
        if no_row || print_mode {
            obj.insert("no_row".to_string(), Value::Bool(true));
        }
        if watch_row {
            obj.insert("watch_row".to_string(), Value::Bool(true));
        }
        if hand_print {
            obj.insert(
                "agent_substrate".to_string(),
                Value::String("headless".into()),
            );
        }
    }
}

/// `fno-agent report --kind session --harness <name> [--agent-self <row>]
/// [--launch-name <record>] [--session-id <id>] [--wait-row]` - the thin
/// SessionStart transport. The
/// raw hook payload rides on stdin. Never lazy-starts a daemon; spools to a
/// capped file when it is down. Always exits 0 on a delivered-or-spooled
/// report, so a session start never blocks and never reds.
pub async fn run_session_report(rest: &[String], home: &AgentsHome) -> i32 {
    let params = match build_session_report_params(rest) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("fno-agent: {msg}");
            return 2;
        }
    };
    let mut params = params;
    if let Some(payload) = read_stdin_payload() {
        params["payload"] = payload;
    }
    let harness = params.as_object().and_then(|p| str_field(p, "harness"));
    // A shared OpenCode service carries another pane's name, in the flag the
    // plugin passed and in the env the launch claim reads.
    if harness.as_deref() == Some("opencode")
        && crate::pane_claim::in_opencode_service(
            &crate::spawn_context::ancestry_table(),
            std::os::unix::process::parent_id(),
        )
    {
        std::env::remove_var("FNO_AGENT_SELF");
        if let Some(object) = params.as_object_mut() {
            object.remove("agent_self");
        }
    }
    let (record, child_name) = claim_launch(&params, home);
    stamp_row_words(&mut params, record.is_some());
    record_origin(&params);
    if let Some(record) = &record {
        // A claimed record rides the request: the daemon adopts this session
        // as the launcher's child even when no row exists yet.
        params["launch_record"] = serde_json::to_value(record).unwrap_or(Value::Null);
        if let Some(name) = child_name {
            params["launch_child_name"] = Value::String(name);
        }
    }
    // A proven pane claim rides the request too: a session outside any
    // pane, or one the ancestry walk cannot prove, pays nothing and adds
    // nothing. Without one, the reporter's working directory rides instead,
    // so a daemon-hosted harness (opencode's plugin runs inside the
    // per-machine serve daemon) can still be bound from the pane side.
    if let Some(claim) = crate::pane_claim::ambient() {
        let pane = json!({"session": claim.session, "pane_id": claim.pane_id, "pid": claim.pid});
        if let Some(object) = params.as_object_mut() {
            object.insert("pane".to_string(), pane);
        }
    }
    // The report's cwd rides always now: the worker's own heal keys on it
    // (the retired Python hook passed --cwd on every worker report). An
    // operator report carrying one is inert: the daemon's heal is keyed on
    // --agent-self.
    if let Ok(cwd) = std::env::current_dir() {
        params["cwd"] = Value::String(cwd.display().to_string());
    }
    // The child's own claude-bg job head rides the report: the daemon uses
    // it to refuse a lineage id filling an unbound row's primary (the daemon
    // spare chain passes a dead worker's env down the process tree), so the
    // row is born bound to the session the launch actually produced.
    if harness.as_deref().map(Harness::parse) == Some(Harness::Claude) {
        if let Some(job) = crate::launch_record::claude_job_short() {
            if let Some(obj) = params.as_object_mut() {
                obj.insert("job_short".to_string(), Value::String(job));
            }
        }
    }
    // --origin-only writes the record and sends nothing - EXCEPT for a child
    // that claimed a launch record: the adopt must never lose the parent edge
    // to the origin-only path, so the report rides with the record attached.
    if params.get("origin_only").and_then(Value::as_bool) == Some(true) && record.is_none() {
        return 0;
    }
    let params_view = params.clone();
    let req = session_report_request(params);
    // FIFO: spooled frames go first, so a replayed startup report can never
    // regress the row behind the newer report this invocation carries. The
    // drain no-ops on an empty spool and keeps its frames when the daemon is
    // down; the send below then spools alongside them.
    drain_spool(home).await;
    let sent = match tokio::time::timeout(SEND_TIMEOUT, crate::client::call_if_running(home, &req))
        .await
    {
        Err(_) => false,
        Ok(Ok(resp)) => {
            // A refusal is an answer, not a delivery failure: spooling it
            // would replay the same refusal forever. Say it where the hook
            // log keeps it.
            if let crate::protocol::ResponsePayload::Err(e) = &resp.payload {
                eprintln!("fno-agent: session-report refused: {}", e.message);
            }
            true
        }
        Ok(Err(crate::client::ClientError::DaemonNotRunning)) => false,
        Ok(Err(crate::client::ClientError::DaemonUnresponsive { .. })) => false,
        Ok(Err(e)) => {
            eprintln!("fno-agent: session-report failed: {e}");
            return 1;
        }
    };
    if !sent && !is_foreign_frame(&params_view, record.is_some(), home) {
        spool_request(home, &req);
    }
    0
}

/// A SessionStart frame from a session nobody pointed at fno: it names an
/// id, carries no launch record and no `--agent-self`, and holds no join
/// marker. The daemon would drop it on replay, so a down daemon must not
/// leave its payload (session id, transcript path) on disk.
fn is_foreign_frame(params: &Value, has_record: bool, home: &AgentsHome) -> bool {
    /// The three fields the verdict reads. A frame that does not parse stays
    /// spooled: dropping is the claim, so it needs proof.
    #[derive(serde::Deserialize, Default)]
    struct FrameIdentity {
        #[serde(default)]
        harness: String,
        #[serde(default)]
        agent_self: Option<Value>,
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        payload: Option<PayloadIdentity>,
    }
    #[derive(serde::Deserialize, Default)]
    struct PayloadIdentity {
        #[serde(default)]
        session_id: String,
    }
    let Ok(frame) = serde_json::from_value::<FrameIdentity>(params.clone()) else {
        return false;
    };
    if has_record || frame.agent_self.is_some() {
        return false;
    }
    let session_id = frame
        .payload
        .map(|p| p.session_id)
        .filter(|s| !s.is_empty())
        .unwrap_or(frame.session_id);
    !session_id.is_empty()
        && !frame.harness.is_empty()
        && !crate::native_adopt::is_fno_session(home.root(), &frame.harness, &session_id)
}

/// `claude rm` for a reaped session that reported after its retirement,
/// off the report path: the removal shells out and must not hold the RPC.
fn remove_retired_claude_session(session_id: &str) {
    if cfg!(test) {
        return;
    }
    let mut entry = RegistryEntry::default();
    entry.harness = Some("claude".to_string());
    entry.harness_session_id = Some(session_id.to_string());
    entry.claude_session_uuid = Some(session_id.to_string());
    entry.short_id = crate::client_commands::derived_short_id(session_id);
    let _ = std::thread::spawn(move || {
        let _ = crate::gc_native::apply_active_surface_removal(&entry);
    });
}

/// The worker's first id observation opens spawn_guard's parked pending
/// sessions row (the trigger the retired Python `_flush_pending_session_row`
/// fired). The open touches the graph store, so it runs off the RPC path in
/// a thread; a provenance miss is never an error and never fails the report.
/// Tests skip the spawn: the wiring is one call, and the open itself is
/// unit-tested in `pending_session_row`.
fn spawn_pending_open(home: &AgentsHome, name: &str, session_id: &str) {
    if cfg!(test) {
        return;
    }
    let registry = home.registry_json();
    let graph = crate::backlog::settings::graph_path();
    let name = name.to_string();
    let session_id = session_id.to_string();
    let _ = std::thread::spawn(move || {
        let _ = crate::pending_session_row::open_parked_for(&registry, &graph, &name, &session_id);
    });
}

/// The branch fork's one operator notice, once per fork edge. It names no
/// node and no options a card could hold, so it is a notice, not a
/// question: inherit proceeds only through the voluntary claim-handover
/// path, which never force-releases the live predecessor.
fn notify_branch_fork(name: &str, harness: &str, predecessor: &str, successor: &str) {
    crate::operator_notice::notify_signal(
        &format!("session-transition-branch:{name}:{predecessor}:{successor}"),
        "forked",
        "session branch forked",
        &format!(
            "Branch {name} ({harness}) forked live session {predecessor} into {successor}. \
             It starts clean; to hand it the node, run from it: \
             fno agent claim acquire node:<id> --handover-from {predecessor}"
        ),
        Some("fno agent claim status"),
        0,
    );
}

#[cfg(test)]
#[path = "session_report_tests.rs"]
mod tests;
