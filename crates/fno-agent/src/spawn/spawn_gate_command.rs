//! The `spawn-gate` command : the ONE spawn gate answered over one
//! subprocess round trip, so every door - pane, routed, account, and the
//! native bg/headless arms - reads the same question answered in one place.
//!
//! Two modes, selected by the payload's `mode` field. `gate` runs the full
//! admission gate over one JSON round trip; the gate's own prose streams on
//! stderr passthrough, so `spawn queued: ...` still streams during a queue,
//! and a payload with `hold: false` releases the mutex before the answer so
//! a long-lived caller holds nothing.
//! `probe` is the read-only capacity reading `fno agent admit status`, the
//! lane readouts and the advance width all consume: no mutex, no claims, no
//! events. The command exits 0 whenever it produced an ANSWER, including a
//! refusal: a refusal is data now, not a process exit.

use std::io::Read;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::agents_config;
use crate::claims;
use crate::spawn_gate::{self, GateFlags, GateInput, LiveRead};
use crate::spawn_gate_lanes;

/// `spawn-gate`: one payload on stdin, one answer on stdout. Exit 0 whenever
/// an answer was produced, including a refused answer. An unreadable payload
/// is a loud non-zero: the transport turns that into a gate-unavailable
/// refusal, never an admit.
pub fn run_spawn_gate(args: &[String]) -> i32 {
    // The reserve mode is argv-typed, so a lead can type it in one line; the
    // gate and probe modes keep their stdin JSON payloads.
    if args.first().map(String::as_str) == Some("reserve") {
        let config_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        return reserve_spawn_gate(&config_cwd, &args[1..]);
    }
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        eprintln!("spawn-gate: could not read the request payload");
        return 1;
    }
    let payload: Value = match serde_json::from_str(&raw) {
        Ok(payload) => payload,
        Err(e) => {
            eprintln!("spawn-gate: unparseable request payload: {e}");
            return 1;
        }
    };
    let answer = match payload.get("mode").and_then(Value::as_str) {
        Some("gate") => gate_answer(&payload),
        Some("probe") => probe_answer(&payload),
        other => {
            eprintln!("spawn-gate: unknown mode {other:?}; want \"gate\" or \"probe\"");
            return 1;
        }
    };
    println!("{answer}");
    0
}

/// The reservation TTL ceiling: only TTL expiry frees a claim and pid death
/// does not (claims.rs classification), so a four-hour reservation with a
/// dead holder is the measured four-hour lane wedge. The ceiling bounds the
/// longest a reservation can hold a slot.
pub(crate) const RESERVATION_MAX_TTL_MS: i64 = 15 * 60 * 1000;
/// A reservation holds its lane for its whole TTL when unredeemed, so the
/// default is short.
const RESERVATION_DEFAULT_TTL_MS: i64 = 10 * 60 * 1000;

