//! The codex thread resume-and-recovery lane, moved shrink-only out of the
//! config hub's Rust sibling (this file carried 8.7k lines against a 5k
//! budget). One resume seam every caller goes through, plus the startup
//! recovery pass that re-hosts candidates.

use super::*;

/// A Codex thread row startup recovery may auto-resume: it needs a full
/// durable identity AND a status that was non-terminal when the daemon died.
/// `handle_stop` marks a stopped thread `Exited`; resurrecting that row on the
/// next daemon start would silently undo `fno agent session stop`. It also needs a
/// RECENT real turn: re-opening a month-idle row stamps it Live and
/// makes the app-server touch its rollout, which manufactures the very
/// liveness the ladder then trusts. Freshness reads the row's own turn
/// stamps - `last_message_at`, the inside-leg report, `created_at` - never
/// the rollout mtime.
pub(super) fn codex_thread_recovery_candidate(entry: &RegistryEntry, now_secs: u64) -> bool {
    codex_thread_resume_identity(entry).ok().flatten().is_some()
        && !entry.is_stopped_on_purpose()
        && crate::state::is_non_terminal(entry.status)
        && codex_thread_row_activity_is_fresh(entry, now_secs)
}

/// Startup-recovery freshness window: the same recency the liveness ladder's
/// rollout rung treats as "still advancing". A quiet row older than this is
/// still resumable on demand (every ask goes through
/// `ensure_codex_thread_handle`); starting it here would read it alive.
const RECOVERY_FRESH_SECS: u64 = crate::client_commands::CODEX_ROLLOUT_FRESH_SECS;

/// True when at least one row-recorded turn stamp parses and falls within
/// [`RECOVERY_FRESH_SECS`] of `now_secs`. Every stamp fails closed: absent,
/// unparseable, or future is stale, never fresh.
fn codex_thread_row_activity_is_fresh(entry: &RegistryEntry, now_secs: u64) -> bool {
    stamp_within(entry.last_message_at.as_deref(), now_secs)
        || entry
            .inside_leg
            .as_ref()
            .is_some_and(|report| report.received_within(now_secs, RECOVERY_FRESH_SECS))
        || stamp_within(Some(entry.created_at.as_str()), now_secs)
}

fn stamp_within(stamp: Option<&str>, now_secs: u64) -> bool {
    stamp
        .and_then(crate::state::rfc3339_like_to_secs)
        .is_some_and(|secs| secs <= now_secs && now_secs - secs <= RECOVERY_FRESH_SECS)
}

fn union_roots(granted: &[String], recorded: &[String]) -> Vec<String> {
    let mut roots = granted.to_vec();
    for root in recorded {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots
}

/// The handle that still reaches its actor. One whose connection dropped is
/// replaced by the next resume.
fn live_handle(
    threads: &std::collections::HashMap<String, CodexThreadHandle>,
    name: &str,
) -> Option<CodexThreadHandle> {
    threads.get(name).filter(|h| !h.is_gone()).cloned()
}

/// The row with the access its session was started with. Without a record and a
/// turn nothing confirms full access, so that thread is not loaded.
async fn settle_access(
    entry: &RegistryEntry,
    session_id: &str,
) -> Result<crate::launch_access::Settled, &'static str> {
    let (row, session) = (entry.clone(), session_id.to_string());
    let settled =
        tokio::task::spawn_blocking(move || crate::launch_access::settle(&row, &session)).await;
    let is_full = crate::codex_posture::entry_posture_is_full_access;
    let no_turn_yet = crate::launch_access::Basis::NoTurnYet;
    match settled.unwrap_or(Err(crate::launch_access::RECORD_UNREAD)) {
        Ok(settled) if settled.basis == no_turn_yet && is_full(entry) => {
            Err(crate::codex_inject::ACCESS_UNREAD)
        }
        settled => settled,
    }
}

fn access_refusal(entry: &RegistryEntry, why: &str) -> String {
    let name = &entry.name;
    format!("codex thread '{name}': its access is not known ({why}); resume refused")
}

