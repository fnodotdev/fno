use crate::needs::ItemsRead;
use crate::paths::AgentsHome;
use crate::protocol::{ErrorCode, Request, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// The backstop on a held answer. A row change shows on the next poll whatever
/// its age, so this bounds only what the clock alone changes: a decision that
/// expires, or a question that reaches the user because no lead kept it.
const ITEMS_CACHE_TTL: Duration = Duration::from_secs(30);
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

/// Everything outside the backlog rows that can change an items answer.
struct Mark {
    /// The notes, the lane, the probe readings and the queued questions.
    stamps: Vec<String>,
    decisions: crate::backlog::decisions::ContentStamp,
    journals: Vec<(PathBuf, Option<i64>)>,
}

impl Mark {
    /// Taken before the read it marks, so a write that lands mid-read makes
    /// the next poll read again. None when an input cannot be read.
    fn take(home: &AgentsHome, fno_dir: &Path, cwd: &Path) -> Option<Self> {
        let graph = crate::graph_get::default_graph_path();
        let mut stamps = crate::attention_arm::page_stamps(cwd);
        if let Some(probes) = crate::question_probe::cache_path_for(home) {
            stamps.push(crate::attention_arm::file_stamp(&probes));
        }
        let queued = crate::numbers::mint::queued_questions(&crate::backlog::database_path(&graph));
        stamps.extend(queued.iter().map(|waiting| format!("q:{}", waiting.seq)));
        Some(Self {
            stamps,
            decisions: crate::backlog::decisions::content_stamp(&graph).ok()?,
            journals: crate::attention_arm::journal_seqs(fno_dir, cwd)?,
        })
    }

    /// Whether an answer read at this mark still stands at `now`. Most events
    /// are not about a question, so a journal that grew counts only when a new
    /// row is of a type the answer reads.
    fn stands_at(&self, now: &Self) -> bool {
        let types = [crate::needs::ITEMS_TYPES, &["attention_delivery"]].concat();
        let quiet = |(held, live): (&(PathBuf, Option<i64>), &(PathBuf, Option<i64>))| {
            held == live
                || match (held, live) {
                    ((a, Some(old)), (b, Some(new))) if a == b && new > old => {
                        crate::event_store::store_tail_rows(a, *old, &types)
                            .is_ok_and(|rows| rows.is_empty())
                    }
                    _ => false,
                }
        };
        self.stamps == now.stamps
            && self.decisions == now.decisions
            && self.journals.len() == now.journals.len()
            && self.journals.iter().zip(&now.journals).all(quiet)
    }
}

struct Entry {
    at: Instant,
    mark: Mark,
    read: ItemsRead,
}

#[derive(Debug, Clone, Copy)]
struct InFlight;

pub(crate) struct NeedsCache {
    entries: Mutex<HashMap<PathBuf, Arc<Entry>>>,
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
        compute: impl FnOnce() -> ItemsRead,
    ) -> Result<(ItemsRead, u64), InFlight> {
        let fno_dir = home
            .root()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".fno"));
        let mark = Mark::take(home, &fno_dir, cwd);
        if let Some(held) = mark.as_ref().and_then(|mark| self.fresh(cwd, mark)) {
            return Ok((held.read.clone(), held.at.elapsed().as_secs()));
        }
        let _guard: MutexGuard<'_, ()> = self.compute.try_lock().map_err(|_| InFlight)?;
        let read = compute();
        if let Some(mark) = mark.filter(|_| read.unreadable().is_none()) {
            let entry = Entry {
                at: Instant::now(),
                mark,
                read: read.clone(),
            };
            self.entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(cwd.to_path_buf(), Arc::new(entry));
        }
        Ok((read, 0))
    }

    /// The held answer when nothing that makes, answers or removes a row has
    /// changed since. The backlog changes every few seconds, so only the nodes
    /// the rows name are read again.
    fn fresh(&self, cwd: &Path, mark: &Mark) -> Option<Arc<Entry>> {
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(cwd)
            .cloned()?;
        let now = u64::try_from(crate::claims::now_ms() / 1000).unwrap_or(0);
        let stands = entry.at.elapsed() < ITEMS_CACHE_TTL
            && entry.read.answered.iter().all(|row| now < row.until)
            && entry.mark.stands_at(mark)
            && crate::question_sweep::statuses_among(cwd, &entry.read.nodes)
                .same_rungs(&entry.read.rungs);
        stands.then_some(entry)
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
            crate::gc_sweep::graph_snapshot::advisory(|| crate::needs::read_items(home, cwd))
        }) {
            Ok((read, cached_s)) => {
                let error = read.unreadable();
                Response::ok(
                    req.id,
                    json!({"answer": read.payload(home), "error": error, "cached_s": cached_s}),
                )
            }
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

#[cfg(test)]
#[path = "needs_rpc_tests.rs"]
mod tests;
