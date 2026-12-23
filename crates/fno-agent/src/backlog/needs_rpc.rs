use crate::paths::AgentsHome;
use crate::protocol::{ErrorCode, Request, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const ITEMS_CACHE_TTL: Duration = Duration::from_secs(10);
const COMPUTE_IN_FLIGHT: &str = "a compute is in flight and no current cached answer is available";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NeedsParams {
    cwd: Option<String>,
    leg: Option<NeedsLeg>,
    since_epoch: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NeedsLeg {
    Items,
    Window,
}

struct Entry {
    at: Instant,
    mark: Vec<String>,
    payload: Value,
}

#[derive(Debug, Clone, Copy)]
struct InFlight;

#[derive(Deserialize)]
struct NeedsSources {
    sources: Vec<NeedSource>,
}

#[derive(Deserialize)]
struct NeedSource {
    store: Option<String>,
    readable: Option<bool>,
    error: Option<String>,
}

pub(crate) struct NeedsCache {
    entries: Mutex<HashMap<PathBuf, Entry>>,
    compute: Mutex<()>,
    window_compute: Mutex<()>,
}

impl NeedsCache {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            compute: Mutex::new(()),
            window_compute: Mutex::new(()),
        }
    }

    fn items(
        &self,
        home: &AgentsHome,
        cwd: &Path,
        compute: impl FnOnce() -> (Value, Option<String>),
    ) -> Result<(Value, Option<String>, u64), InFlight> {
        let fno_dir = home
            .root()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".fno"));
        let mark = crate::attention_arm::inputs_mark(&fno_dir, cwd);
        if let Some(mark) = &mark {
            if let Some((payload, age)) = self.fresh(cwd, mark) {
                return Ok((payload, None, age));
            }
        }
        let _guard: MutexGuard<'_, ()> = self.compute.try_lock().map_err(|_| InFlight)?;
        let (payload, error) = compute();
        if error.is_none() {
            if let Some(mark) = mark {
                self.entries
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(
                        cwd.to_path_buf(),
                        Entry {
                            at: Instant::now(),
                            mark,
                            payload: payload.clone(),
                        },
                    );
            }
        }
        Ok((payload, error, 0))
    }

    fn fresh(&self, cwd: &Path, mark: &[String]) -> Option<(Value, u64)> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = entries.get(cwd)?;
        let age = entry.at.elapsed();
        if age >= ITEMS_CACHE_TTL || entry.mark.as_slice() != mark {
            return None;
        }
        Some((entry.payload.clone(), age.as_secs()))
    }
}

fn window_answer(id: u64, compute: &Mutex<()>, read: impl FnOnce() -> Value) -> Response {
    let _guard = match compute.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Response::err(id, ErrorCode::Internal, COMPUTE_IN_FLIGHT)
        }
    };
    Response::ok(id, json!({"answer": read(), "cached_s": 0}))
}

fn cache() -> &'static NeedsCache {
    static CACHE: OnceLock<NeedsCache> = OnceLock::new();
    CACHE.get_or_init(NeedsCache::new)
}

pub(crate) fn rpc(home: &AgentsHome, req: &Request) -> Response {
    let params: NeedsParams = match serde_json::from_value(req.params.clone()) {
        Ok(params) => params,
        Err(error) => {
            return Response::err(
                req.id,
                ErrorCode::InvalidParams,
                format!("invalid needs params: {error}"),
            )
        }
    };
    let Some(cwd) = params.cwd.as_deref() else {
        return Response::err(req.id, ErrorCode::InvalidParams, "missing `cwd`");
    };
    if cwd.is_empty() {
        return Response::err(req.id, ErrorCode::InvalidParams, "`cwd` is empty");
    }
    let Some(leg) = params.leg else {
        return Response::err(req.id, ErrorCode::InvalidParams, "missing `leg`");
    };
    let cwd = Path::new(cwd);
    match leg {
        NeedsLeg::Items => match cache().items(home, cwd, || {
            let (payload, status) = crate::gc_sweep::graph_snapshot::advisory(|| {
                crate::needs::items_payload(home, cwd)
            });
            if status == 0 {
                (payload, None)
            } else {
                let reason = unreadable_reason(&payload)
                    .unwrap_or_else(|| "needs --items has an unreadable source".to_string());
                (payload, Some(reason))
            }
        }) {
            Ok((payload, error, cached_s)) => Response::ok(
                req.id,
                json!({"answer": payload, "error": error, "cached_s": cached_s}),
            ),
            Err(InFlight) => Response::err(req.id, ErrorCode::Internal, COMPUTE_IN_FLIGHT),
        },
        NeedsLeg::Window => {
            let Some(since) = params.since_epoch else {
                return Response::err(
                    req.id,
                    ErrorCode::InvalidParams,
                    "missing `since_epoch` for the window leg",
                );
            };
            window_answer(req.id, &cache().window_compute, || {
                json!(crate::needs::window_items(
                    home,
                    cwd,
                    since,
                    crate::needs::DEFAULT_FIRES_FLOOR
                ))
            })
        }
    }
}

fn unreadable_reason(payload: &Value) -> Option<String> {
    let payload: NeedsSources = serde_json::from_value(payload.clone()).ok()?;
    let bad = payload
        .sources
        .into_iter()
        .find(|source| source.readable == Some(false))?;
    let store = bad.store.as_deref().unwrap_or("source");
    let error = bad.error.as_deref().unwrap_or("");
    Some(if error.is_empty() {
        store.to_string()
    } else {
        format!("{store}: {error}")
    })
}

#[cfg(test)]
#[path = "needs_rpc_tests.rs"]
mod tests;
