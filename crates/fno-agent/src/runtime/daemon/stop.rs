//! The agent.stop command: the response the switchboard answers with, the
//! already-terminal no-op branch, and the stop claims release. Moved out
//! of daemon.rs under its file budget: the module owns one question -
//! what a stop writes and releases.

use super::*;
use crate::harness::Harness;

/// Daemon diagnostics in the locked `status-v1.json` shape (US6.10, LD35):
///
/// ```json
/// {
///   "schema_version": 1,
///   "daemon":   {"state", "pid", "uptime_secs", "version",
///                "exe_path", "exe_mtime", "exe_size", "pid_start_time"},
///   "agents":   {"total", "by_status": {"<status>": <count>, ...}},
///   "drives":   {"active": <controlling-driver count>},
///   "restarts": {"queue_depth", "consecutive_failures_max_seen"},
///   "channels": {"registered": <entries with an mcp_channel_id>}
/// }
/// ```
///
/// The shape is the contract Wave 7's `status-v1.json` schema + CI parity check
/// codify; keep additions backward-compatible. `daemon.state` is always
/// `serving` here because a served RPC implies the daemon got past recovery.
///
/// `agents.by_status` is a histogram of the STORED lifecycle enum -- what was
/// last WRITTEN to each registry row -- and NOT a reachability census. It will
/// not match `fno agent session list`, and that is correct rather than a bug: they
/// answer different questions. Because the daemon reconciles once at startup,
/// these values can be stale for its entire uptime, so an `exited` here means
/// "we recorded exited at some point", not "unreachable now". For reachability,
/// read `fno agent session list` (its `reachability` + `basis` fields), which derives
/// from `cli/src/fno/agents/reachability.py`.
///
/// Deliberately NOT renamed to say so: the field name is pinned by the schema
/// and its CI parity check, and a breaking rename would buy wording alone.

pub(super) async fn handle_stop(ctx: &Ctx, req: &Request) -> Response {
    let (mut response, entry) = stop_body(ctx, req).await;
    retire_stopped_lead(ctx, req, &response, entry.as_ref()).await;
    attach_stopped_claims_release(ctx, req, "stop", &mut response, entry.as_ref()).await;
    response
}

/// A confirmed stop of a row that holds a role retires the lead role, so no wake
/// and no restore brings the lead back until someone asks for it. The caller
/// passes the row stop_body resolved: the requested token may be an
/// 8-character short id the registry finder cannot resolve, so a re-lookup
/// here dropped the row and with it the retirement. The None arm keeps the
/// registry re-read for fabricated-response callers (tests).
async fn retire_stopped_lead(
    ctx: &Ctx,
    req: &Request,
    response: &Response,
    entry: Option<&RegistryEntry>,
) {
    let stopped = response.result().is_some_and(|result| {
        !matches!(result.get("no_op"), Some(Value::Bool(true)))
            && (matches!(result.get("stopped"), Some(Value::Bool(true)))
                || matches!(result.get("already_exited"), Some(Value::Bool(true))))
    });
    let Some(name) = req.params.get("name").and_then(Value::as_str) else {
        return;
    };
    if !stopped {
        return;
    }
    let (scope, session) = match entry {
        Some(entry) => (
            entry.role_scope.clone().filter(|s| !s.trim().is_empty()),
            entry.harness_session_id.clone(),
        ),
        None => {
            let Ok(registry) = load_registry_offloaded(ctx.home.registry_json()).await else {
                return;
            };
            let Some(row) = registry.find_name_or_full_session_id(name) else {
                return;
            };
            (
                row.role_scope.clone().filter(|s| !s.trim().is_empty()),
                row.harness_session_id.clone(),
            )
        }
    };
    if let (Some(scope), Some(session)) = (scope.as_deref(), session.as_deref()) {
        crate::retired_lead::write(&ctx.home, session, scope, "stop");
    }
}