/// Record the access of a thread, off the loop. A failure is announced. The
/// thread then has the access that codex's own file names.
pub(super) async fn record_access(
    ctx: &Ctx,
    name: &str,
    session_id: &str,
    access: crate::launch_access::Access,
    by: &'static str,
) {
    let session = session_id.to_string();
    let recorded = tokio::task::spawn_blocking(move || access.record(&session, by)).await;
    let error = match recorded {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error,
        Err(error) => error.to_string(),
    };
    ctx.emitter
        .emit(
            "daemon_recovery_error",
            &json!({"op": "record_codex_access", "name": name, "error": error}),
        )
        .ok();
}

/// Resume the thread with what its row records. A row that says the thread had
/// the bounded profile lets no turn start without it.
async fn resume_recorded(
    entry: &RegistryEntry,
    session_id: &str,
    cwd: PathBuf,
    posture: &crate::codex_posture::CodexPosture,
    carry: &crate::codex_thread::HarnessCarry,
) -> Result<crate::codex_thread::CodexThread, crate::codex_thread::ThreadDriverError> {
    let mut driver = crate::codex_thread::CodexThread::resume_with_state_dirs(
        cwd,
        session_id,
        entry.model.as_deref(),
        posture,
        entry.effort.as_deref(),
        &entry.granted_writable_roots,
        &carry.add_dirs,
        Some(&carry.config),
    )
    .await?;
    let bounded = !crate::codex_posture::entry_posture_is_full_access(entry);
    if bounded && entry.turn_policy_source.as_deref() == Some(crate::codex_profile::IN_ROW) {
        driver.had_profile();
    }
    Ok(driver)
}