/// `fno-agent spawn-gate reserve <name> --provider <p> [--ttl 10m] --reason "<why>" [--node <id>]`
///
/// Mints `worker:<name>` under the global claims root with `model_provider`,
/// `reserved_by`, `reserved_reason` (and `node` when given) metadata, anchored
/// to this process's pid with an explicit TTL. Two guards refuse before any
/// write: a TTL over [`RESERVATION_MAX_TTL_MS`], and a lane whose reservations
/// would reach the lane cap (at least one slot on every capped lane stays
/// winnable first-come). Release early with `fno agent claim release --force`
/// or wait out the TTL; nothing here queues.
pub(crate) fn reserve_spawn_gate(config_cwd: &std::path::Path, args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("--help")
        || args.first().map(String::as_str) == Some("-h")
    {
        println!("usage: fno-agent spawn-gate reserve <name> --provider <p> [--ttl 10m] --reason \"<why>\" [--node <id>]");
        println!("{}", crate::spawn_gate_reservations::RESERVATION_RULE);
        return 0;
    }
    let mut name: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut node: Option<String> = None;
    let mut ttl_arg: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--provider" | "--ttl" | "--reason" | "--node" => {
                let flag = arg.as_str();
                let Some(value) = it.next() else {
                    eprintln!("spawn-gate: {flag} needs a value");
                    return 2;
                };
                if value.starts_with("--") {
                    eprintln!("spawn-gate: {flag} needs a value, got the flag {value:?}");
                    return 2;
                }
                match flag {
                    "--provider" => provider = Some(value.clone()),
                    "--ttl" => ttl_arg = Some(value.clone()),
                    "--reason" => reason = Some(value.clone()),
                    _ => node = Some(value.clone()),
                }
            }
            a if a.starts_with("--") => {
                eprintln!("spawn-gate: unknown reserve flag {a:?}");
                return 2;
            }
            a => {
                if name.is_some() {
                    eprintln!("spawn-gate: reserve takes ONE name; got {a:?} too");
                    return 2;
                }
                name = Some(a.to_string());
            }
        }
    }
    let Some(name) = name else {
        eprintln!("spawn-gate: reserve needs a worker name and --provider");
        println!("{}", crate::spawn_gate_reservations::RESERVATION_RULE);
        return 2;
    };
    let Some(provider) = provider else {
        eprintln!("spawn-gate: reserve needs --provider");
        return 2;
    };
    let Some(reason) = reason else {
        eprintln!("spawn-gate: reserve needs --reason (why this lane slot is held)");
        return 2;
    };
    let ttl_ms = match ttl_arg.as_deref() {
        None => RESERVATION_DEFAULT_TTL_MS,
        Some(raw) => match claims::parse_ttl_ms(raw) {
            Some(ms) if ms <= RESERVATION_MAX_TTL_MS => ms,
            Some(ms) => {
                eprintln!(
                    "spawn-gate: refusing --ttl {raw}: {ms}ms is over the {}s reservation ceiling. Only TTL expiry frees a claim, pid death does not; a four-hour reservation with a dead holder is what wedged the zai lane once.",
                    RESERVATION_MAX_TTL_MS / 1000
                );
                return 2;
            }
            None => {
                eprintln!("spawn-gate: unparsable --ttl {raw:?}; want 10m, 90s, 600");
                return 2;
            }
        },
    };
    // The lane headroom guard: minting refuses when the slot claims live on
    // that lane would reach the lane cap, so at least one slot on every
    // capped lane is always winnable first-come. An uncapped lane skips the
    // guard: nothing to starve.
    let mut lane_warnings = Vec::new();
    if let Some(cap) = spawn_gate_lanes::provider_lanes_cap(config_cwd, &provider) {
        let held = match spawn_gate_lanes::provider_live_slot_claims(
            &provider,
            &[],
            None,
            &mut lane_warnings,
        ) {
            Ok((n, _)) => n,
            Err(e) => {
                eprintln!("spawn-gate: reserve could not read the lane: {e}");
                return 2;
            }
        };
        if held + 1 >= cap {
            eprintln!(
                "spawn-gate: refusing reserve {name} on lane {provider}: {} reservation(s) \
                 plus this one would reach the lane cap {cap}, and at least one slot on \
                 every capped lane stays winnable first-come. {}",
                held + 1,
                crate::spawn_gate_reservations::RESERVATION_RULE
            );
            return 2;
        }
    }
    // Mint the claim. holder is the resolved caller session when ambient
    // identity resolves; the pid defaults to this process, and the explicit
    // TTL (never HOLDER_PROCESS provenance) is what frees the lane.
    let (session, _harness) = claims::resolve_identity();
    let holder = session.unwrap_or_else(|| format!("reserve:{}", std::process::id()));
    let mut metadata = serde_json::Map::new();
    metadata.insert("model_provider".into(), json!(&provider));
    metadata.insert("reserved_by".into(), json!(&holder));
    metadata.insert("reserved_reason".into(), json!(&reason));
    if let Some(node) = &node {
        metadata.insert("node".into(), json!(node));
    }
    let key = format!("worker:{name}");
    let outcome = claims::acquire(
        &key,
        &holder,
        claims::AcquireOpts {
            pid: Some(std::process::id()),
            ttl_ms: Some(ttl_ms),
            reason: Some(reason),
            metadata: Some(metadata),
            root: claims::global_claims_root(),
            ..Default::default()
        },
    );
    match outcome {
        claims::AcquireOutcome::Acquired(record) => {
            println!(
                "{}",
                json!({
                    "status": "reserved",
                    "key": key,
                    "provider": provider,
                    "holder": holder,
                    "expires_at": record.expires_at,
                    "redeem": "the spawn carried --name <this name> redeems it at admission",
                })
            );
            0
        }
        claims::AcquireOutcome::HeldByOther { holder: h, .. } => {
            eprintln!(
                "spawn-gate: refusing reserve {name}: {key} is already held by {h}; \
                 a live worker's own claim is never a reservation"
            );
            1
        }
        claims::AcquireOutcome::Error(e) => {
            eprintln!("spawn-gate: reserve failed: {e}");
            2
        }
    }
}