/// Resolve the row, run the stop, and return the response plus the row the
/// follow-ups need without a re-lookup: the requested token may be an
/// 8-character short id the registry finder cannot resolve, and a miss there
/// dropped the row's retirement and claims release. Early refusals
/// return None - no row was resolved.
async fn stop_body(ctx: &Ctx, req: &Request) -> (Response, Option<RegistryEntry>) {
    let requested_name = match req.params.get("name").and_then(|v| v.as_str()) {
        Some(n) => n.to_string(),
        None => {
            return (
                Response::err(req.id, ErrorCode::InvalidParams, "missing `name`"),
                None,
            )
        }
    };
    let registry = match load_registry_offloaded(ctx.home.registry_json()).await {
        Ok(r) => r,
        Err(e) => return (registry_read_failed(req.id, e), None),
    };
    let entry = match entry_for_lifecycle(
        &registry,
        &requested_name,
        &ctx.home.registry_json(),
        true,
    )
    .await
    {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            return (
                Response::err(
                    req.id,
                    ErrorCode::AgentNotFound,
                    format!("agent {requested_name} not found"),
                ),
                None,
            )
        }
        Err(message) => {
            return (
                Response::err(req.id, ErrorCode::InvalidParams, message),
                None,
            )
        }
    };
    let name = entry.name.clone();
    // A stored-Exited row is a claim to check, not an answer: a
    // Claude job can go on, or be respawned, while its row still reads
    // exited. Run the same proofs the stop paths run before answering
    // anything. `Live` falls through to the normal path below, where the
    // attended and pane refusals still stand and the harness arm does the
    // confirmed stop; `Gone` keeps the already-exited answer quiet recovery
    // and the claims release read; `CannotRead` never answers `stopped`.
    let mut exited_live: Option<String> = None;
    let mut verdict_took = std::time::Duration::ZERO;
    let mut pane_child_runs = false;
    if entry.status == AgentStatus::Exited {
        let asked = std::time::Instant::now();
        let verdict = off_executor(|| claude_stop::exited_row_verdict(&ctx.home, &entry));
        verdict_took = asked.elapsed();
        match verdict {
            claude_stop::ExitedRowVerdict::Gone => {
                // An exited agent needs no stop work. (Pre-G4 this also force-cleared a
                // lingering WebSocket driver; the drive surface was retired at G4.)
                // The stop still journals: the claims release treats this response as
                // a confirmed stop, and quiet recovery must agree, or a lead's stop
                // of an already-terminal row leaves no evidence and the resume
                // ladder revives the worker it stood down on every pass.
                let _ = ctx.emitter.emit(
                    "agent_stopped",
                    &json!({"name": name, "reason": "already_exited"}),
                );
                return (
                    Response::ok(
                        req.id,
                        json!({"already_exited": true, "short_id": entry.short_id}),
                    ),
                    Some(entry),
                );
            }
            claude_stop::ExitedRowVerdict::CannotRead(reason) => {
                let _ = ctx.emitter.emit(
                    "agent_stop_refused",
                    &json!({"name": name, "stored": "exited", "unreadable": reason}),
                );
                return (
                    Response::err(
                        req.id,
                        ErrorCode::InvalidStatus,
                        format!(
                            "agent {name} is stored exited but the liveness proof could not read: {reason}; it may still be running, so it is not reported stopped and no claim was released. Retry once the reading answers; `fno agent session rm {name} --force` clears the row after you have checked the process."
                        ),
                    ),
                    Some(entry),
                );
            }
            claude_stop::ExitedRowVerdict::Live(reason) => exited_live = Some(reason),
            claude_stop::ExitedRowVerdict::PaneLive(reason) => {
                pane_child_runs = true;
                exited_live = Some(reason);
            }
        }
    }
    if let Some(why) = crate::attended::stop_refusal(&ctx.home, &entry) {
        let _ = ctx.emitter.emit(
            "agent_stop_refused",
            &json!({"name": name, "attended": why}),
        );
        return (
            Response::err(
                req.id,
                ErrorCode::InvalidStatus,
                format!("agent {name} is attended ({why}); stop refused; --force does not bypass this protection, and stop will work after the 15 minute attended window expires"),
            ),
            Some(entry),
        );
    }
    // A pane-hosted row's ONE live ref is the mux pane (refusal text in
    // stop_refusal_detail). Above the claude branch on purpose: stop_claude's
    // fallback signals the recorded pid and leaves the pane.
    if let Some(mux) = entry.mux.as_ref() {
        // A pane whose child runs answers as any pane row does, also while
        // its server is gone and the probe would read it absent.
        let (probe, precheck) = if pane_child_runs {
            (PaneProbe::Present, None)
        } else {
            stop_refusal_detail::pane_verdict(&entry)
        };
        let orphaned = (probe != PaneProbe::Absent)
            .then(|| {
                off_executor(|| {
                    stop_refusal_detail::orphaned_pane_refusal(&name, &mux.session, mux.pane_id)
                })
            })
            .flatten();
        return (
            Response::err(
                req.id,
                ErrorCode::InvalidParams,
                orphaned.unwrap_or_else(|| {
                    stop_refusal_detail::pane_row_refusal(
                        &name,
                        &mux.session,
                        mux.pane_id,
                        probe,
                        precheck.as_ref(),
                    )
                }),
            ),
            Some(entry),
        );
    }
    // Claude agents are not PTY-managed (LD8): there is no worker to shut down.
    // Shell out to the claude supervisor and propagate its outcome.
    if entry.harness_kind() == Harness::Claude {
        let response = stop_claude(ctx, req, &name, &entry).await;
        return (response, Some(entry));
    }
    if is_codex_thread_entry(&entry) {
        // Stop means INTERRUPT the in-flight turn, then DROP the actor
        // (closing its connection to the shared daemon), and only then stamp
        // Exited.
        //
        // The interrupt IS the stop now. There is no child to kill: the
        // shared daemon owns the thread, so a turn that survives the bounded
        // settle keeps running there, and the report below says exactly that.
        // The verdict's read and every read below share one time limit.
        let mut read_budget = crate::codex_inject::THREAD_READ_LIMIT.saturating_sub(verdict_took);
        let mut ended =
            rm_teardown::end_codex_thread_confirmed(ctx, &entry, &mut read_budget).await;
        // A finished worker can keep its thread loaded after its folder is
        // gone, and no re-attach works then. A stored-exited row still stops
        // when the server says that no turn runs.
        if ended.is_err()
            && exited_live.is_some()
            && !ctx.codex_threads.lock().await.contains_key(&name)
        {
            if let Some(thread) = rm_teardown::codex_thread_id(&entry) {
                let turn = crate::codex_inject::thread_turn(thread, &mut read_budget).await;
                if turn == Ok(crate::codex_inject::ThreadTurn::Quiet) {
                    ended = Ok("no-turn: the server says that no turn runs".to_string());
                }
            }
        }
        let interrupt_report = match ended {
            Ok(report) => report,
            // Leave the row non-terminal: a terminal row would make the thread
            // invisible to `codex_thread_recovery_candidate`. A turn that did
            // not settle keeps its handle, so a retry can reach it. The
            // refusal of the last read has dropped the handle, so the next
            // stop re-attaches from the row.
            Err(interrupt_report) => {
                let _ = ctx.emitter.emit(
                    "agent_stop_refused",
                    &json!({"name": name, "backend": "codex-thread", "interrupt": interrupt_report}),
                );
                return (
                    Response::ok(
                        req.id,
                        json!({
                            "stopped": false,
                            "backend": "codex-thread",
                            "interrupt": interrupt_report,
                        }),
                    ),
                    Some(entry),
                );
            }
        };
        let stop_name = name.clone();
        let wake_home = ctx.home.clone();
        if let Err(error) = update_registry_offloaded(ctx.home.registry_json(), move |registry| {
            if let Some(entry) = registry.find_mut(&stop_name) {
                entry.status = AgentStatus::Exited;
                entry.exited_at = Some(now_rfc3339_like());
                crate::state::record_stop(entry, "stop-command", Some("codex-thread".into()));
                // best-effort: a failed stamp costs a later wake its name,
                // never the stop.
                crate::wake_name::stamp_from_row(&wake_home, entry);
            }
        })
        .await
        {
            return (
                Response::err(
                    req.id,
                    state_error_code(&error),
                    format!("codex thread {name} stopped but registry write failed: {error}"),
                ),
                Some(entry),
            );
        }
        let _ = ctx.emitter.emit(
            "agent_stopped",
            &json!({"name": name, "backend": "codex-thread", "interrupt": interrupt_report}),
        );
        return (
            Response::ok(
                req.id,
                json!({
                    "stopped": true,
                    "backend": "codex-thread",
                    "interrupt": interrupt_report,
                }),
            ),
            Some(entry),
        );
    }
    // A lane-B keeper thread: its short_id is empty, so the no-op arm below
    // would report a stop that stopped nothing. Kill goes over the row's own
    // socket and is CONFIRMED before the row goes terminal.
    if let Some(sock) = keeper_thread_sock(&entry) {
        let response = stop_keeper_row(ctx, req, &name, &entry, &sock).await;
        return (response, Some(entry));
    }
    // An empty short_id (Python-authored; the daemon's create path always
    // derives one) is a codex/gemini row with no daemon worker. Mirror Python
    // `stop_agent`: emit `agent_stopped` and leave the registry UNCHANGED. The
    // PTY path below would write `status = Exited`, which Python's loader
    // rejects (Codex P1, PR #364).
    if entry.short_id.is_empty() {
        // A stored-Exited row that just proved Live never
        // answers `stopped` from this no-op arm, which stops nothing.
        if let Some(reason) = exited_live {
            let _ = ctx.emitter.emit(
                "agent_stop_refused",
                &json!({"name": name, "stored": "exited", "live": reason}),
            );
            return (
                Response::err(
                    req.id,
                    ErrorCode::InvalidStatus,
                    format!("agent {name} is stored exited but {reason}; stop refused rather than a no-op that stops nothing"),
                ),
                Some(entry),
            );
        }
        let _ = ctx.emitter.emit(
            "agent_stopped",
            &json!({"name": name, "provider": entry.harness_name(), "claude_exit": Value::Null}),
        );
        return (
            Response::ok(
                req.id,
                json!({"stopped": true, "provider": entry.harness_name(), "no_op": true}),
            ),
            Some(entry),
        );
    }
    // Ask the worker to shut down its PTY child, then CONFIRM it went away: a
    // swallowed failure would mark the agent exited while the PTY keeps running.
    if !stop_worker_confirmed(ctx, &entry).await {
        return (
            Response::err(
                req.id,
                ErrorCode::Internal,
                format!("agent {name}: worker did not confirm shutdown; it may still be running"),
            ),
            Some(entry),
        );
    }
    // Surface a registry-write failure rather than reporting a clean stop
    // while the on-disk status still reads live.
    let stop_name = name.clone();
    let wake_home = ctx.home.clone();
    if let Err(e) = update_registry_offloaded(ctx.home.registry_json(), move |r| {
        if let Some(e) = r.find_mut(&stop_name) {
            e.status = AgentStatus::Exited;
            crate::state::record_stop(e, "stop-command", None);
            // best-effort: a failed stamp costs a later wake its name,
            // never the stop.
            crate::wake_name::stamp_from_row(&wake_home, e);
        }
    })
    .await
    {
        let _ = ctx.emitter.emit(
            "agent_stop_error",
            &json!({"name": name, "error": e.to_string()}),
        );
        return (
            Response::err(
                req.id,
                state_error_code(&e),
                format!("agent {name}: worker stopped but registry write failed: {e}"),
            ),
            Some(entry),
        );
    }
    let _ = ctx.emitter.emit("agent_stopped", &json!({"name": name}));
    (
        Response::ok(req.id, json!({"stopped": true, "short_id": entry.short_id})),
        Some(entry),
    )
}