pub(super) async fn ensure_codex_thread_handle(
    ctx: &Ctx,
    entry: &RegistryEntry,
) -> Result<CodexThreadHandle, String> {
    let threads = ctx.codex_threads.lock().await;
    let hosted = live_handle(&threads, &entry.name);
    drop(threads);
    if let Some(handle) = hosted {
        return Ok(handle);
    }
    let Some((session_id, _)) = codex_thread_resume_identity(entry)? else {
        return Err(format!("agent '{}' is not a Codex thread", entry.name));
    };
    let settled = settle_access(entry, &session_id)
        .await
        .map_err(|why| access_refusal(entry, why))?;
    settled.report(&ctx.home);
    let entry = &settled.row;
    let cwd = PathBuf::from(entry.cwd.trim());
    // A resumed thread with no cwd reads alive yet can never run a turn: the
    // app-server accepts the resume, so without this guard the daemon makes
    // its own liveness evidence for a dead row.
    if !cwd.is_dir() {
        return Err(format!(
            "codex thread '{}' cwd {} no longer exists; resume refused",
            entry.name,
            cwd.display()
        ));
    }
    // Connect OUTSIDE the lock. The resume now ensures the shared daemon
    // (which can take seconds to boot) and completes a network handshake, and
    // `codex_threads` is the map every other codex ask, stop and retask goes
    // through. Holding it across that await let one slow connect stall every
    // other codex thread on the machine, including the recovery loop.
    let carry = crate::codex_thread::parse_harness_args(&entry.harness_args).map_err(|reason| {
        format!(
            "codex thread '{}' stored harness_args refuse to re-parse: {reason}",
            entry.name
        )
    })?;
    let bounded = !crate::codex_posture::entry_posture_is_full_access(entry);
    // AC3-EDGE: read the spawn-time record BEFORE the resume runs, so the
    // write-back after it can never overwrite the only durable copy of the
    // grant with a narrowed result. What the resume actually re-applied is
    // read off the driver and unioned below.
    let recorded_roots = entry.granted_writable_roots.clone();
    // The row's recorded posture, rebuilt typed: the v35 requested mode when
    // it still resolves, else the recorded posture name with the lane's
    // historical `never` approval. A pre-v19 row with neither reads bounded.
    let posture = crate::codex_posture::CodexPosture::from_record(
        entry.requested_permission_mode.as_deref(),
        entry.sandbox_posture.as_deref(),
    );
    let driver = resume_recorded(entry, &session_id, cwd, &posture, &carry)
        .await
        .map_err(|error| format!("codex thread '{}' resume refused: {error}", entry.name))?;
    // The event narrows to its true meaning: a row that CARRIED nothing to
    // restore. A row with recorded roots got them re-applied (state_dirs
    // above), and a full-access thread needs no grant, so neither fires.
    // An event that fires on the healthy path is telemetry an operator
    // learns to ignore.
    if bounded && recorded_roots.is_empty() {
        let _ = ctx.emitter.emit(
            "codex_thread_resumed_without_state_grant",
            &json!({"name": entry.name, "lane": "thread", "session_id": session_id}),
        );
    }
    // Persist what THIS resume actually resolved beside the record it was
    // built from. Read from the driver BEFORE `into_actor` consumes it; the
    // actor exposes neither field.
    let resolved_sandbox = driver.resolved_sandbox_posture().to_string();
    // AC3-EDGE: the record survives the resume. The spawn-time roots are
    // unioned back in (recorded order first, dedup), so a narrowed resume
    // cannot erase the only durable copy of the grant and a second resume
    // can still restore them.
    let granted_writable_roots = union_roots(driver.granted_writable_roots(), &recorded_roots);
    // v35 backfill: a pre-v35 row carries no requested mode; the posture the
    // resume rebuilt is the best record of it. Never overwrites a recorded
    // string.
    let requested_permission_mode = entry
        .requested_permission_mode
        .clone()
        .or_else(|| Some(posture.requested.clone()).filter(|r| !r.is_empty()));
    let resumed_name = entry.name.clone();
    let turn_policy_source = driver.turn_policy_source().to_string();
    let mut resolved_sandbox = Some(resolved_sandbox);
    let access = crate::launch_access::Access::of(entry);
    if settled.basis == crate::launch_access::Basis::CodexFile {
        record_access(ctx, &entry.name, &session_id, access.clone(), "load").await;
    }
    let _ = update_registry_offloaded(ctx.home.registry_json(), move |registry| {
        if let Some(row) = registry.find_mut(&resumed_name) {
            access.put_on(row);
            // First resolution wins: the column is the promoting-time
            // baseline the check-in's drift judge reads, so a later resume
            // never moves it (a narrowed resolution would mask the drift it
            // caused). `unknown` is no baseline; a real name may replace it.
            let frozen = row
                .resolved_sandbox
                .as_deref()
                .is_some_and(|name| name != "unknown" && !name.is_empty());
            if !frozen {
                row.resolved_sandbox = resolved_sandbox.take();
            }
            row.granted_writable_roots = granted_writable_roots;
            row.requested_permission_mode = requested_permission_mode;
            row.turn_policy_source = Some(turn_policy_source);
        }
    })
    .await;
    let mut threads = ctx.codex_threads.lock().await;
    // A concurrent caller may have won the race while we were connecting.
    // Theirs is already published, so keep it and drop ours: dropping a
    // driver closes one connection to the shared daemon and ends no thread.
    if let Some(handle) = live_handle(&threads, &entry.name) {
        return Ok(handle);
    }
    // The resumed actor's report seq starts ABOVE the row's current
    // seq, so its first write clears the gate instead of dying under the
    // previous incarnation's seq. The counter itself lives on the callback,
    // one per thread start/resume, never on the row.
    let first_seq = entry
        .inside_leg
        .as_ref()
        .map(|report| report.seq + 1)
        .unwrap_or(1);
    let approvals = driver.approval_lane(&ctx.home, &entry.name);
    let handle = Arc::new(driver.into_actor_with(
        codex_thread_on_done(&ctx.emitter, ctx.home.registry_json(), &entry.name),
        codex_thread_on_status(
            &ctx.emitter,
            ctx.home.registry_json(),
            &entry.name,
            &session_id,
            first_seq,
            ctx.opts.notify_on_blocked,
            ctx.opts.notify_on_done,
        ),
        Some(approvals),
    ));
    threads.insert(entry.name.clone(), Arc::clone(&handle));
    Ok(handle)
}

/// Close the daemon's connection to a thread. The thread itself stays.
async fn let_go(ctx: &Ctx, name: &str) {
    let held = ctx.codex_threads.lock().await.remove(name);
    if let Some(held) = held {
        held.shutdown().await.ok();
    }
}