fn gate_answer(payload: &Value) -> Value {
    // The command is the one cross-process transport into the gate, and its own
    // pid is dead once it has answered: a reservation held by it reads Suspect
    // for the whole worker TTL and wedges the provider lane (2026-09-15).
    // The native arms build GateInput in-process, where the
    // std::process::id() default is correct, so the refusal lives here and
    // not in run_gate.
    let Some(holder_pid) = payload.get("holder_pid").and_then(Value::as_u64) else {
        eprintln!(
            "spawn-gate: refused: a gate payload needs holder_pid, the pid that holds and releases the admitted keys"
        );
        return json!({
            "status": "refused",
            "exit_code": spawn_gate::EXIT_GATE_UNAVAILABLE,
            "receipt": {
                "status": "refused",
                "reason": "holder_pid_required",
                "remedy": "send holder_pid: the pid of the process that holds the admitted keys and releases them",
            },
            "event": {},
        });
    };
    let config_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = crate::paths::AgentsHome::from_env();
    let flags = GateFlags::from_payload(payload);
    let input = GateInput {
        name: str_of(payload, "name"),
        substrate: str_of(payload, "substrate"),
        flags,
        route_provider: opt_str_of(payload, "route_provider"),
        // The harness rides "provider" in request params (the axis rename);
        // the vendor rides "route_provider", so "provider" is unambiguous.
        harness: opt_str_of(payload, "provider"),
        node: opt_str_of(payload, "node"),
        account: opt_str_of(payload, "account"),
        caller_session: opt_str_of(payload, "caller_session"),
        succession_scope: opt_str_of(payload, "succession_scope"),
        holder_pid: Some(holder_pid as u32),
        seed: opt_str_of(payload, "seed"),
        session_phase: opt_str_of(payload, "session_phase"),
        background_job: crate::spawn_contract::background_job(
            payload,
            &str_of(payload, "substrate"),
        ),
    };
    let (caller, name) = (input.caller_session.clone(), input.name.clone());
    match spawn_gate::run_gate(&config_cwd, &home.registry_json(), input) {
        Ok(mut guard) => {
            // A `hold: false` caller (the mux revival door) wants the verdict,
            // not the keys: it is long-lived, so a mutex handed back to its
            // pid would sit held until the TTL and block every other spawn.
            // Release everything now; the answer carries null keys.
            if !payload.get("hold").and_then(Value::as_bool).unwrap_or(true) {
                guard.release();
                return json!({
                    "status": "admitted",
                    "gate_key": Value::Null,
                    "gate_holder": Value::Null,
                    "worker_key": Value::Null,
                    "worker_holder": Value::Null,
                });
            }
            // Take the keys BEFORE the guard drops: releasing them here would
            // free the very claims the caller must hold across dispatch.
            let (gate, worker) = guard.take_keys();
            let (gate_key, gate_holder) = unwrap_key(gate);
            let (worker_key, worker_holder) = unwrap_key(worker);
            json!({
                "status": "admitted",
                "gate_key": gate_key,
                "gate_holder": gate_holder,
                "worker_key": worker_key,
                "worker_holder": worker_holder,
            })
        }
        Err(refusal) => {
            // The caller holds this refusal, so the first-turn watch owes it
            // no gate notice for the same launch.
            let reason = refusal
                .receipt
                .as_ref()
                .and_then(|r| r.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("refused");
            crate::spawn_watch::settle_refused(&home, caller.as_deref(), &name, reason);
            json!({
                "status": "refused",
                "exit_code": refusal.exit_code,
                "receipt": refusal.receipt,
                "event": refusal.event,
            })
        }
    }
}

fn str_of(payload: &Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn opt_str_of(payload: &Value, key: &str) -> Option<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Bin-reachable twin of [`opt_str_of`], which is `pub(crate)`.
pub fn payload_str(payload: &Value, key: &str) -> Option<String> {
    opt_str_of(payload, key)
}

pub(crate) fn probe_answer(_payload: &Value) -> Value {
    probe::answer(None, _payload)
}

/// The same probe anchored at an explicit cwd, for in-process callers whose
/// config root is not the process cwd.
pub(crate) fn probe_answer_at(cwd: Option<&std::path::Path>, _payload: &Value) -> Value {
    probe::answer(cwd, _payload)
}

/// The probe's pieces, namespaced so the payload parsing and the row
/// rendering stay testable beside each other.
mod probe {
    use super::*;

    pub(super) fn answer(cwd: Option<&std::path::Path>, payload: &Value) -> Value {
        let config_cwd = cwd
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let home = crate::paths::AgentsHome::from_env();
        let registry_path = home.registry_json();
        let caller = opt_str_of(payload, "caller_session");
        let lanes_only = payload
            .get("only")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).any(|s| s == "lanes"))
            .unwrap_or(false);

        let ceiling = agents_config::max_live(&config_cwd) as usize;
        let floor = crate::capacity::thresholds(&config_cwd).floor as usize;
        let mut learned = crate::capacity::effective(&home, ceiling, floor);
        let mut cap = learned.cap;
        let floor_gb = agents_config::min_free_gb(&config_cwd);
        let swap_cap = agents_config::max_swap_pct(&config_cwd);

        let mut warnings: Vec<String> = Vec::new();
        let mut out: Map<String, Value> = Map::new();

        // Registry schema first, exactly as the Python probe ordered it.
        if let Err(refusal) = spawn_gate_lanes::check_registry_schema(&registry_path, &mut warnings)
        {
            let receipt = refusal.receipt.unwrap_or(Value::Null);
            let message = format!(
                "registry schema {} ahead of schema {} this fno understands; run fno update",
                receipt
                    .get("on_disk")
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                receipt
                    .get("understood")
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            );
            return refuse_with(
                "registry_schema",
                message,
                json!({
                    "on_disk": receipt.get("on_disk").cloned().unwrap_or(Value::Null),
                    "understood": receipt.get("understood").cloned().unwrap_or(Value::Null),
                }),
                &[],
                out,
                &warnings,
            );
        }

        // Read provider lanes before any refusal so the answer preserves the
        // quota evidence that explains a busy fleet. The probe reads the
        // named spawn's own odds: a reservation minted for that name redeems
        // at the gate, so the readout skips it the same way the gate does.
        let probe_name = opt_str_of(payload, "name");
        let lanes_result = lanes_answer(
            &config_cwd,
            &registry_path,
            probe_name.as_deref().filter(|n| !n.is_empty()),
            &mut warnings,
        );
        if let Ok(lanes) = &lanes_result {
            out.insert("lanes".into(), lanes.clone());
        }

        match crate::fleet_incident::verdict_for("spawns") {
            crate::fleet_incident::Verdict::Clear(_) => {}
            crate::fleet_incident::Verdict::Stopped(record) => {
                return refuse_with(
                    "fleet-stop",
                    format!(
                        "fleet incident stop is active (generation {}, reason: {})",
                        record.generation, record.reason
                    ),
                    json!({"generation": record.generation}),
                    &[],
                    out,
                    &warnings,
                );
            }
            crate::fleet_incident::Verdict::Unavailable(detail) => {
                return refuse_with(
                    "fleet-stop-unavailable",
                    format!("fleet incident state is unreadable ({detail})"),
                    json!({"detail": detail}),
                    &[],
                    out,
                    &warnings,
                );
            }
        }

        // The machine admission door, the SAME call the gate makes one door
        // after the incident stop. Without it a lead's saturation read sees
        // `accepted` while every spawn is refused on the runaway brake.
        if let Err(refusal) = crate::spawn_gate_admission::process_admission_gate() {
            let detail = refusal
                .event
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("machine runaway brake holds")
                .to_string();
            return refuse_with(
                "machine-runaway",
                detail.clone(),
                json!({"detail": detail}),
                &[],
                out,
                &warnings,
            );
        }

        // The route axis of the quota wall: the SAME call the gate makes, so
        // the probe and the gate cannot disagree about what refuses (the gate
        // runs it ahead of every machine axis).
        if let Some(provider) = opt_str_of(payload, "route_provider") {
            let mut lane_warnings = Vec::new();
            if let Err(refusal) =
                spawn_gate_lanes::check_lane_quota_lock(home.root(), &provider, &mut lane_warnings)
            {
                let receipt = refusal.receipt.unwrap_or(Value::Null);
                return refuse_with(
                    "provider_quota_lock",
                    format!(
                        "provider lane {} is rate-limited (resets_at {})",
                        receipt
                            .get("lane")
                            .and_then(Value::as_str)
                            .unwrap_or(&provider),
                        receipt
                            .get("resets_at")
                            .and_then(Value::as_f64)
                            .map(|r| r.to_string())
                            .unwrap_or_else(|| "unknown".into())
                    ),
                    receipt,
                    &[],
                    out,
                    &warnings,
                );
            }
        }

        // The slot count: the same counter the gate refuses on. The rows are
        // named right away, so every verdict this answer can take (refused on
        // max_live, refused later, accepted) carries them. Reservations are
        // named beside the registry rows, each entry tagged with its kind.
        // Leads take no worker slot; their count rides beside the slots.
        let (all_live, dropped) = match spawn_gate::live_rows_checked(&registry_path, &mut warnings)
        {
            LiveRead::Rows { rows, dropped } => (rows, Some(dropped)),
            // The filter's own degraded note rides `warnings`. A read that
            // failed has no tally to print.
            LiveRead::RegistryUnreadable(_) => (Vec::new(), None),
        };
        let (slot_row_entries, leads) = crate::spawn_gate_slots::split_leads(all_live.clone());
        let slot_reservations = spawn_gate::live_worker_slot_claims(&mut warnings);
        let slots = slot_row_entries.len() + slot_reservations.len();
        out.insert("leads".into(), json!(leads));
        // The user's own live sessions ride the same count; the gate shows
        // them apart (decision D3 revised).
        let yours = slot_row_entries
            .iter()
            .filter(|e| e.origin.as_deref() == Some("operator"))
            .count();
        out.insert("yours".into(), json!(yours));
        // The capacity fields ride EVERY verdict: saturation is when the
        // probe is most useful, so the numbers are in place before any
        // refusal returns, not only on the accepted tail.
        out.insert("effective".into(), json!(cap));
        out.insert("effective_ceiling".into(), json!(ceiling));
        let lead_note = match leads {
            0 => String::new(),
            1 => "; 1 lead takes no slot".to_string(),
            n => format!("; {n} leads take no slot"),
        };
        out.insert(
            "cap_clause".into(),
            json!(format!("{}{lead_note}", learned.clause())),
        );
        out.insert("floor".into(), json!(floor));
        if !learned.known {
            out.insert(
                "effective_note".into(),
                json!("effective cap unknown, using ceiling"),
            );
        }
        out.insert("slots".into(), json!(slots));
        let mut slot_rows_json: Vec<Value> = slot_row_entries
            .iter()
            .map(|r| {
                json!({"kind": "registry", "name": r.name, "node": r.node, "provider": r.provider})
            })
            .collect();
        slot_rows_json.extend(slot_reservations.iter().map(|r| {
            json!({
                "kind": "reservation",
                "name": r.name,
                "holder": r.holder,
                "pid": r.pid,
                "age_s": r.age_s,
                "state": r.state,
                "provider": r.provider,
            })
        }));
        out.insert("slot_rows".into(), json!(slot_rows_json));
        // Every live-status row the count left out, by reason, beside the
        // rows it counted. From here on every verdict carries both: the
        // object in `out`, the note line in `warnings`.
        if let Some(dropped) = dropped {
            warnings.extend(dropped.note_line());
            out.insert("dropped".into(), dropped.to_json());
        }
        // Every answer names its occupancy, not only the accepted one: a
        // refused spawn deserves the same fleet reading as an admitted one.
        out.insert("slots".into(), json!(slots));
        out.insert("max_live".into(), json!(cap));
        // The lanes answer, beside its decider (the gate's own cap and slot
        // occupancy): how many more spawn lanes fit. A machine-load hold caps
        // it at 0 through the SAME footprint admission the gate refuses
        // spawns on, so `fno doctor lanes` and the suite's thread cap read
        // one arithmetic (law d-b6cc1a2a: Python deletes, the gate decides).
        let mut headroom = cap.saturating_sub(slots);
        if let Ok(raw) = crate::footprint_cache::footprint_cause_cached(
            crate::footprint_cache::FOOTPRINT_CACHE_FRESH,
        ) {
            if let Some(verdict) = serde_json::from_str::<Value>(&raw).ok().and_then(|v| {
                v.get("admission")
                    .and_then(|a| a.get("verdict"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }) {
                if matches!(verdict.as_str(), "hold" | "undecidable" | "refuse") {
                    headroom = 0;
                    out.insert(
                        "headroom_note".into(),
                        json!(format!("cpu admission {verdict}, headroom capped at 0")),
                    );
                }
            }
        }
        out.insert("headroom".into(), json!(headroom));

        // The test feed rides only when the payload asks, so gate-status and
        // the leads pay nothing for it.
        if payload
            .get("tests")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            out.insert(
                "tests".into(),
                match crate::session_cost::test_stages(&home) {
                    Ok(tests) => tests,
                    Err(error) => json!({"error": error}),
                },
            );
        }

        let mut ram_row: Option<Value> = None;
        let mut cpu_rows: Vec<Value> = Vec::new();
        let mut cpu: Option<spawn_gate::AdmissionPayload> = None;

        if !lanes_only {
            // The slot cap is a probe refusal exactly as the gate refuses. The
            // user's max_live refuses here; the learned cap waits for the
            // machine gates below, and yields when they read room.
            if slots >= learned.ceiling {
                // The burst may still apply past the ceiling: fall through to
                // the machine rows when the memory axis is on and the fleet
                // has settled. Refuse at the ceiling otherwise, naming the
                // burst word that held it. The floor check comes first, so a
                // floor-off refusal reads nothing it will not use.
                if floor_gb <= 0.0 {
                    let top = crate::spawn_gate_slots::at_ceiling(&learned);
                    return refuse_with(
                        "max_live",
                        format!("{slots} live worker slots >= {}", top.clause()),
                        json!({"count": slots, "max_live": top.cap, "burst": "memory_off"}),
                        &[fleet_row(slots, top.cap, yours)],
                        out,
                        &warnings,
                    );
                }
                let newest = crate::spawn_gate_slots::newest_slot_age_s(
                    &slot_row_entries,
                    &slot_reservations,
                    "",
                    registry_path.parent(),
                    chrono::Utc::now(),
                );
                let settled = matches!(
                    newest,
                    Some(s) if s >= crate::spawn_gate_slots::BURST_SETTLE.as_secs()
                );
                if !settled {
                    let top = crate::spawn_gate_slots::at_ceiling(&learned);
                    let word = if newest.is_none() {
                        "settle_unread"
                    } else {
                        "settling"
                    };
                    return refuse_with(
                        "max_live",
                        format!("{slots} live worker slots >= {}", top.clause()),
                        json!({"count": slots, "max_live": top.cap, "burst": word}),
                        &[fleet_row(slots, top.cap, yours)],
                        out,
                        &warnings,
                    );
                }
            }
            // The blueprint axis shows the same verdict a spawn would get
            //: gate-status never lies about a bp spawn's odds.
            let bp_name = opt_str_of(payload, "name").unwrap_or_default();
            if let Err(receipt) = spawn_gate::check_blueprint_cap(
                &config_cwd,
                &registry_path,
                &bp_name,
                spawn_gate::gate_node().as_deref(),
                &all_live,
            ) {
                let parsed: Value = serde_json::from_str(&receipt).unwrap_or(Value::Null);
                let reason = parsed
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("blueprint_cap")
                    .to_string();
                let remedy = parsed
                    .get("remedy")
                    .and_then(Value::as_str)
                    .unwrap_or("plan it in a native subagent (decision d-94853e86)");
                let count = parsed
                    .get("count")
                    .and_then(Value::as_u64)
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                let max_word = parsed
                    .get("max_live")
                    .or_else(|| parsed.get("max_live_per_territory"))
                    .and_then(Value::as_u64)
                    .map(|m| m.to_string())
                    .unwrap_or_default();
                return refuse_with(
                    &reason,
                    format!("{count} live blueprint row(s) at cap {max_word}; {remedy}"),
                    parsed,
                    &[],
                    out,
                    &warnings,
                );
            }
            // Memory terms: the SAME call the gate makes, so the probe and
            // the gate cannot disagree about what refuses.
            let mem = spawn_gate::read_memory(floor_gb, swap_cap);
            let mem_term =
                spawn_gate::ram_floor_term(mem.avail, floor_gb, mem.swap, mem.swapin_bps, swap_cap);
            ram_row = Some(ram_floor_row(&mem, floor_gb, swap_cap, &mem_term));
            if let Some((reason, term)) = mem_term {
                return refuse_with(
                    reason,
                    term,
                    json!({
                        "available_gb": mem.avail,
                        "min_free_gb": floor_gb,
                        "swap_used_pct": mem.swap,
                        "max_swap_pct": swap_cap,
                        "swapin_mib_per_s": mem.swapin_bps.map(|r| r / spawn_gate::MIB),
                    }),
                    &make_rows(None, slots, cap, yours, ram_row, Vec::new()),
                    out,
                    &warnings,
                );
            }
            // Disk floor: the same call the gate makes, so the check-in
            // capacity line names `disk_floor` before a spawn is tried.
            let disk_floor_gb = agents_config::min_free_disk_gb(&config_cwd);
            let disk_free = crate::disk_floor::free_disk_gb(home.root());
            if let Some(term) = crate::disk_floor::disk_floor_term(disk_free, disk_floor_gb) {
                return refuse_with(
                    "disk_floor",
                    term,
                    json!({
                        "free_disk_gb": disk_free,
                        "min_free_disk_gb": disk_floor_gb,
                    }),
                    &make_rows(None, slots, cap, yours, ram_row, Vec::new()),
                    out,
                    &warnings,
                );
            }
            // CPU axis: one footprint reading feeds the verdict and the rows.
            let (prefetched, probe_err) = match spawn_gate::footprint_cause_raw() {
                Ok(raw) => (Some(raw), None),
                Err(why) => (None, Some(why)),
            };
            let admission = spawn_gate::check_cpu_axis(prefetched.as_deref(), probe_err.as_deref());
            cpu_rows = vec![cpu_share_row(&admission)];
            match admission.verdict.as_str() {
                "hold" => {
                    return refuse_with(
                        "fleet_cpu_share",
                        admission.reason.clone(),
                        json!({
                            "axis": "fleet_cpu_share",
                            "share_low": admission.share_low,
                            "ceiling": admission.ceiling,
                        }),
                        &make_rows(None, slots, cap, yours, ram_row, cpu_rows),
                        out,
                        &warnings,
                    );
                }
                _ => {}
            }
            cpu = Some(admission);
            if slots >= cap {
                if slots >= learned.ceiling && learned.cap >= learned.ceiling {
                    // The machine rows read room; only the settle window
                    // decides. The read borrows; the fold applies on yields.
                    let burst = crate::spawn_gate_slots::burst(
                        slots,
                        &learned,
                        floor_gb,
                        swap_cap,
                        &slot_row_entries,
                        &slot_reservations,
                        "",
                        registry_path.parent(),
                    );
                    match burst {
                        Some(crate::spawn_gate_slots::Burst::Yields) => {
                            let pre_clause = learned.clause();
                            learned = crate::spawn_gate_slots::past_ceiling(&learned, slots);
                            cap = learned.cap;
                            out.insert("max_live".into(), json!(cap));
                            out.insert(
                                "cap_clause".into(),
                                json!(format!(
                                    "{pre_clause}{lead_note}; burst past agents.max_live {}: CPU and RAM have room",
                                    learned.ceiling
                                )),
                            );
                        }
                        Some(b) => {
                            return refuse_with(
                                "max_live",
                                format!(
                                    "{slots} live worker slots >= {} ({})",
                                    learned.clause(),
                                    b.word()
                                ),
                                json!({"count": slots, "max_live": cap, "burst": b.word()}),
                                &[fleet_row(slots, cap, yours)],
                                out,
                                &warnings,
                            );
                        }
                        None => {
                            return refuse_with(
                                "max_live",
                                format!("{slots} live worker slots >= {}", learned.clause()),
                                json!({"count": slots, "max_live": cap}),
                                &[fleet_row(slots, cap, yours)],
                                out,
                                &warnings,
                            );
                        }
                    }
                } else if !crate::spawn_gate_slots::cap_yields(&learned, slots, floor_gb, swap_cap)
                {
                    return refuse_with(
                        "max_live",
                        format!("{slots} live worker slots >= {}", learned.clause()),
                        json!({"count": slots, "max_live": cap}),
                        &[fleet_row(slots, cap, yours)],
                        out,
                        &warnings,
                    );
                } else {
                    out.insert(
                        "cap_clause".into(),
                        json!(format!(
                            "{}{lead_note}; the learned cap yields: CPU and RAM have room",
                            learned.clause()
                        )),
                    );
                    learned = crate::spawn_gate_slots::at_ceiling(&learned);
                    cap = learned.cap;
                    out.insert("max_live".into(), json!(cap));
                }
            }
        }

        // Lead share: only a caller whose session resolved is checked.
        let reading = spawn_gate_lanes::share_reading(
            &registry_path,
            cap,
            caller.as_deref(),
            Some(&crate::paths::AgentsHome::from_env().terminal_runs_dir()),
        );
        if let (Some(caller), Some(leads), Some(share), Some(held)) = (
            caller.as_deref(),
            reading.leads,
            reading.share,
            reading.held,
        ) {
            if !caller.is_empty() && reading.refuses(cap) == Some(true) {
                let free = reading.free(cap).unwrap_or(0);
                let owed = reading.owed.unwrap_or(0);
                let mut message = format!(
                    "this lead holds {held} of {} across {leads} leads (share {share}); \
                     {free} seat(s) free and {owed} owed to other leads",
                    learned.clause()
                );
                message.push_str(&crate::spawn_gate::held_rows_suffix(
                    reading.held_rows.as_ref(),
                ));
                return refuse_with(
                    "lead_share",
                    message,
                    json!({
                        "lead": caller,
                        "held": held,
                        "share": share,
                        "max_live": cap,
                        "leads": leads,
                        "free": free,
                        "owed": owed,
                        "held_rows": reading.held_rows.clone().unwrap_or_default(),
                    }),
                    &make_rows(None, slots, cap, yours, ram_row, cpu_rows),
                    out,
                    &warnings,
                );
            }
        }

        // The lanes: every capped provider AND every provider a live row names.
        let lanes = match lanes_result {
            Ok(lanes) => lanes,
            Err(fault) => {
                return json!({
                    "verdict": "unknown",
                    "reason": "lane_count_unavailable",
                    "provider": fault.provider,
                    "error": fault.error,
                });
            }
        };

        // Lanes refuse only when EVERY capped lane is full.
        let mut full: Vec<String> = Vec::new();
        let mut capped_lanes = 0usize;
        for (provider, lane) in lanes.as_object().map(|m| m.iter()).into_iter().flatten() {
            let Some(lane_cap) = lane.get("cap").and_then(Value::as_u64) else {
                continue;
            };
            capped_lanes += 1;
            let live = lane.get("live").and_then(Value::as_u64).unwrap_or(0);
            if live >= lane_cap {
                full.push(format!("{provider} {live}/{lane_cap}"));
            }
        }
        if capped_lanes > 0 && full.len() == capped_lanes {
            return refuse_with(
                "provider_cap",
                format!("every dispatch lane at cap: {}", full.join(", ")),
                json!({"lanes": lanes}),
                &make_rows(Some(&lanes), slots, cap, yours, ram_row, cpu_rows),
                out,
                &warnings,
            );
        }

        // Accepted: the readings that admitted it, a trigger is only
        // actionable beside its reading.
        out.insert("verdict".into(), json!("accepted"));
        // The gate's advisory notes (the unattributed-stamp registry hygiene
        // among them) ride the answer; the spawn path no longer prints them.
        out.insert("warnings".into(), json!(warnings));
        out.insert("lanes".into(), lanes.clone());
        out.insert("live_workers".into(), json!(slots));
        out.insert("share".into(), share_json(&reading));
        if let Some(payload_adm) = &cpu {
            out.insert("share_low".into(), json!(payload_adm.share_low));
            out.insert("ceiling".into(), json!(payload_adm.ceiling));
        }
        if floor_gb > 0.0 {
            out.insert("min_free_gb".into(), json!(floor_gb));
            // available_ram_gb rides only when the RAM read ran.
        }
        if swap_cap > 0.0 {
            out.insert("max_swap_pct".into(), json!(swap_cap));
            // swap_used_pct rides only when the swap read ran.
        }
        out.insert(
            "rows".into(),
            json!(make_rows(
                Some(&lanes),
                slots,
                cap,
                yours,
                ram_row,
                cpu_rows
            )),
        );
        Value::Object(out)
    }
}

fn unwrap_key(held: Option<(String, String)>) -> (Value, Value) {
    match held {
        Some((key, holder)) => (json!(key), json!(holder)),
        None => (Value::Null, Value::Null),
    }
}

/// A refused probe: verdict + reason + message + the refused fields, plus the
/// measurement rows and the notes read so far. A refusal is not the end of
/// the answer: each carries whatever the probe managed to read before it
/// refused.
fn refuse_with(
    reason: &str,
    message: String,
    mut extra: Value,
    rows: &[Value],
    mut out: Map<String, Value>,
    warnings: &[String],
) -> Value {
    let mut refusal_rows = rows.to_vec();
    if !refusal_rows.iter().any(|row| {
        matches!(
            row.get("verdict").and_then(Value::as_str),
            Some("refuse" | "hold")
        )
    }) {
        refusal_rows.push(json!({
            "name": "gate-verdict",
            "measured": reason,
            "threshold": "accepted",
            "verdict": "refuse",
            "note": message.clone(),
        }));
    }

    out.insert("verdict".into(), json!("refused"));
    out.insert("reason".into(), json!(reason));
    out.insert("message".into(), json!(message));
    out.insert("warnings".into(), json!(warnings));
    if let Some(obj) = extra.as_object_mut() {
        let moved: Vec<(String, Value)> =
            obj.iter_mut().map(|(k, v)| (k.clone(), v.take())).collect();
        for (k, v) in moved {
            out.insert(k, v);
        }
    }
    out.insert("rows".into(), json!(refusal_rows));
    Value::Object(out)
}

/// The fleet-rows Gate dict.
fn fleet_row(slots: usize, cap: usize, yours: usize) -> Value {
    let mut row = Map::new();
    row.insert("name".into(), json!("fleet-rows"));
    row.insert("measured".into(), json!(slots.to_string()));
    // Occupants: the user's own live sessions (origin operator). They count
    // toward the cap and are shown apart (decision D3 revised).
    row.insert("yours".into(), json!(yours));
    row.insert("threshold".into(), json!(cap.to_string()));
    row.insert(
        "verdict".into(),
        json!(if slots >= cap { "refuse" } else { "pass" }),
    );
    row.insert("key".into(), json!("agents.max_live"));
    row.insert(
        "note".into(),
        json!("x-aaaa: rows are not what the machine spends; see the machine gates"),
    );
    Value::Object(row)
}

/// The Gate-dict row list: provider-lane per lane, fleet-rows, then whatever
/// machine rows the mode read (RAM floor, CPU share).
fn make_rows(
    lanes: Option<&Value>,
    slots: usize,
    cap: usize,
    yours: usize,
    ram_row: Option<Value>,
    cpu_rows: Vec<Value>,
) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    if let Some(lanes) = lanes {
        let mut lane_rows: Vec<(String, Value)> = lanes
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        lane_rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (provider, lane) in lane_rows {
            let Some(live) = lane.get("live").and_then(Value::as_u64) else {
                continue;
            };
            let lane_cap = lane.get("cap").and_then(Value::as_u64);
            let full = lane_cap.is_some_and(|c| live >= c);
            let mut row = Map::new();
            row.insert("name".into(), json!("provider-lane"));
            row.insert("measured".into(), json!(format!("{live} ({provider})")));
            row.insert(
                "threshold".into(),
                json!(lane_cap
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "uncapped".into())),
            );
            row.insert(
                "verdict".into(),
                json!(if full { "refuse" } else { "pass" }),
            );
            row.insert(
                "key".into(),
                json!(format!("agents.provider_limits.{provider}.lanes")),
            );
            rows.push(Value::Object(row));
        }
    }
    rows.push(fleet_row(slots, cap, yours));
    rows.extend(ram_row);
    rows.extend(cpu_rows);
    rows
}

