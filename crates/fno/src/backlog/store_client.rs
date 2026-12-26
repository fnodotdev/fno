//! The mux's native path onto the ported graph store. The reorder
//! commands used to shell the `fno` porcelain server-side; the store is ported
//! now, so the server speaks the store keeper's framed protocol directly:
//! `u8 tag | u32 LE length | payload`, the pane keeper's shape (mirrored in
//! `pty.rs`), with the protocol version riding Identify.
//!
//! The socket is resolved exactly as the Python client
//! (`cli/src/fno/graph/store.py store_socket_for`) resolves it - a
//! `<graph>.store.sock` sibling, or a hashed short name under the platform
//! temp dir when the sibling would overrun the unix-socket address limit -
//! and a missing keeper is never spawned: the request rides the one-shot
//! `--store-exec` lane instead, because a resident keeper's memory grows
//! with the requests it serves. A refused store is a REFUSAL,
//! never an empty answer: the commands surface the failure as the card's
//! notice line.

use crate::keeper_wire::{ErrorKind, KeeperError, KeeperRequest};
use crate::keeper_wire::{TAG_REQUEST, TAG_RESPONSE};
#[cfg(feature = "app")]
use crate::node_row::KanbanColumn;
use crate::node_row::{NodeRow, Rows, Status};
use crate::pid::Pid;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Why a store request failed. `Display` prints the line a caller shows as
/// the card's notice, so a caller that only reports the failure keeps its
/// text through `String::from`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreClientError {
    /// No lane reached the store: the socket refused for a reason other
    /// than absence, or the one-shot worker could not be found or spawned.
    Unreachable(String),
    /// A read or write on an open lane failed.
    Io(String),
    /// The reply broke the protocol: a bad frame, bad JSON, or a missing
    /// field the request promises.
    Protocol(String),
    /// The keeper answered and refused, with its own kind and message.
    Refused { kind: ErrorKind, message: String },
    /// The store holds no node the request names.
    Missing(String),
    /// The one-shot worker ran past its deadline. A write may have landed.
    TimedOut { secs: u64 },
}

impl std::fmt::Display for StoreClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(m)
            | Self::Io(m)
            | Self::Protocol(m)
            | Self::Refused { message: m, .. }
            | Self::Missing(m) => f.write_str(m),
            Self::TimedOut { secs } => write!(
                f,
                "store-exec timed out after {secs}s; a write may not be confirmed, read before retrying"
            ),
        }
    }
}

impl std::error::Error for StoreClientError {}

impl From<StoreClientError> for String {
    fn from(e: StoreClientError) -> String {
        e.to_string()
    }
}

type Reply<T = Value> = Result<T, StoreClientError>;

/// Why a socket connect failed. Absence and a dead listener are positive
/// proof the keeper is gone, so the request takes the exec lane.
enum ConnectError {
    Absent,
    NoListener,
    Other(String),
}

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const SOCK_PATH_LIMIT: usize = 96;

/// The store keeper socket for a graph file. Mirrors the Python client's
/// `store_socket_for` (the Python side is the path authority - it passes
/// `--sock`): a sibling socket, or a uid-keyed hashed name under the
/// platform temp dir when the sibling path would overrun the sun_path limit.
pub fn store_socket_for(graph: &Path) -> PathBuf {
    let dir = graph.parent().unwrap_or_else(|| Path::new("."));
    let name = graph
        .file_name()
        .map(|n| format!("{}.store.sock", n.to_string_lossy()))
        .unwrap_or_else(|| "graph.store.sock".to_string());
    let sibling = dir.join(&name);
    if sibling.to_string_lossy().len() <= SOCK_PATH_LIMIT {
        return sibling;
    }
    use sha2::Digest as _;
    let absolute = graph
        .canonicalize()
        .unwrap_or_else(|_| absolute_lexical(graph));
    let digest = sha2::Sha256::digest(absolute.to_string_lossy().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    // SAFETY: getuid reads a per-process kernel value; it cannot fail or race.
    let uid = unsafe { libc::getuid() };
    std::env::temp_dir()
        .join(format!("fno-store-{uid}"))
        .join(format!("{}.sock", &hex[..16]))
}

/// The absolute spelling a nonexistent path hashes to, matching the Python
/// client's non-strict `resolve()`: symlinks in the existing directory
/// prefix are followed, the missing tail is joined on lexically. A spelling
/// divergence here would make this client miss a keeper the Python client
/// spawned for the same graph and spawn a second one.
fn absolute_lexical(graph: &Path) -> PathBuf {
    let abs = if graph.is_absolute() {
        graph.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(graph)
    };
    if let Some(parent) = abs.parent() {
        if let Ok(resolved_parent) = parent.canonicalize() {
            if let Some(name) = abs.file_name() {
                return resolved_parent.join(name);
            }
        }
    }
    abs
}

/// The refusal every worker door shares: the lane resolves nowhere, so the
/// command cannot answer. `FNO_AGENT_WORKER` still names the image directly.
pub(crate) const WORKER_LANE_REFUSAL: &str = "the worker lane is unavailable: no fno image found \
     (set FNO_AGENT_WORKER, or install fno)";

/// The worker lane the doors exec: the fno image with the nested
/// `agent internal runtime worker` argv. None when the shared resolver
/// finds nothing.
pub(crate) fn worker_lane() -> Option<fno_proto::lane::LaneLaunch> {
    fno_proto::lane::runtime_lane(fno_proto::lane::Lane::Worker)
}

fn connect(sock: &Path) -> Result<UnixStream, ConnectError> {
    // A signal-interrupted connect is retryable; reporting it would read the
    // live socket as unreachable for reasons the deadline exists to absorb.
    for _ in 0..4 {
        match UnixStream::connect(sock) {
            Ok(s) => return Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ConnectError::Absent),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                return Err(ConnectError::NoListener)
            }
            Err(e) => return Err(ConnectError::Other(format!("unreachable: {e}"))),
        }
    }
    Err(ConnectError::Other(
        "unreachable: connect kept getting interrupted".into(),
    ))
}

