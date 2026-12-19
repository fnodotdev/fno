//! The daemon's `agent.gate-probe` command: the spawn-gate probe's answer
//! served from one daemon-side compute instead of one child per caller.
//!
//! The mux client's org block reads this answer every refresh TTL. The
//! client used to spawn `fno-agent spawn-gate` per read, which made the
//! probe a per-client child paying a whole-fleet read (~1.6s CPU measured)
//! every 15 seconds - the reading the slowness audit budgeted at 0.02
//! cores of client child CPU. Here the daemon computes the SAME probe
//! in process (`probe_answer_at`, probe mode only) once per cwd per TTL
//! and every caller reads the cached answer over the socket.
//!
//! The cache keys on the caller's cwd because the probe's config reads
//! (`agents.max_live`, thresholds, provider lane caps) resolve per cwd: one
//! machine serving two spaces keeps two answers. One compute lock caps
//! concurrent computes at one across every cwd; a caller that arrives while
//! one computes never queues behind it - it serves its stale entry, the same
//! never-queue shape the truth probe's latch uses, so a hung compute
//! degrades one request instead of wedging every glance on the machine.

use crate::protocol::{ErrorCode, Request, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// How long one cwd's answer stays fresh. Matches the truth probe's 60s
/// cadence: both read the whole fleet, both amortize one compute across
/// every client of the daemon.
pub(crate) const GATE_PROBE_CACHE_TTL: Duration = Duration::from_secs(60);
pub(crate) const LANES_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
struct LanesParams {
    cwd: Option<String>,
}

/// The payload the mux client sends, as the daemon-side default.
fn default_probe_payload() -> Value {
    json!({"mode": "probe", "only": ["lanes"], "tests": true})
}

/// The daemon's `agent.gate-probe` handler. Params: `cwd` (required - the
/// probe's config root), `payload` (optional, defaults to the probe
/// payload). The answer carries `cached_s`: 0 for a fresh compute, else the
/// served entry's age, so a client can render honesty about freshness.
pub(crate) fn gate_probe_rpc<C>(_ctx: &C, req: &Request) -> Response {
    let Some(cwd) = req.params.get("cwd").and_then(Value::as_str) else {
        return Response::err(
            req.id,
            ErrorCode::InvalidParams,
            "missing `cwd`: the probe's config root is per caller",
        );
    };
    if cwd.is_empty() {
        return Response::err(req.id, ErrorCode::InvalidParams, "`cwd` is empty");
    }
    let payload = match req.params.get("payload") {
        Some(p) if p.is_object() => p.clone(),
        Some(_) => {
            return Response::err(
                req.id,
                ErrorCode::InvalidParams,
                "`payload` must be the probe's JSON object",
            )
        }
        None => default_probe_payload(),
    };
    if payload.get("mode").and_then(Value::as_str) != Some("probe") {
        // The gate mode holds the spawn mutex and mints reservations; this
        // command serves readings only.
        return Response::err(
            req.id,
            ErrorCode::InvalidParams,
            "only `mode: \"probe\"` answers over the socket",
        );
    }
    let key = format!("gate-probe:{cwd}");
    let (answer, cached_s) = match cache().serve(&key, GATE_PROBE_CACHE_TTL, || {
        crate::spawn_gate_command::probe_answer_at(Some(Path::new(cwd)), &payload)
    }) {
        Ok(served) => served,
        // A compute is in flight for this cwd's first read: one error sends
        // the client to its spawn fallback for this TTL, never a queue.
        Err(()) => {
            return Response::err(
                req.id,
                ErrorCode::Internal,
                "a compute is in flight and no cached answer exists yet",
            )
        }
    };
    Response::ok(req.id, json!({"answer": answer, "cached_s": cached_s}))
}

pub(crate) fn lanes_rpc<C>(_ctx: &C, req: &Request) -> Response {
    let params: LanesParams = match serde_json::from_value(req.params.clone()) {
        Ok(params) => params,
        Err(error) => {
            return Response::err(
                req.id,
                ErrorCode::InvalidParams,
                format!("invalid lanes params: {error}"),
            )
        }
    };
    let Some(cwd) = params.cwd.as_deref() else {
        return Response::err(
            req.id,
            ErrorCode::InvalidParams,
            "missing `cwd`: the lane reading uses the caller's config root",
        );
    };
    if cwd.is_empty() {
        return Response::err(req.id, ErrorCode::InvalidParams, "`cwd` is empty");
    }
    let key = format!("lanes:{cwd}");
    let (answer, cached_s) = match cache().serve(&key, LANES_CACHE_TTL, || {
        crate::fleet_lanes::read_lanes_at(Path::new(cwd)).to_json()
    }) {
        Ok(served) => served,
        Err(()) => {
            return Response::err(
                req.id,
                ErrorCode::Internal,
                "a compute is in flight and no cached answer exists yet",
            )
        }
    };
    Response::ok(req.id, json!({"answer": answer, "cached_s": cached_s}))
}

/// One cwd-keyed answer cache with a single compute. `serve` returns the
/// answer and its age in seconds (0 for a fresh compute).
pub(crate) struct GateProbeCache {
    entries: Mutex<HashMap<String, (Instant, Value)>>,
    /// Caps concurrent computes at one across every cwd: the probe reads
    /// the whole registry and process table, so two computes racing would
    /// both pay the whole cost for answers one would serve. Taken with
    /// `try_lock`, never a blocking lock - the probe's own child reads
    /// (`vm_stat`, `sysctl`) carry no timeout, so a queued caller could
    /// wait unbounded behind one stuck compute.
    compute: Mutex<()>,
}

impl GateProbeCache {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            compute: Mutex::new(()),
        }
    }

    /// A fresh entry's `(answer, age_s)`, else `None`. Poison recovery
    /// takes the inner map: a panicked reader must not wedge the glance.
    fn fresh(&self, key: &str, ttl: Duration) -> Option<(Value, u64)> {
        self.entry(key, true, ttl)
    }

    /// Any entry regardless of age - the contended path serves stale rather
    /// than queues, and the age word renders the honesty.
    fn stale(&self, key: &str) -> Option<(Value, u64)> {
        self.entry(key, false, Duration::ZERO)
    }

    fn entry(&self, key: &str, fresh_only: bool, ttl: Duration) -> Option<(Value, u64)> {
        let map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (at, answer) = map.get(key)?;
        let age = at.elapsed();
        if fresh_only && age >= ttl {
            return None;
        }
        Some((answer.clone(), age.as_secs()))
    }

    pub(crate) fn serve(
        &self,
        key: &str,
        ttl: Duration,
        compute: impl FnOnce() -> Value,
    ) -> Result<(Value, u64), ()> {
        if let Some(hit) = self.fresh(key, ttl) {
            return Ok(hit);
        }
        let _gate: MutexGuard<'_, ()> = match self.compute.try_lock() {
            Ok(gate) => gate,
            // Another cwd is computing (or one panicked): serve this cwd's
            // stale answer rather than queue. With no entry at all the
            // caller errors and its client falls back to the spawn for one
            // TTL - the rare case of two first-ever computes racing across
            // cwds, never a wedged glance.
            Err(_contended) => return self.stale(key).ok_or(()),
        };
        let answer = compute();
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.insert(key.to_string(), (Instant::now(), answer.clone()));
        Ok((answer, 0))
    }
}

fn cache() -> &'static GateProbeCache {
    static CACHE: OnceLock<GateProbeCache> = OnceLock::new();
    CACHE.get_or_init(GateProbeCache::new)
}

#[cfg(test)]
#[path = "spawn_gate_probe_tests.rs"]
mod tests;