fn ram_floor_row(
    mem: &spawn_gate::MemoryReading,
    floor_gb: f64,
    swap_cap: f64,
    term: &Option<(&'static str, String)>,
) -> Value {
    let avail_word = if floor_gb <= 0.0 {
        "off".to_string()
    } else {
        mem.avail
            .map(|v| format!("{v:.1}GB"))
            .unwrap_or_else(|| "unreadable".into())
    };
    let swap_word = if swap_cap <= 0.0 {
        "off".to_string()
    } else {
        mem.swap
            .map(|v| format!("{v:.1}%"))
            .unwrap_or_else(|| "unreadable".into())
    };
    let swapin_word = if swap_cap <= 0.0 {
        "off".to_string()
    } else if mem.swap.is_none_or(|s| s < swap_cap) {
        "not sampled (under cap)".to_string()
    } else {
        mem.swapin_bps
            .map(|r| format!("{:.1} MiB/s", r / spawn_gate::MIB))
            .unwrap_or_else(|| "unreadable".into())
    };
    let mut row = Map::new();
    row.insert("name".into(), json!("ram-floor"));
    row.insert(
        "measured".into(),
        json!(format!(
            "{avail_word} / swap {swap_word} / swap-in {swapin_word}"
        )),
    );
    row.insert(
        "threshold".into(),
        json!(format!("{floor_gb:.1}GB / cap {swap_cap:.0}%")),
    );
    row.insert(
        "verdict".into(),
        json!(if term.is_some() {
            "refuse"
        } else if floor_gb <= 0.0 && swap_cap <= 0.0 {
            "skipped: RAM and swap unchecked"
        } else {
            "pass"
        }),
    );
    row.insert(
        "key".into(),
        json!("agents.min_free_gb / agents.max_swap_pct"),
    );
    Value::Object(row)
}

fn cpu_share_row(payload: &spawn_gate::AdmissionPayload) -> Value {
    let unreadable = payload.axis == "cpu_instrument";
    let verdict = match payload.verdict.as_str() {
        "hold" => "hold",
        _ => "pass",
    };
    let mut row = Map::new();
    row.insert("name".into(), json!("cpu-share"));
    row.insert(
        "measured".into(),
        json!(if unreadable {
            "unreadable".to_string()
        } else {
            format!(
                "{:.2}/{:.2} cores",
                payload.fleet_cores, payload.capacity_cores
            )
        }),
    );
    row.insert(
        "threshold".into(),
        json!(if unreadable {
            "-".to_string()
        } else {
            format!("{:.0}%", payload.ceiling * 100.0)
        }),
    );
    row.insert("verdict".into(), json!(verdict));
    row.insert("key".into(), json!("agents.max_fleet_cpu_share"));
    row.insert("note".into(), json!(payload.reason));
    Value::Object(row)
}

fn share_json(reading: &spawn_gate_lanes::ShareReading) -> Value {
    let mut share = Map::new();
    share.insert("leads".into(), json!(reading.leads));
    share.insert("share".into(), json!(reading.share));
    share.insert("held".into(), json!(reading.held));
    share.insert("fleet".into(), json!(reading.fleet));
    share.insert("owed".into(), json!(reading.owed));
    share.insert(
        "held_rows".into(),
        json!(reading.held_rows.clone().unwrap_or_default()),
    );
    share.insert(
        "unattributed".into(),
        json!(reading
            .unattributed_rows
            .clone()
            .map(|rows| {
                let mut un = Map::new();
                un.insert("count".into(), json!(rows.len()));
                un.insert("rows".into(), json!(rows));
                Value::Object(un)
            })
            .unwrap_or(Value::Null)),
    );
    Value::Object(share)
}

/// The lanes block: every provider the coerced table declares (including
/// uncapped entries, or the built-in table when absent) and every live provider.
/// `Err` = one lane count faulted, which is the probe's unknown verdict,
/// never a zero.
pub(crate) fn lanes_answer(
    config_cwd: &std::path::Path,
    registry_path: &std::path::Path,
    redeemer: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Value, spawn_gate_lanes::LaneFault> {
    let home = crate::paths::AgentsHome::from_env();
    let now_epoch = crate::provider_cap::now_epoch_secs();
    let snapshot = crate::provider_cap::read_persisted_snapshot(&home);
    let fresh = snapshot
        .as_ref()
        .is_some_and(|s| now_epoch.saturating_sub(s.measured_at_epoch) <= 1_800);
    let quota_source = match snapshot.as_ref() {
        Some(_) if fresh => "snapshot",
        Some(_) => "stale-snapshot",
        None => "no-snapshot",
    };
    let quota_details = if fresh {
        snapshot
            .as_ref()
            .map(crate::provider_cap::quota_details_from_snapshot)
    } else {
        None
    };
    let caps = spawn_gate_lanes::provider_lane_caps(config_cwd);
    let mut providers: Vec<String> = caps.keys().cloned().collect();
    if let Ok(registry) = crate::state::load_registry(registry_path) {
        let mut observed: Vec<String> = registry
            .entries
            .iter()
            .filter(|e| crate::spawn_gate::status_is_liveish(&e.status))
            .filter_map(|e| e.provider.clone())
            .filter(|p| !p.is_empty())
            .collect();
        observed.sort();
        observed.dedup();
        for p in observed {
            if !providers.contains(&p) {
                providers.push(p);
            }
        }
    }
    providers.sort();
    providers.dedup();

    let mut lanes = Map::new();
    // One journal read for the whole probe: every provider's lane count
    // judges the same waiting-worker question at the same instant.
    let questions_raw = spawn_gate_lanes::read_questions_journal(registry_path, warnings);
    let watched = spawn_gate_lanes::watched_ids(registry_path, warnings);
    for provider in providers {
        let cap = caps.get(&provider).copied().flatten();
        match spawn_gate_lanes::provider_live_count_with_questions(
            registry_path,
            &provider,
            &questions_raw,
            &watched,
            redeemer,
            warnings,
        ) {
            Ok(reading) => {
                let mut lane = Map::new();
                lane.insert("cap".into(), json!(cap));
                lane.insert("live".into(), json!(reading.count));
                lane.insert("counted".into(), json!(reading.counted));
                lane.insert(
                    "reserved".into(),
                    json!(reading
                        .reserved
                        .iter()
                        .map(|(name, exp)| serde_json::json!({
                            "name": name,
                            "expires_at": json!(exp),
                        }))
                        .collect::<Vec<_>>()),
                );
                lane.insert(
                    "parked".into(),
                    json!(reading
                        .parked
                        .iter()
                        .map(|(name, why)| match why.strip_prefix("watch:") {
                            Some(blocker) => serde_json::json!({
                                "name": name,
                                "watch": blocker,
                            }),
                            None => serde_json::json!({
                                "name": name,
                                "question_id": json!(why),
                            }),
                        })
                        .collect::<Vec<_>>()),
                );
                let detail = quota_details
                    .as_ref()
                    .and_then(|details| details.get(&provider));
                let quota = match detail {
                    Some(detail) => {
                        // A future reset renders beside the state word: the
                        // operator reading the wall wants when it lifts, not
                        // just that it holds.
                        match detail.reset_epoch.filter(|reset| *reset > now_epoch) {
                            Some(reset) => format!(
                                "{} (resets {})",
                                detail.state,
                                crate::provider_cap::epoch_to_rfc3339(reset)
                            ),
                            None => detail.state.clone(),
                        }
                    }
                    None => "unmeasured".to_string(),
                };
                lane.insert("quota".into(), json!(quota));
                lane.insert(
                    "quota_blocked".into(),
                    json!(detail.map(|d| d.blocked.clone()).unwrap_or_default()),
                );
                lanes.insert(provider, Value::Object(lane));
            }
            Err(error) => {
                return Err(spawn_gate_lanes::LaneFault { provider, error });
            }
        }
    }
    lanes.insert("quota_source".into(), json!(quota_source));
    Ok(Value::Object(lanes))
}

#[cfg(test)]
#[path = "spawn_gate_command_tests.rs"]
mod tests;