/// The keeper's reply envelope: `result` on `ok`, the refusal otherwise. The
/// result parses straight into the caller's type; a whole-graph reply read as
/// a value tree first costs several times its own size.
/// Bytes that are not JSON are a protocol fault, prefixed `not_json`; JSON
/// that does not read as an envelope, or a refusal with no message, still
/// reads as a refusal.
fn open_reply<T: DeserializeOwned + Default>(body: &[u8], not_json: &str) -> Reply<T> {
    #[derive(Deserialize)]
    struct Envelope<T> {
        #[serde(default)]
        ok: Value,
        result: Option<T>,
        #[serde(default)]
        error: Value,
    }
    let error = match serde_json::from_slice::<Envelope<T>>(body) {
        Ok(reply) if reply.ok == Value::Bool(true) => return Ok(reply.result.unwrap_or_default()),
        Ok(reply) => KeeperError::deserialize(reply.error).unwrap_or_default(),
        Err(e) if e.is_data() => KeeperError::default(),
        Err(e) => return Err(StoreClientError::Protocol(format!("{not_json}{e}"))),
    };
    Err(StoreClientError::Refused {
        kind: error.kind,
        message: if error.message.is_empty() {
            "store refused".to_string()
        } else {
            error.message
        },
    })
}

fn request_bytes(method: &str, params: Value) -> Result<Vec<u8>, StoreClientError> {
    serde_json::to_vec(&KeeperRequest::new(1, method, params))
        .map_err(|e| StoreClientError::Protocol(e.to_string()))
}

fn round_trip<T: DeserializeOwned + Default>(
    stream: &mut UnixStream,
    method: &str,
    params: Value,
) -> Reply<T> {
    let io = |e: std::io::Error| StoreClientError::Io(e.to_string());
    let payload = request_bytes(method, params)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(StoreClientError::Protocol(format!(
            "request frame of {} bytes exceeds the cap",
            payload.len()
        )));
    }
    let mut frame = Vec::with_capacity(5 + payload.len());
    frame.push(TAG_REQUEST);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .and_then(|_| stream.set_write_timeout(Some(Duration::from_secs(30))))
        .map_err(io)?;
    stream.write_all(&frame).map_err(io)?;
    // The read below surfaces a broken stream; a flush failure adds nothing.
    stream.flush().ok();

    let mut header = [0u8; 5];
    read_exact(stream, &mut header)?;
    if header[0] != TAG_RESPONSE {
        return Err(StoreClientError::Protocol(format!(
            "unexpected frame tag {} from keeper",
            header[0]
        )));
    }
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(StoreClientError::Protocol(format!(
            "oversized reply frame ({len} bytes)"
        )));
    }
    let mut body = vec![0u8; len];
    read_exact(stream, &mut body)?;
    open_reply(&body, "")
}

fn read_exact(stream: &mut UnixStream, buf: &mut [u8]) -> Result<(), StoreClientError> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(StoreClientError::Io(
                    "keeper closed the connection mid-frame".into(),
                ))
            }
            Ok(n) => filled += n,
            // A stray signal (another test's orphan reaper, a harness
            // delivery) interrupts the blocked read; std's own read_exact
            // retries EINTR, and so must this loop, or the gather reports a
            // bare "Interrupted system call" instead of riding its deadline.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(StoreClientError::Io(e.to_string())),
        }
    }
    Ok(())
}

/// The store-exec deadline: the Python client's `_EXEC_TIMEOUT_S`
/// (cli/src/fno/graph/store.py). The two legs agree at 60s so a caller
/// cannot observe one lane hanging past the other's bound.
const EXEC_DEADLINE: Duration = Duration::from_secs(60);

/// One request through the `--store-exec` one-shot lane. The child serves it
/// through the keeper's own dispatch and exits, so a store with no resident
/// keeper never grows one (a keeper's memory grows with requests
/// served, ~3.6 GB/hour on the operator machine). Writer safety keeps the
/// bounded file flock the publish takes, which is cross-process; the
/// optimistic version/digest transaction is unchanged. The child reads
/// stdin to EOF before replying, so write-then-read cannot deadlock. The
/// answer is the reply envelope's bytes, for [`open_reply`].
fn exec_call(graph: &Path, method: &str, params: Value) -> Reply<Vec<u8>> {
    exec_call_within(graph, method, params, EXEC_DEADLINE)
}