/// One release per confirmed stop/rm command (change 5). Resolves the
/// stopped row's identity, scans the global claims dir and the row's own
/// space claims dir, releases the provably-dead claims the stopped holder
/// keeps, emits ONE audit event, and rides the receipt on the response under
/// `claims`. A `stopped: false` response (a codex interrupt that did not
/// settle) releases nothing and carries no `claims` key. `entry` is the row
/// stop_body already resolved: the requested token may be an 8-character
/// short id `find_name_or_full_session_id` cannot resolve, and a miss there
/// released nothing. Callers without a resolved row pass None
/// and keep the registry re-lookup.
pub(super) async fn attach_stopped_claims_release(
    ctx: &Ctx,
    req: &Request,
    command: &str,
    response: &mut Response,
    entry: Option<&RegistryEntry>,
) {
    let confirmed = match response.result() {
        Some(result) => {
            // A no-op stop (a synchronous provider with nothing to stop)
            // reports stopped:true but stopped nothing, so it releases
            // nothing - the same contract the Python no-op arm holds.
            !matches!(result.get("no_op"), Some(Value::Bool(true)))
                && (matches!(result.get("stopped"), Some(Value::Bool(true)))
                    || matches!(result.get("already_exited"), Some(Value::Bool(true)))
                    || matches!(result.get("removed"), Some(Value::Bool(true))))
        }
        None => false,
    };
    if !confirmed {
        return;
    }
    let Some(name) = req.params.get("name").and_then(Value::as_str) else {
        return;
    };
    // A stop leaves the row (terminal); an rm removes it, so the caller
    // passes the resolved identity instead of re-reading the registry. The
    // requested token may be a session id rather than the row name (a
    // stop-by-id, or a cross-project heal that just minted the row), so
    // resolve through the same finder the lifecycle commands resolve with; an
    // exact-name miss here dropped the healed row's claims on the floor.
    let identity = match entry {
        Some(entry) => (
            Some(entry.name.clone()),
            entry.harness_session_id.clone(),
            Some(entry.cwd.clone()),
        ),
        None => load_registry_offloaded(ctx.home.registry_json())
            .await
            .ok()
            .and_then(|registry| {
                registry.find_name_or_full_session_id(name).map(|e| {
                    (
                        Some(e.name.clone()),
                        e.harness_session_id.clone(),
                        Some(e.cwd.clone()),
                    )
                })
            })
            .unwrap_or((None, None, None)),
    };
    let (resolved_name, session_id, cwd) = identity;
    let name: &str = resolved_name.as_deref().unwrap_or(name);
    release_stopped_claims_into(&ctx.emitter, name, session_id, cwd, command, response);
}