/// Open a quiet or stopped thread again under the limits its row records. It
/// starts no turn. A thread that had the profile and does not get it back is
/// let go, so no turn of fno runs there without it. Only a person opens a
/// worker that someone stopped, also when the stop came during the resume.
pub(super) async fn reopen_codex_thread(
    ctx: &Ctx,
    entry: &RegistryEntry,
    by_person: bool,
) -> Result<CodexThreadHandle, String> {
    let session_id = entry.harness_session_id.as_deref().unwrap_or_default();
    let settled = settle_access(entry, session_id)
        .await
        .map_err(|why| access_refusal(entry, why))?;
    let entry = &settled.row;
    let bounded = !crate::codex_posture::entry_posture_is_full_access(entry)
        && (entry.turn_policy_source.as_deref() == Some(crate::codex_profile::IN_ROW)
            || crate::codex_inject::had_profile(session_id).await);
    let handle = ensure_codex_thread_handle(ctx, entry).await?;
    if bounded && !handle.had_profile_at_load() {
        let_go(ctx, &entry.name).await;
        return Err(format!(
            "codex thread '{}' did not get its recorded limits back ({})",
            entry.name,
            crate::codex_inject::NO_PROFILE
        ));
    }
    let name = entry.name.clone();
    let opened =
        update_registry_offloaded(ctx.home.registry_json(), move |registry| {
            match registry.find_mut(&name) {
                Some(row) if by_person || !row.is_stopped_on_purpose() => {
                    row.mark_opened();
                    true
                }
                _ => by_person,
            }
        })
        .await;
    if !opened.unwrap_or(by_person) {
        let_go(ctx, &entry.name).await;
        return Err(format!(
            "agent {} was stopped, or its row did not take the new status",
            entry.name
        ));
    }
    Ok(handle)
}

/// Mail asks for this when a thread has its profile no longer. The answer says
/// only that the thread is open: the sender delivers the mail itself.
pub(super) async fn handle_reopen_thread(ctx: &Ctx, req: &Request) -> Response {
    let Some(session_id) = req.params.pointer("/session_id").and_then(Value::as_str) else {
        return Response::err(req.id, ErrorCode::InvalidParams, "missing `session_id`");
    };
    let registry = match load_registry_offloaded(ctx.home.registry_json()).await {
        Ok(registry) => registry,
        Err(error) => return registry_read_failed(req.id, error),
    };
    let Some(entry) = registry
        .find_by_session("codex", session_id)
        .filter(|entry| is_codex_thread_entry(entry))
    else {
        let why = format!("no hosted Codex thread has the session {session_id}");
        return Response::err(req.id, ErrorCode::AgentNotFound, why);
    };
    let refuse = |why: String| Response::err(req.id, ErrorCode::InvalidStatus, why);
    if entry.is_stopped_on_purpose() {
        return refuse(format!("agent {} was stopped", entry.name));
    }
    // A connection from before the change does not know the current setting.
    let threads = ctx.codex_threads.lock().await;
    let hosted = live_handle(&threads, &entry.name);
    drop(threads);
    if hosted.is_some_and(|handle| handle.current_turn_id().is_some()) {
        return refuse(format!("agent {} has a turn running", entry.name));
    }
    let_go(ctx, &entry.name).await;
    if let Err(error) = reopen_codex_thread(ctx, entry, false).await {
        return refuse(error);
    }
    crate::codex_inject::wait_for_saved_profile(session_id).await;
    Response::ok(req.id, json!({"reopened": true}))
}

/// Reconnect to Codex threads after daemon startup. Recovery first selects
/// rows by durable identity; this asynchronous pass reopens the shared-daemon
/// connections without delaying the supervisor's accept loop. The threads
/// themselves never stopped: the shared app-server daemon kept them. The same
/// task then watches for a connection that drops while an approval waits on it.
pub(super) fn schedule_codex_thread_recovery(ctx: Arc<Ctx>) {
    tokio::spawn(async move {
        recover_codex_threads(&ctx).await;
        let ctx = {
            let weak = Arc::downgrade(&ctx);
            drop(ctx);
            weak
        };
        loop {
            tokio::time::sleep(REATTACH_EVERY).await;
            let Some(ctx) = ctx.upgrade() else {
                return;
            };
            reattach_waiting_threads(&ctx).await;
        }
    });
}