/// [`exec_call`] with the deadline as a parameter, so a test can pass a
/// short one. `wait_with_output` is not enough: under load a contended graph
/// kept children alive past every caller bound, so this polls `try_wait`
/// and kills past the deadline. Stdout is drained on a helper thread: a
/// reply bigger than the pipe buffer would otherwise wedge the poll against
/// a child blocked on write.
fn exec_call_within(
    graph: &Path,
    method: &str,
    params: Value,
    deadline: Duration,
) -> Reply<Vec<u8>> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::process::CommandExt;
    use StoreClientError::{Io, Protocol, Unreachable};

    let launch = worker_lane().ok_or_else(|| Unreachable(WORKER_LANE_REFUSAL.to_string()))?;
    let request = request_bytes(method, params)?;
    let mut child = std::process::Command::new(&launch.image)
        .args(launch.lane_argv)
        .args([
            "--store-exec",
            "--graph",
            graph.to_str().unwrap_or_default(),
        ])
        // Own process group: the deadline kill takes the worker's
        // descendants with it, or a grandchild holding the stdout pipe
        // keeps the drain joined past the caller's bound.
        .process_group(0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| {
            // The terminal-on-set pin defers a stale path's miss to this
            // exec (the pre-fold resolver refused earlier, naming the
            // repair), so the receipt carries the override seam itself.
            Unreachable(format!(
                "cannot spawn the worker lane image ({}): {e} (set \
                 FNO_AGENT_WORKER_BIN or FNO_AGENT_WORKER, or install fno)",
                launch.image.display()
            ))
        })?;
    child
        .stdin
        .take()
        .ok_or_else(|| Io("cannot open the store-exec stdin".into()))?
        .write_all(&request)
        .map_err(|e| {
            // The child died mid-write: reap it, or a long-lived mux server
            // accumulates one zombie per failed send.
            let _ = child.kill();
            let _ = child.wait();
            Io(format!("cannot send the store request: {e}"))
        })?;
    // stdin dropped here: the child sees EOF and answers.
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Io("cannot open the store-exec stdout".into()))?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout
            .read_to_end(&mut buf)
            .map(|_| buf)
            .map_err(|e| e.to_string())
    });
    let expires = std::time::Instant::now() + deadline;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= expires {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(Io(format!("store-exec failed: {e}")));
            }
        }
    };
    let Some(status) = status else {
        // Deadline fired: take down the whole group and reap, or a
        // long-lived mux server accumulates one zombie per timed-out read.
        // process_group(0) made the child a group leader, so its pid is
        // the pgid; the typed killpg signals that group.
        Pid::kill_child_group(&child);
        let _ = child.wait();
        let _ = reader.join();
        return Err(StoreClientError::TimedOut {
            secs: deadline.as_secs(),
        });
    };
    let buf = reader
        .join()
        .map_err(|_| Io("store-exec reader thread panicked".into()))?
        .map_err(|e| Io(format!("store-exec failed: {e}")))?;
    if buf.is_empty() {
        return Err(Protocol(format!(
            "store-exec exited with code {} and no reply",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(buf)
}

/// The prefix on an exec reply that does not parse.
const EXEC_NOT_JSON: &str = "store-exec reply is not JSON: ";

/// One store request against `graph`: a live keeper's socket is preferred;
/// when the socket is positively dead, the request rides the one-shot exec
/// lane and no resident keeper is spawned. A caller whose error type is
/// `String` converts with `?` or `.map_err(String::from)`; the text is the
/// same as before the typed error.
pub fn call(graph: &Path, method: &str, params: Value) -> Reply {
    call_as(graph, method, params)
}

/// [`call`] with the result read as `T`.
fn call_as<T: DeserializeOwned + Default>(graph: &Path, method: &str, params: Value) -> Reply<T> {
    match connect(&store_socket_for(graph)) {
        Ok(mut stream) => round_trip(&mut stream, method, params),
        Err(ConnectError::Absent | ConnectError::NoListener) => {
            exec_call_cached(graph, method, params)
        }
        Err(ConnectError::Other(e)) => Err(StoreClientError::Unreachable(e)),
    }
}

/// [`exec_call`] behind the version-keyed reply cache. The slot's version is
/// read before the child runs, so a reply is never filed under a version
/// newer than the rows it holds; a write that lands mid-read only makes the
/// entry miss on the next call.
fn exec_call_cached<T: DeserializeOwned + Default>(
    graph: &Path,
    method: &str,
    params: Value,
) -> Reply<T> {
    let slot = reply_cache::Slot::open(graph, method, &params);
    let hit = slot.as_ref().and_then(|s| s.load(reply_cache::now_ms()));
    if let Some(reply) = hit.and_then(|body| open_reply(&body, "").ok()) {
        return Ok(reply);
    }
    let body = exec_call(graph, method, params)?;
    let reply = open_reply(&body, EXEC_NOT_JSON)?;
    if let Some(slot) = slot {
        slot.store(&body, reply_cache::now_ms());
    }
    Ok(reply)
}

/// A reply cache for the one-shot lane: a read whose answer is a function of
/// the stored rows is filed on disk under the store's write counter, so the
/// next process asks sqlite for the counter in-process and skips the child
/// spawn when it still matches. No resident process holds it. The age cap
/// bounds what the counter cannot see (the board facts read the clock).
mod reply_cache {
    use super::*;

    const TTL_MS: u64 = 30_000;

    pub(super) fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    fn cacheable(method: &str, params: &Value) -> bool {
        method == "api" && matches!(params["op"].as_str(), Some("rows" | "nodes" | "node"))
    }

    #[cfg(feature = "app")]
    pub(super) fn read_version(db: &Path) -> Option<i64> {
        use rusqlite::OptionalExtension as _;
        if !db.exists() {
            return None;
        }
        let connection = crate::store_conn::open_read(db).ok()?;
        connection
            .query_row(
                "SELECT value FROM graph_meta WHERE key = 'api_version'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()??
            .parse()
            .ok()
    }

    /// The contract build links no sqlite: it never caches.
    #[cfg(not(feature = "app"))]
    pub(super) fn read_version(_db: &Path) -> Option<i64> {
        None
    }

    /// The first line of an entry: what the reply after it is good for.
    #[derive(Serialize, Deserialize)]
    struct Header {
        version: i64,
        stored_ms: u64,
    }

    pub(super) struct Slot {
        path: PathBuf,
        version: i64,
    }

    impl Slot {
        pub(super) fn open(graph: &Path, method: &str, params: &Value) -> Option<Slot> {
            if !cacheable(method, params) {
                return None;
            }
            let version = read_version(&graph.with_extension("db"))?;
            use sha2::Digest as _;
            let mut hasher = sha2::Sha256::new();
            hasher.update(graph.to_string_lossy().as_bytes());
            hasher.update([0]);
            hasher.update(params.to_string().as_bytes());
            let hex: String = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let dir = graph
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("rows-cache");
            Some(Slot {
                path: dir.join(format!("{}.json", &hex[..32])),
                version,
            })
        }

        /// The filed reply envelope, while its header still holds.
        pub(super) fn load(&self, now: u64) -> Option<Vec<u8>> {
            let mut entry = std::fs::read(&self.path).ok()?;
            let end = entry.iter().position(|b| *b == b'\n')?;
            let header: Header = serde_json::from_slice(entry.get(..end)?).ok()?;
            let fresh = now.saturating_sub(header.stored_ms) < TTL_MS;
            if !fresh || header.version != self.version {
                return None;
            }
            entry.drain(..=end);
            Some(entry)
        }

        /// File a reply envelope as it arrived, behind one header line. Best
        /// effort: a failed write only costs the next call its hit.
        pub(super) fn store(&self, reply: &[u8], now: u64) {
            let Some(dir) = self.path.parent() else {
                return;
            };
            if std::fs::create_dir_all(dir).is_err() {
                return;
            }
            // Bound the directory: entries past the age cap can never hit.
            for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let aged = old
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_millis() as u64 >= TTL_MS);
                if aged {
                    std::fs::remove_file(old.path()).ok();
                }
            }
            let header = Header {
                version: self.version,
                stored_ms: now,
            };
            let Ok(mut head) = serde_json::to_vec(&header) else {
                return;
            };
            head.push(b'\n');
            let tmp = self
                .path
                .with_extension(format!("{}.tmp", std::process::id()));
            let written = std::fs::File::create(&tmp)
                .and_then(|mut file| file.write_all(&head).and_then(|()| file.write_all(reply)))
                .and_then(|()| std::fs::rename(&tmp, &self.path));
            if written.is_err() {
                std::fs::remove_file(&tmp).ok();
            }
        }
    }

    #[cfg(all(test, feature = "app"))]
    pub(super) fn bump(db: &Path, to: i64) {
        let connection = rusqlite::Connection::open(db).unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TABLE IF NOT EXISTS graph_meta(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO graph_meta(key, value) VALUES('api_version', '{to}')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value;"
            ))
            .unwrap();
    }
}

/// A finite, non-huge rank value (render._rank_band's rule): a poisoned
/// non-finite or giant-int peer rank is unranked, so it can never corrupt
/// the --top arithmetic or persist a NaN/inf rank.
#[cfg(feature = "app")]
fn ranked_rank(e: &NodeRow) -> Option<f64> {
    e.rank().filter(|v| v.is_finite() && v.abs() < 1e15)
}

/// `backlog rank <node> --top`, natively: min(ranked peer ranks in the
/// target's (column, project) lane) - 1.0, or 0.0 for an unranked lane.
/// Lanes come from this crate's own `kanban_column` mirror, computed
/// claim-blind: rank never changes a column, and a claimed peer's extra rank
/// only pushes the float slightly lower, never into another lane's band.
///
/// The min is computed from a `begin` snapshot, so the write carries that
/// snapshot's digest as `base_version`: the keeper refuses with a conflict
/// when a concurrent reorder moved the file in between, and this retries the
/// read-compute-write as one provably fresh step instead of floating a card
/// below a rank it never saw.
#[cfg(feature = "app")]
pub fn rank_top(graph: &Path, node_id: &str) -> Result<String, StoreClientError> {
    /// The `begin` snapshot: its digest and its rows.
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Begin {
        version: Value,
        entries: Value,
    }
    const ATTEMPTS: usize = 3;
    for attempt in 0..ATTEMPTS {
        let snap = Begin::deserialize(call(graph, "begin", json!({}))?).unwrap_or_default();
        let version = snap.version.as_str().ok_or_else(|| {
            StoreClientError::Protocol("the store returned no snapshot version".into())
        })?;
        let entries = match snap.entries {
            Value::Array(rows) => crate::node_row::rows_from_values(rows),
            _ => {
                return Err(StoreClientError::Protocol(
                    "the store returned no entries".into(),
                ))
            }
        };
        let target = entries
            .iter()
            .find(|e| e.id() == Some(node_id))
            .ok_or_else(|| StoreClientError::Missing(format!("no node resolves to '{node_id}'")))?;
        let project = target.project.as_deref().unwrap_or_default();
        let lane = backlog_column(target);
        let head = entries
            .iter()
            .filter(|e| e.id() != Some(node_id))
            .filter(|e| {
                backlog_column(e) == lane && e.project.as_deref().unwrap_or_default() == project
            })
            .filter_map(ranked_rank)
            .fold(None, |acc: Option<f64>, v| {
                Some(acc.map_or(v, |a: f64| a.min(v)))
            });
        let new_rank = head.map_or(0.0, |h| h - 1.0);
        let sent = call(
            graph,
            "op",
            json!({
                "name": "update_fields",
                "params": {
                    "node_id": node_id,
                    "fields": {"rank": new_rank}
                },
                "base_version": version,
            }),
        );
        match sent {
            Ok(_reply) => {
                return Ok(format!(
                    "float to top: {node_id} (rank {new_rank})",
                    new_rank = format_rank(new_rank)
                ))
            }
            // A concurrent reorder moved the graph; anything else is a real
            // failure.
            Err(StoreClientError::Refused {
                kind: ErrorKind::Conflict,
                ..
            }) if attempt + 1 < ATTEMPTS => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("the retry loop returns on every branch")
}

#[cfg(feature = "app")]
fn format_rank(v: f64) -> String {
    if v == v.trunc() {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// The kanban column for an entry, claim-blind (see [`rank_top`]).
#[cfg(feature = "app")]
fn backlog_column(e: &NodeRow) -> Option<KanbanColumn> {
    // `kanban_column` needs claim/underway facts the command deliberately does
    // not fetch; false for both is the unclaimed view the float targets.
    crate::backlog_view::kanban_column(e, false, false, None)
}

/// `backlog defer <node> --reason <why>`, natively: the keeper's defer op
/// mirrors the CLI's exact write (locks cleared, deferred_at stamped,
/// deferred_kind classified from the reason).
pub fn defer(graph: &Path, node_id: &str, reason: &str) -> Result<String, StoreClientError> {
    call(
        graph,
        "op",
        json!({
            "name": "defer",
            "params": {"node_id": node_id, "reason": reason}
        }),
    )?;
    Ok(format!("defer: {node_id}"))
}

/// `backlog advance --epic <node> --stop`, natively: clears the epic's
/// `mission_active` and dispatches nothing (LD6).
pub fn end_mission(graph: &Path, node_id: &str) -> Result<String, StoreClientError> {
    call(
        graph,
        "op",
        json!({
            "name": "end_mission",
            "params": {"node_id": node_id}
        }),
    )?;
    Ok(format!("end mission: {node_id}"))
}

// -- typed backlog API calls ------------------------------------------------
//
// Thin clients over the keeper's `api` command (one op per
// fno-agent `backlog::api` function, same name and fields). `rows` hands
// out `NodeRow`, this crate's lenient twin of the fno-agent model, which
// this crate deliberately does not depend on (they ship as separate
// binaries). `node` and `nodes` hand out `NodeRow` too. Each reply is
// read through a small struct whose fields stay JSON, so one off-type
// field never costs the rest.

/// The reply fields the `api` and `ready` ops answer with.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ApiReply {
    node: Value,
    nodes: Rows,
    page_info: Value,
    rows: Rows,
    version: Value,
    ids: Value,
    underway: Value,
    effective_priority: Value,
    board: BoardWire,
    flow: Option<Value>,
}

/// The `board` object a rows reply carries when the caller asked for it.
#[derive(Default, Deserialize)]
#[serde(default)]
struct BoardWire {
    ids: Value,
    underway: Value,
    effective_priority: Value,
}

/// The strings of a JSON array, others dropped.
fn strings(v: &Value) -> impl Iterator<Item = String> + '_ {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_string))
}

/// Pagination info for a typed page of rows.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Page {
    pub has_next_page: bool,
    pub has_previous_page: bool,
    pub end_cursor: Option<String>,
}

/// One page of node rows in store order, plus the cursor to resume at.
#[derive(Debug, Clone)]
pub struct NodeConnection {
    pub nodes: Vec<NodeRow>,
    pub page_info: Page,
}

/// One node by id, or None when the store holds no such row.
pub fn node(graph: &Path, id: &str) -> Result<Option<NodeRow>, StoreClientError> {
    let reply: ApiReply = call_as(graph, "api", json!({ "op": "node", "id": id }))?;
    Ok(match reply.node {
        Value::Object(m) => Some(NodeRow::from(m)),
        _ => None,
    })
}

/// A filtered, ordered, cursor-paged page of node rows.
#[allow(clippy::too_many_arguments)]
pub fn nodes(
    graph: &Path,
    filter: Value,
    first: Option<usize>,
    after: Option<&str>,
    include_archived: bool,
    order_by: Option<&str>,
    fields: Option<&[&str]>,
) -> Result<NodeConnection, StoreClientError> {
    let mut params = json!({ "op": "nodes", "filter": filter });
    if let Some(first) = first {
        params["first"] = json!(first);
    }
    if let Some(after) = after {
        params["after"] = json!(after);
    }
    if include_archived {
        params["include_archived"] = json!(true);
    }
    if let Some(order_by) = order_by {
        params["order_by"] = json!(order_by);
    }
    if let Some(fields) = fields {
        params["fields"] = json!(fields);
    }
    let reply: ApiReply = call_as(graph, "api", params)?;
    let nodes = reply.nodes.0;
    let page_info = match reply.page_info {
        Value::Null => json!({}),
        info => info,
    };
    let page_info: Page = serde_json::from_value(page_info)
        .map_err(|e| StoreClientError::Protocol(format!("bad page_info: {e}")))?;
    Ok(NodeConnection { nodes, page_info })
}

/// The total row fold: every stored row, typed or not, so a fold over the
/// answer is total. A legacy row the model would reject still rides through
/// (the `rows` wire op's contract); the typed `nodes` op would drop it.
pub fn rows(
    graph: &Path,
    filter: Option<Value>,
    fields: Option<&[&str]>,
) -> Result<Vec<NodeRow>, StoreClientError> {
    let mut params = json!({ "op": "rows" });
    if let Some(filter) = filter {
        params["filter"] = filter;
    }
    if let Some(fields) = fields {
        params["fields"] = json!(fields);
    }
    let reply: ApiReply = call_as(graph, "api", params)?;
    Ok(reply.rows.0)
}

/// The store's mutation counter: one bump per write, legacy writers
/// included.
pub fn version(graph: &Path) -> Result<i64, StoreClientError> {
    // The counter is one sqlite row: read it here rather than spawning a
    // child for it. A keeper and this read see the same committed counter.
    if let Some(version) = reply_cache::read_version(&graph.with_extension("db")) {
        return Ok(version);
    }
    let reply: ApiReply = call_as(graph, "api", json!({ "op": "version" }))?;
    reply
        .version
        .as_i64()
        .ok_or_else(|| StoreClientError::Protocol("the store returned no version".into()))
}

/// A crate-local parse of the keeper's board facts reply.
#[derive(Debug, Clone, Default)]
pub struct BoardFacts {
    pub ids: Vec<String>,
    pub underway: HashSet<String>,
    pub effective_priority: HashMap<String, String>,
}

/// The board facts from the three reply fields that carry them, `None` when
/// `ids` is no array (a keeper that predates the board mode).
fn facts_of(ids: &Value, underway: &Value, effective_priority: &Value) -> Option<BoardFacts> {
    if !ids.is_array() {
        return None;
    }
    let effective_priority = effective_priority.as_object().map(|o| {
        o.iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect()
    });
    Some(BoardFacts {
        ids: strings(ids).collect(),
        underway: strings(underway).collect(),
        effective_priority: effective_priority.unwrap_or_default(),
    })
}

/// The keeper's whole-graph order and column facts: the `ready` op in
/// board mode. A reply with no `ids` array names the deploy skew, so a
/// keeper that predates the board mode is an error line, never a silently
/// wrong order.
pub fn board_facts(
    graph: &Path,
    entries: Option<&[NodeRow]>,
    claimed: &[String],
) -> Result<BoardFacts, StoreClientError> {
    let mut params = json!({"board": true, "claimed": claimed});
    if let Some(e) = entries {
        params["entries"] = json!(e);
    }
    let reply: ApiReply = call_as(graph, "ready", params)?;
    facts_of(&reply.ids, &reply.underway, &reply.effective_priority).ok_or_else(|| {
        StoreClientError::Protocol(
            "the store keeper predates the board mode; run fno update".into(),
        )
    })
}

/// Every row plus the board facts over those same rows, in one store call:
/// the keeper loads the graph once instead of once per answer. The call names
/// the keys [`NodeRow`] types, so the store ships no field this crate cannot
/// read by name. The facts are `None` when the keeper predates the
/// `board_claimed` option, and the caller then asks [`board_facts`] the old way.
pub fn rows_with_board(
    graph: &Path,
    claimed: &[String],
) -> Result<(Vec<NodeRow>, Option<BoardFacts>), StoreClientError> {
    let reply: ApiReply = call_as(
        graph,
        "api",
        json!({"op": "rows", "board_claimed": claimed, "fields": NodeRow::KEYS}),
    )?;
    let board = facts_of(
        &reply.board.ids,
        &reply.board.underway,
        &reply.board.effective_priority,
    );
    Ok((reply.rows.0, board))
}

/// What the classifier's flow aggregate reads off a node
/// (`scoreboard::flow` and `scoreboard::classify_node` in fno-agent). A whole
/// row is thirty times this size.
#[derive(Serialize)]
struct FlowNode<'a> {
    id: Option<&'a str>,
    status: Option<&'a Status>,
    created_at: Option<&'a str>,
    completed_at: Option<&'a str>,
    pr_number: Option<u64>,
    merge_status: Option<&'a str>,
    /// Left out when unset: the open-PR count asks whether the key is there.
    #[serde(skip_serializing_if = "Option::is_none")]
    merged_at: Option<&'a str>,
}

impl<'a> From<&'a NodeRow> for FlowNode<'a> {
    fn from(row: &'a NodeRow) -> Self {
        Self {
            id: row.id(),
            status: row.status.as_ref(),
            created_at: row.created_at.as_deref(),
            completed_at: row.completed_at.as_deref(),
            pr_number: row.pr_number,
            merge_status: row.merge_status.as_deref(),
            merged_at: row.merged_at.as_deref(),
        }
    }
}