/// The synchronous core of the release: resolve dirs, run
/// [`crate::claims::release_for_stopped_session`], emit the event, insert the
/// receipt under `claims`. Shared by the stop wrapper and handle_rm_with's
/// tail (where the row is already gone from the registry).
pub(super) fn release_stopped_claims_into(
    emitter: &EventEmitter,
    name: &str,
    session_id: Option<String>,
    cwd: Option<String>,
    command: &str,
    response: &mut Response,
) {
    let Some(result) = response.result_mut().and_then(|r| r.as_object_mut()) else {
        return;
    };
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(global) = crate::claims::global_claims_dir() {
        dirs.push(global);
    }
    if let Some(space_claims) = cwd
        .as_deref()
        .filter(|c| !c.is_empty())
        .and_then(|cwd| crate::paths::space_dir_opt(std::path::Path::new(cwd)))
        .map(|dir| dir.join("claims"))
        .filter(|dir| !dirs.contains(dir))
    {
        dirs.push(space_claims);
    }
    if dirs.is_empty() {
        return;
    }
    let target = crate::claims::StoppedHolder {
        name: name.to_string(),
        harness_session_id: session_id.clone(),
    };
    let receipt = match crate::claims::release_for_stopped_session(&target, &dirs, None) {
        Ok(receipt) => receipt,
        Err(error) => {
            let _ = emitter.emit(
                "agent_stop_claims_released",
                &json!({"name": name, "verb": command, "error": error}),
            );
            return;
        }
    };
    let _ = emitter.emit(
        "agent_stop_claims_released",
        &json!({
            "name": name,
            "session_id": session_id.clone(),
            "verb": command,
            "released": receipt.released,
            "kept": receipt.kept,
        }),
    );
    result.insert(
        "claims".into(),
        serde_json::to_value(&receipt).unwrap_or(Value::Null),
    );
}
