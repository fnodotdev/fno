//! The one-shot store lane: `--store-exec` serves ONE store request on
//! stdin/stdout and exits. A client that must not leave a resident process
//! behind still gets the full dispatch: a keeper's memory grows with the
//! requests it serves (measured 2026-09-17 at ~3.6 GB/hour with the graph
//! resident), so the leak-proof shape is one process per request. Callers
//! build this argv; humans never type it.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::graph_keeper::{err_reply, handle_parsed, parse_request, StoreState, MAX_FRAME_BYTES};
use crate::keeper_wire::{ErrorKind, KeeperMethod, KeeperReply, KeeperRequest};

/// Parsed `--store-exec` lane argv: `--store-exec --graph <path>
/// [--canonical] [--events <path>] [--lock-timeout-secs N]`. No socket and
/// no session: the lane serves one request on stdin/stdout and exits.
#[derive(Debug)]
pub struct ExecConfig {
    pub graph: PathBuf,
    pub canonical: bool,
    pub lock_timeout: Duration,
    pub events: Option<PathBuf>,
}

pub fn parse_store_exec_args(args: &[String]) -> Result<ExecConfig, String> {
    let mut graph: Option<String> = None;
    let mut canonical = false;
    let mut lock_timeout = crate::graph_store::DEFAULT_LOCK_TIMEOUT;
    let mut events = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--store-exec" => {}
            "--graph" => graph = Some(it.next().ok_or("--graph needs a value")?.clone()),
            "--canonical" => canonical = true,
            "--lock-timeout-secs" => {
                let v: u64 = it
                    .next()
                    .ok_or("--lock-timeout-secs needs a value")?
                    .parse()
                    .map_err(|_| "--lock-timeout-secs needs a number")?;
                lock_timeout = Duration::from_secs(v);
            }
            "--events" => events = Some(PathBuf::from(it.next().ok_or("--events needs a value")?)),
            other => return Err(format!("unknown arg: {other}")),
        }
    }
    Ok(ExecConfig {
        graph: PathBuf::from(graph.ok_or("missing --graph")?),
        canonical,
        lock_timeout,
        events,
    })
}

/// The shared `StoreState` constructor: the resident `run()` and the
/// one-shot `run_exec()` build the same state, so an answer cannot depend on
/// which lane served it.
pub(crate) fn fresh_store_state(
    graph: PathBuf,
    canonical: bool,
    lock_timeout: Duration,
    events: Option<PathBuf>,
    sock_ino: Option<(u64, u64)>,
    startup_fp: Option<crate::drift::ExeFingerprint>,
) -> StoreState {
    StoreState {
        graph,
        canonical,
        lock_timeout,
        gate: std::sync::RwLock::new(()),
        inflight: std::sync::RwLock::new(()),
        cache: std::sync::RwLock::new(None),
        fill: std::sync::Mutex::new(()),
        file_opens: std::sync::atomic::AtomicU64::new(0),
        write_ledger: std::sync::Mutex::new(std::collections::VecDeque::new()),
        gate_metrics: std::sync::Mutex::new(crate::graph_keeper::GateMetrics::new()),
        last_write: std::sync::Mutex::new(None),
        render_in_flight: std::sync::atomic::AtomicBool::new(false),
        render_failures: std::sync::atomic::AtomicU32::new(0),
        last_render_attempt: std::sync::Mutex::new(None),
        events,
        sock_ino,
        startup_fp,
    }
}

/// Store keeper processes holding `graph`, from the process table:
/// `(pid, rss_kb)` per hit. The comma form of the ps arguments is load-bearing
/// (macOS rejects the space form with silently empty output); a scan that
/// names no keeper is the caller's legality decision to make, never this
/// walk's.
pub(crate) fn keeper_processes_on(graph: &std::path::Path) -> Vec<(i32, i64)> {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-Ao", "pid=,rss=,args="])
        .output_bounded(LOCAL_SECS)
    else {
        return Vec::new();
    };
    let target: PathBuf = graph.canonicalize().unwrap_or_else(|_| graph.to_path_buf());
    let mut hits = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut fields = line.trim_start().splitn(3, char::is_whitespace);
        let (Some(pid), Some(rss), Some(args)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !args.split_whitespace().any(|a| a == "--store-keeper") {
            continue;
        }
        let argv: Vec<&str> = args.split_whitespace().collect();
        let mut held = false;
        let mut it = argv.iter();
        while let Some(a) = it.next() {
            if *a == "--graph" {
                held = match it.next() {
                    Some(p) => {
                        let candidate = std::path::PathBuf::from(*p);
                        candidate.canonicalize().unwrap_or_else(|_| candidate) == target
                    }
                    None => false,
                };
                break;
            }
        }
        if !held {
            continue;
        }
        if let (Ok(pid), Ok(rss)) = (pid.parse::<i32>(), rss.parse::<i64>()) {
            hits.push((pid, rss));
        }
    }
    hits
}