const REATTACH_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// The server can hold an approval across a lost connection or a failed
/// startup resume. In the latter case there is no handle yet.
pub(super) async fn reattach_waiting_threads(ctx: &Ctx) {
    let mut waiting = crate::codex_approval::pending(&ctx.home);
    {
        let threads = ctx.codex_threads.lock().await;
        waiting.retain(|record| live_handle(&threads, &record.worker).is_none());
    }
    if waiting.is_empty() {
        return;
    }
    let Ok(registry) = load_registry_offloaded(ctx.home.registry_json()).await else {
        return;
    };
    for entry in registry.entries.iter().filter(|entry| {
        crate::state::is_non_terminal(entry.status)
            && waiting.iter().any(|record| record.worker == entry.name)
    }) {
        if let Err(error) = ensure_codex_thread_handle(ctx, entry).await {
            ctx.emitter
                .emit(
                    "daemon_recovery_error",
                    &json!({"op": "reattach_codex_thread", "name": entry.name, "error": error}),
                )
                .ok();
        }
    }
}

/// The recovery pass body, split from the scheduler so a test can await it
/// (the spawned task is fire-and-forget). Resume-or-settle: a candidate that
/// resumes goes Live; one that fails is stamped Orphaned (AC15), never left
/// reading Live forever.
pub(super) async fn recover_codex_threads(ctx: &Ctx) {
    {
        let registry = match load_registry_offloaded(ctx.home.registry_json()).await {
            Ok(registry) => registry,
            Err(error) => {
                let _ = ctx.emitter.emit(
                    "daemon_recovery_error",
                    &json!({"op": "resume_codex_thread_registry", "error": error.to_string()}),
                );
                return;
            }
        };
        for entry in registry.entries {
            // An approval on record outlives the freshness gate: only a live
            // actor can answer it, or deny it once its window is over.
            let waits = crate::state::is_non_terminal(entry.status)
                && crate::codex_approval::is_waiting(&ctx.home, &entry.name);
            if !waits
                && !codex_thread_recovery_candidate(&entry, crate::claude_ask::now_epoch_secs())
            {
                // Only a row this pass WOULD have attempted - a full codex
                // thread identity that failed the freshness gate - settles
                // here, taking the same Orphaned a failed resume takes
                // (resumable, never Live-forever). Every other non-candidate
                // row - claude workers, panes, identity-broken rows - is
                // none of this pass's business and keeps its stored word.
                if codex_thread_resume_identity(&entry)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    let skipped = entry.name.clone();
                    let _ = update_registry_offloaded(ctx.home.registry_json(), move |registry| {
                        if let Some(entry) = registry.find_mut(&skipped) {
                            if crate::state::is_non_terminal(entry.status) {
                                entry.status = AgentStatus::Orphaned;
                            }
                        }
                    })
                    .await;
                }
                continue;
            }
            match ensure_codex_thread_handle(&ctx, &entry).await {
                Ok(_handle) => {
                    let name = entry.name.clone();
                    let _ = update_registry_offloaded(ctx.home.registry_json(), move |registry| {
                        if let Some(entry) = registry.find_mut(&name) {
                            // Same reason as `build_codex_thread_entry`: the
                            // thread owns no process, so its liveness cannot
                            // be a pid. Clear any stale one a pre-shared-daemon
                            // row still carries.
                            entry.pid = None;
                            entry.pid_start_time = None;
                            entry.status = AgentStatus::Live;
                        }
                    })
                    .await;
                }
                Err(error) => {
                    let _ = ctx.emitter.emit(
                        "daemon_recovery_error",
                        &json!({"op": "resume_codex_thread", "name": entry.name, "error": error}),
                    );
                    if waits {
                        // Only the server can confirm the request has lapsed.
                        continue;
                    }
                    // A failed resume leaves the row readable Live forever
                    // unless it is settled here: Orphaned, because the
                    // rollout on disk is still the durable object a later
                    // resume (or a human) can pick up. Only a row that is
                    // still non-terminal is stamped - never overwrite a
                    // terminal status a concurrent stop just wrote.
                    let recover_name = entry.name.clone();
                    let _ = update_registry_offloaded(ctx.home.registry_json(), move |registry| {
                        if let Some(entry) = registry.find_mut(&recover_name) {
                            if crate::state::is_non_terminal(entry.status) {
                                entry.status = AgentStatus::Orphaned;
                            }
                        }
                    })
                    .await;
                }
            }
        }
    }
}