/// What the flow aggregate reads off a run row, each value as stored.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct FlowRun {
    graph_node_id: Value,
    termination_reason: Value,
    completed: Value,
    pr_number: Value,
}

/// The one delivery classifier's `flow` aggregate over the graph rows and
/// the ledger. A reply whose `flow` is absent or null is a protocol error:
/// a null flow names no aggregate, so it never reads as an empty one.
pub fn flow(
    graph: &Path,
    entries: &[NodeRow],
    ledger: &[Value],
) -> Result<Value, StoreClientError> {
    let nodes: Vec<FlowNode> = entries.iter().map(FlowNode::from).collect();
    let runs: Vec<FlowRun> = ledger
        .iter()
        .filter_map(|run| FlowRun::deserialize(run).ok())
        .collect();
    let reply: ApiReply = call_as(
        graph,
        "scoreboard_classify",
        json!({"entries": nodes, "rows": runs}),
    )?;
    reply
        .flow
        .ok_or_else(|| StoreClientError::Protocol("the store classifier returned no flow".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// A stub lane image: files stdin at `<script>.in`, answers a fixed reply
    /// envelope.
    /// Enough to prove the dead-socket route execs instead of spawning a
    /// resident keeper; the lane's serving half is proven in graph_keeper's
    /// own suite.
    ///
    /// A child /bin/sh writes the bytes, never this process: a write fd held
    /// here is copied into any sibling test thread's fork, and the exec then
    /// fails with ETXTBSY until that child execs.
    fn stub_worker(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::io::Write;
        let script = dir.join(name);
        let mut child = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                r#"cat > "$1.tmp.$$" && chmod 755 "$1.tmp.$$" && mv -f "$1.tmp.$$" "$1""#,
                "sh",
            ])
            .arg(&script)
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("#!/bin/sh\ncat >\"$0.in\"\n{body}\n").as_bytes());
        assert!(
            child.wait().unwrap().success(),
            "could not write {}",
            script.display()
        );
        script
    }

    #[test]
    fn a_dead_socket_routes_through_exec_and_never_spawns() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-store-exec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let graph = dir.join("graph.json");
        std::env::set_var(
            "FNO_AGENT_WORKER",
            stub_worker(
                &dir,
                "worker-ok",
                "printf '{\"ok\":true,\"result\":{\"backend\":\"sqlite\",\"version\":\"v1\"}}\n'",
            ),
        );
        let reply = call(&graph, "export_status", json!({})).unwrap();
        assert_eq!(reply["backend"], json!("sqlite"));
        assert!(
            !dir.join("graph.json.store.sock").exists(),
            "no resident keeper was minted, so no socket exists"
        );
        std::env::remove_var("FNO_AGENT_WORKER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refusal keeps the keeper's kind, so rank_top's retry keys on
    /// `conflict` and survives any rewording of the message.
    #[test]
    fn a_refusal_keeps_the_keeper_kind_and_message() {
        let refusal = |kind: &str, message: &str| {
            let body = json!({"id": 1, "ok": false, "error": {"kind": kind, "message": message}});
            open_reply::<Value>(body.to_string().as_bytes(), "")
        };
        assert_eq!(
            refusal("conflict", "the graph moved under you"),
            Err(StoreClientError::Refused {
                kind: ErrorKind::Conflict,
                message: "the graph moved under you".into()
            })
        );
        let lock = refusal("lock_timeout", "lock busy").unwrap_err();
        assert_eq!(lock.to_string(), "lock busy");
        assert!(matches!(
            lock,
            StoreClientError::Refused {
                kind: ErrorKind::LockTimeout,
                ..
            }
        ));
        assert_eq!(
            open_reply::<Value>(br#"{"ok":false}"#, "")
                .unwrap_err()
                .to_string(),
            "store refused"
        );
        assert!(matches!(
            open_reply::<Value>(b"not json", "x: "),
            Err(StoreClientError::Protocol(m)) if m.starts_with("x: ")
        ));
    }
    /// The classifier gets the fields its flow reads and nothing else: a
    /// whole-graph request carried 46 MB of prose for a 1 KB answer.
    #[test]
    fn the_flow_request_carries_only_what_the_flow_reads() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-flow-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let worker = stub_worker(
            &dir,
            "worker-flow",
            "printf '{\"ok\":true,\"result\":{\"by_node\":{},\"flow\":{\"available\":true}}}\n'",
        );
        std::env::set_var("FNO_AGENT_WORKER", &worker);
        let stamp = "2026-10-01T00:00:00Z";
        let rows = crate::node_row::rows_from_values(vec![
            json!({"id": "x-1", "status": "in_review", "created_at": stamp, "pr_number": 7,
                   "details": "long prose", "unknown_key": 1}),
            json!({"id": "x-2", "status": "done", "merged_at": stamp, "merge_status": "merged"}),
        ]);
        let run = json!({"graph_node_id": "x-1", "termination_reason": "DonePRGreen",
                         "completed": stamp, "pr_number": 7, "cost_usd": 2.5, "model": "m"});
        let answer = flow(&dir.join("graph.json"), &rows, &[run]).unwrap();
        assert_eq!(answer, json!({"available": true}));
        let sent = std::fs::read(dir.join("worker-flow.in")).unwrap();
        let sent: Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(
            sent.pointer("/params"),
            Some(&json!({
                "entries": [
                    {"id": "x-1", "status": "in_review", "created_at": stamp,
                     "completed_at": null, "pr_number": 7, "merge_status": null},
                    {"id": "x-2", "status": "done", "created_at": null, "completed_at": null,
                     "pr_number": null, "merge_status": "merged", "merged_at": stamp},
                ],
                "rows": [{"graph_node_id": "x-1", "termination_reason": "DonePRGreen",
                          "completed": stamp, "pr_number": 7}],
            }))
        );
        std::env::remove_var("FNO_AGENT_WORKER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A matching write counter serves the reply from disk with no child; a
    /// bump, an aged entry, or a write method each go back to the worker.
    #[cfg(feature = "app")]
    #[test]
    fn the_rows_cache_skips_the_child_until_the_counter_moves() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-rows-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let graph = dir.join("graph.json");
        let runs = dir.join("runs");
        reply_cache::bump(&dir.join("graph.db"), 1);
        std::env::set_var(
            "FNO_AGENT_WORKER",
            stub_worker(
                &dir,
                "worker-count",
                &format!(
                    "echo x >> {}\nprintf '{{\"ok\":true,\"result\":{{\"rows\":[]}}}}\n'",
                    runs.display()
                ),
            ),
        );
        let spawned = || std::fs::read_to_string(&runs).map_or(0, |s| s.lines().count());
        let rows = || call(&graph, "api", json!({"op": "rows"})).unwrap();
        assert_eq!(rows(), json!({"rows": []}));
        rows();
        assert_eq!(spawned(), 1, "the second read rode the cache");
        reply_cache::bump(&dir.join("graph.db"), 2);
        rows();
        assert_eq!(
            spawned(),
            2,
            "a write moved the counter, so the read missed"
        );
        call(&graph, "op", json!({"name": "defer"})).unwrap();
        call(&graph, "op", json!({"name": "defer"})).unwrap();
        assert_eq!(spawned(), 4, "writes never ride the cache");
        let slot = reply_cache::Slot::open(&graph, "api", &json!({"op": "rows"})).unwrap();
        assert!(slot.load(reply_cache::now_ms()).is_some());
        assert!(
            slot.load(reply_cache::now_ms() + 31_000).is_none(),
            "an aged entry misses"
        );
        std::env::remove_var("FNO_AGENT_WORKER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The deadline bounds a slow child and never costs a healthy one: a
    /// stub past the deadline dies with a `timed out` error inside the
    /// caller's bound (the process-group kill reaps it), and an instant
    /// reply rides any deadline unchanged.
    #[test]
    fn the_exec_deadline_bounds_slow_children_and_rides_instant_ones() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fno-store-exec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let graph = dir.join("graph.json");
        std::env::set_var(
            "FNO_AGENT_WORKER",
            stub_worker(
                &dir,
                "worker-instant",
                "printf '{\"ok\":true,\"result\":{\"backend\":\"sqlite\",\"version\":\"v1\"}}\n'",
            ),
        );
        let body =
            exec_call_within(&graph, "export_status", json!({}), Duration::from_secs(1)).unwrap();
        let reply: Value = open_reply(&body, "").unwrap();
        assert_eq!(reply["backend"], json!("sqlite"));
        std::env::set_var(
            "FNO_AGENT_WORKER",
            stub_worker(&dir, "worker-slow", "sleep 5\n"),
        );
        let started = std::time::Instant::now();
        let err = exec_call_within(&graph, "export_status", json!({}), Duration::from_secs(1))
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}, the caller's 3s proof bound",
            started.elapsed()
        );
        assert_eq!(err, StoreClientError::TimedOut { secs: 1 }, "{err}");
        std::env::remove_var("FNO_AGENT_WORKER");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