/// The `keeper_scan` store op: every resident keeper holding this store's
/// graph, with pid and RSS. The doctor's status command reads it through the
/// same exec transport and decides legality from the backend it already has.
pub(crate) fn handle_keeper_scan(
    state: &StoreState,
) -> Result<Value, crate::graph_store::StoreError> {
    let keepers: Vec<Value> = keeper_processes_on(&state.graph)
        .into_iter()
        .map(|(pid, rss_kb)| json!({"pid": pid, "rss_kb": rss_kb}))
        .collect();
    Ok(json!({"keepers": keepers}))
}

/// The lane's one request parse, under the frame cap. The refusal is the
/// reply to send.
fn parse_exec_payload(payload: &[u8]) -> Result<KeeperRequest, KeeperReply> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(err_reply(
            0,
            ErrorKind::MalformedFrame,
            format!("request of {} bytes exceeds the cap", payload.len()),
        ));
    }
    parse_request(payload)
}

/// The serving half of the lane, split from stdin/stdout so it stays
/// testable without a process; the in-process callers build a
/// [`KeeperRequest`] and call it directly. No render pass here,
/// deliberately: the write path renders nothing after a landed publish -
/// the keeper's settled trigger and the daemon's board_render arm own the
/// views, so an exec render would run the pass twice for every CLI write -
/// and a synchronous `fno backlog render-views` inside the child re-enters
/// the store client, which wedges under the test sandbox. The resident
/// trigger's remaining job (native mux writes rendering the views) rides
/// with the resident keeper itself.
pub(crate) fn exec_request(cfg: &ExecConfig, req: &KeeperRequest) -> KeeperReply {
    if let Some(reply) = fno_home_write_fence(req, &cfg.graph) {
        return reply;
    }
    let state = fresh_store_state(
        cfg.graph.clone(),
        cfg.canonical,
        cfg.lock_timeout,
        cfg.events.clone(),
        None,
        None,
    );
    handle_parsed(&state, req)
}

/// The FNO_HOME write fence. FNO_HOME relocates fno's sidecars; it never
/// moves the backlog (config `state_dir` does), so a write aimed at the
/// HOME-default store while FNO_HOME points elsewhere is the sandbox leak
/// this lane refuses. Reads stay allowed, a graph inside FNO_HOME is
/// unambiguous sandbox intent, and explicit graph paths (repo tests,
/// FNO_CONFIG state_dir targets) are deliberate and never refused.
fn fno_home_write_fence(req: &KeeperRequest, graph: &Path) -> Option<KeeperReply> {
    if !req.method.is_write() {
        return None;
    }
    fno_home_escape(graph, std::env::var_os("FNO_HOME"))
        .map(|message| err_reply(req.id, ErrorKind::Invalid, message))
}

/// True when `dir` is `root` or beneath it, in raw or canonical form on both
/// sides (macOS /var vs /private/tmp), the compare `fence_declared_root` uses.
fn under_root(dir: &Path, root: &Path) -> bool {
    let dir_forms = [
        std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()),
        dir.to_path_buf(),
    ];
    let root_forms = [
        std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
        root.to_path_buf(),
    ];
    dir_forms
        .iter()
        .any(|d| root_forms.iter().any(|r| d.starts_with(r)))
}

/// The escape verdict: Some carries the one-line refusal naming FNO_CONFIG as
/// the sandbox lever. None means no fence fires: FNO_HOME unset or empty, the
/// graph's parent under FNO_HOME, HOME absent, or the graph anywhere but the
/// HOME-default store.
fn fno_home_escape(graph: &Path, fno_home: Option<OsString>) -> Option<String> {
    let home = fno_home?;
    if home.is_empty() {
        return None;
    }
    let parent = graph.parent()?;
    if under_root(parent, &PathBuf::from(&home)) {
        return None;
    }
    let user_home = std::env::var_os("HOME")?;
    if user_home.is_empty() {
        return None;
    }
    // The default store root a config-less process resolves (paths.py's
    // state_dir fallback); the leak lands exactly here.
    let default_root = PathBuf::from(&user_home).join(".fno");
    if !under_root(parent, &default_root) {
        return None;
    }
    Some(format!(
        "refused a graph write: FNO_HOME={} is set, but this write targets the default \
         store at {}, outside it. FNO_HOME does not move the backlog; config state_dir \
         does. To sandbox the backlog, set FNO_CONFIG to a config.toml that holds \
         state_dir = \"<dir>\" (docs/path-config.md, \"Sandbox a shell reproduction\"). \
         To write the live graph, unset FNO_HOME.",
        home.to_string_lossy(),
        graph.display()
    ))
}

/// The board read's whole reply envelope as text, with its row count. The
/// lane serves this one read without building the reply as values, which cost
/// several times the reply's own size. `None` for every other request, and for
/// a read that failed: the ordinary dispatch then names the refusal.
fn board_reply_text(cfg: &ExecConfig, req: &KeeperRequest) -> Option<(Vec<u8>, usize)> {
    if req.method != KeeperMethod::Api || fno_home_write_fence(req, &cfg.graph).is_some() {
        return None;
    }
    let read = crate::backlog::board_rows::BoardRows::of(&req.params)?;
    let mut text = format!("{{\"id\":{},\"ok\":true,\"result\":", req.id).into_bytes();
    let rows = read
        .write_result(&cfg.graph, crate::claims::now_ms(), &mut text)
        .ok()?;
    text.push(b'}');
    Some((text, rows))
}

/// Opt-in request log for sizing a shared store. With this env var set to a
/// file path, each request appends one JSON line; unset, the lane pays nothing.
pub const REQUEST_LOG_ENV: &str = "FNO_STORE_EXEC_LOG";

/// The rows a reply carries: the result's `entries` array when it has one (so
/// a by-id read never counts its `missing` tokens), else the sum of its
/// top-level arrays.
fn reply_rows(reply: &KeeperReply) -> usize {
    match &reply.outcome {
        Ok(Value::Array(a)) => a.len(),
        Ok(Value::Object(o)) => match o.get("entries").and_then(Value::as_array) {
            Some(entries) => entries.len(),
            None => o.values().filter_map(Value::as_array).map(Vec::len).sum(),
        },
        _ => 0,
    }
}

/// One request log row: the method (with the op name for `op`/`api`), read or
/// write, outcome, rows in the reply, reply bytes, and serve time.
fn request_log_row(
    req: Option<&KeeperRequest>,
    ok: bool,
    rows: usize,
    reply_bytes: usize,
    wall: Duration,
) -> Value {
    let method = req.map(|r| &r.method);
    let op = req
        .and_then(|r| r.params.get("name").or_else(|| r.params.get("op")))
        .and_then(Value::as_str);
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let write = method.is_some_and(KeeperMethod::is_write)
        && !(method == Some(&KeeperMethod::Api)
            && op.is_some_and(crate::graph_keeper::api_is_read_op));
    json!({
        "ts_ms": ts_ms,
        "method": method.map_or("", KeeperMethod::as_str),
        "op": op,
        "kind": if write { "write" } else { "read" },
        "ok": ok,
        "rows": rows,
        "reply_bytes": reply_bytes,
        "wall_us": wall.as_micros().min(u64::MAX as u128) as u64,
    })
}

/// Append one row as a single write. A failed append is dropped: the log
/// measures the lane and must never fail a request.
fn append_request_log(path: &Path, row: &Value) {
    use std::io::Write as _;
    let line = format!("{row}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// `--store-exec` lifecycle: read ONE request JSON (the same
/// `{"id","method","params"}` envelope the framed clients send) from stdin,
/// serve it through `handle_request` on a fresh state, print the reply
/// envelope on stdout, exit. Exit 0 on an ok reply, 1 otherwise; the reply
/// is the completion record, so a lost reply means the process died - the
/// same terminal state the socket path's `write_status` resolution reaches.
pub fn run_exec(cfg: ExecConfig) -> Result<(), String> {
    use std::io::{Read as _, Write as _};

    let mut payload = Vec::new();
    std::io::stdin()
        .read_to_end(&mut payload)
        .map_err(|e| format!("cannot read request from stdin: {e}"))?;
    let started = std::time::Instant::now();
    let req = parse_exec_payload(&payload);
    let board = req
        .as_ref()
        .ok()
        .and_then(|req| board_reply_text(&cfg, req));
    let (ok, rows, mut text) = match board {
        Some((text, rows)) => (true, rows, text),
        None => {
            let reply = match &req {
                Ok(req) => exec_request(&cfg, req),
                Err(refusal) => refusal.clone(),
            };
            let text = crate::graph_keeper::reply_bytes(&reply);
            (reply.is_ok(), reply_rows(&reply), text)
        }
    };
    if let Some(log) = std::env::var_os(REQUEST_LOG_ENV).filter(|v| !v.is_empty()) {
        let row = request_log_row(req.as_ref().ok(), ok, rows, text.len(), started.elapsed());
        append_request_log(Path::new(&log), &row);
    }
    text.push(b'\n');
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&text)
        .and_then(|()| stdout.flush())
        .map_err(|e| format!("cannot write the reply to stdout: {e}"))?;
    if ok {
        Ok(())
    } else {
        Err("store request failed (see reply on stdout)".into())
    }
}
