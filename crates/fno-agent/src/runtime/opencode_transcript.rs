//! The opencode transcript source: the sqlite store opened read-only and
//! rendered as claude-shaped JSONL, so the shared classifier reads it with
//! no new rule. Sessions with a `parent_id` (subagent children) never list.
//!
//! The store is only ever read: `SQLITE_OPEN_READ_ONLY`, no migration, no
//! write of any kind. A store that cannot be opened or queried is a
//! `probe` error naming the store and the sqlite text, never a panic and
//! never a partial guess.

use crate::provenance::{
    claude_shaped_tool_uses, claude_shaped_turns, in_roots, within_window, SessionFile,
    TranscriptSource, Turn,
};
use crate::session_truth::V2AssistantPart;
use rusqlite::{OpenFlags, OptionalExtension};
use serde_json::Value;
use std::path::{Path, PathBuf};

const SESSION_SQL: &str = "SELECT s.id, s.directory, s.time_updated, \
     (SELECT coalesce(sum(length(p.data)), 0) FROM part p WHERE p.session_id = s.id) \
     FROM session s WHERE s.parent_id IS NULL";

/// Parts of one session, message-ordered (m.id breaks time ties and groups
/// the render).
const PART_SQL: &str = "SELECT m.id, m.data, p.data, m.time_created FROM part p \
     JOIN message m ON m.id = p.message_id WHERE p.session_id = ?1 \
     ORDER BY m.time_created, m.id, p.id";

/// The 2.x session list: the row carries its own token rollups, so the size
/// sums the message data lengths.
const V2_SESSION_SQL: &str = "SELECT s.id, s.directory, s.time_updated, \
     (SELECT coalesce(sum(length(m.data)), 0) FROM session_message m WHERE m.session_id = s.id) \
     FROM session_v2 s WHERE s.parent_id IS NULL";

/// The 2.x stream: message rows (`k` 0) then their part rows (`k` 1),
/// durable-seq ordered; a part's `ordinal` is its slot in the message.
const V2_READ_SQL: &str =
    "SELECT 0, m.seq, m.id, m.type, m.data, NULL, NULL, NULL, m.time_created \
     FROM session_message m WHERE m.session_id = ?1 \
     UNION ALL \
     SELECT 1, msg.seq, msg.id, msg.type, msg.data, p.ordinal, p.type, p.data, p.time_created \
     FROM session_part p JOIN session_message msg ON msg.id = p.message_id \
     WHERE p.session_id = ?1 \
     ORDER BY 2, 1, 5";

/// `${XDG_DATA_HOME:-$HOME/.local/share}/opencode`, the directory opencode
/// keeps its per-channel stores in (`opencode.db`, `opencode-<channel>.db`).
fn stores_dir() -> PathBuf {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(".local").join("share"),
            None => PathBuf::from("."),
        });
    data_home.join("opencode")
}

/// Every opencode store on this machine: `$OPENCODE_DB` when set and
/// non-empty, else every file matching `opencode*.db` in the data dir,
/// sorted. The glob covers the per-channel names without spawning opencode.
pub(crate) fn opencode_stores() -> Vec<PathBuf> {
    if let Some(db) = std::env::var_os("OPENCODE_DB").filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(db)];
    }
    let dir = stores_dir();
    let mut out: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("opencode") && n.ends_with(".db"))
        })
        .collect();
    out.sort();
    out
}

pub(crate) fn open_read_only(path: &Path) -> Result<rusqlite::Connection, String> {
    // The plain open first so its error stays the reported failure; the
    // immutable retry covers the clean-exit mint (header stays WAL, the
    // -wal/-shm sidecars gone) this opencode.db family is left in.
    let conn = match rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => conn,
        Err(original) => crate::graph_store::open_read_only_wal_safe(path)
            .ok_or_else(|| format!("{}: {original}", path.display()))?,
    };
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(conn)
}

/// Which store family a connection holds: `Some(true)` is 2.x
/// (`session_v2` present), `Some(false)` is 1.x (`session` present), `None`
/// is neither.
pub(crate) fn store_family(conn: &rusqlite::Connection) -> Option<bool> {
    let v2 = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session_v2'",
            [],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten();
    if v2.is_some() {
        return Some(true);
    }
    let v1 = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session'",
            [],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten();
    if v1.is_some() {
        return Some(false);
    }
    None
}

/// How fresh a session record's `time_updated` must be for the claim witness
/// to answer Live. The codex rollout rung's window (30 minutes): long enough
/// to cover a thinking pause between turns, short enough that a dead session's
/// record goes quiet inside one window.
pub(crate) const OPENCODE_SESSION_FRESH_SECS: u64 = 1800;

/// The newest `time_updated` (unix secs) for `session_id` across every
/// opencode store, read-only, in the family each store declares. `Some` is
/// the row's newest stamp; `None` is every store unreadable or no row for
/// the id, and the rung reads both Unresolved. A store that opens but fails
/// its query skips, so one broken store never blinds the read. The sibling
/// of codex's rollout mtime: the per-session recency stamp the shared
/// server pid cannot be.
pub(crate) fn opencode_session_time_updated(session_id: &str) -> Option<u64> {
    let mut newest: Option<u64> = None;
    for db in &opencode_stores() {
        let Ok(conn) = open_read_only(db) else {
            continue;
        };
        let Some(is_v2) = store_family(&conn) else {
            continue;
        };
        let sql = format!(
            "SELECT max(time_updated) FROM {} WHERE id = ?1",
            if is_v2 { "session_v2" } else { "session" }
        );
        let Ok(ms) = conn
            .query_row(&sql, [session_id], |row| row.get::<_, Option<i64>>(0))
            .optional()
        else {
            continue;
        };
        if let Some(secs) = ms.flatten().filter(|ms| *ms > 0).map(|ms| ms as u64 / 1000) {
            newest = Some(newest.map_or(secs, |n| n.max(secs)));
        }
    }
    newest
}

/// The opencode transcript store: one or more sqlite databases read-only.
/// `dbs` is [`opencode_stores`]' result (tests inject fixture stores);
/// `roots` scopes the fold to the requested projects, `None` reads every
/// project.
pub(crate) struct OpencodeSource {
    pub(crate) dbs: Vec<PathBuf>,
    pub(crate) roots: Option<Vec<PathBuf>>,
}

impl OpencodeSource {
    /// Every declared store must open read-only and answer both queries;
    /// the first failure names the store and the sqlite text. An empty
    /// store list is a miss naming the searched dir.
    pub(crate) fn probe(&self) -> Result<(), String> {
        if self.dbs.is_empty() {
            return Err(format!(
                "no opencode store under {}",
                stores_dir().display()
            ));
        }
        for db in &self.dbs {
            let conn = open_read_only(db)?;
            match store_family(&conn) {
                Some(true) => {
                    conn.prepare(V2_SESSION_SQL)
                        .map_err(|e| format!("{}: {e}", db.display()))?;
                    conn.prepare(V2_READ_SQL)
                        .map_err(|e| format!("{}: {e}", db.display()))?;
                }
                Some(false) => {
                    conn.prepare(SESSION_SQL)
                        .map_err(|e| format!("{}: {e}", db.display()))?;
                    conn.prepare(PART_SQL)
                        .map_err(|e| format!("{}: {e}", db.display()))?;
                }
                None => return Err(format!("{}: no session or session_v2 table", db.display())),
            }
        }
        Ok(())
    }
}

impl TranscriptSource for OpencodeSource {
    fn harness(&self) -> &'static str {
        "opencode"
    }

    fn sessions(&self, days: u64) -> Vec<SessionFile> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut out = Vec::new();
        for db in &self.dbs {
            let Ok(conn) = open_read_only(db) else {
                continue;
            };
            let Some(is_v2) = store_family(&conn) else {
                continue;
            };
            let Ok(mut stmt) = conn.prepare(if is_v2 { V2_SESSION_SQL } else { SESSION_SQL })
            else {
                continue;
            };
            let Ok(rows) = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())
            else {
                continue;
            };
            for row in rows.flatten() {
                let (id, directory, time_updated, size) = row;
                // Both stamps are milliseconds; the window reads seconds.
                let mtime = time_updated.max(0) as u64 / 1000;
                if !within_window(mtime, days, now) {
                    continue;
                }
                if !in_roots(directory.as_deref().map(Path::new), self.roots.as_deref()) {
                    continue;
                }
                out.push(SessionFile {
                    path: PathBuf::from(format!("{}#{id}", db.display())),
                    session_id: id,
                    mtime,
                    size: size.max(0) as u64,
                });
            }
        }
        out.sort_by(|a, b| b.mtime.cmp(&a.mtime));
        out
    }

    /// One session's transcript as claude-shaped JSONL, re-queried from the
    /// store the `path` names (`<db>#<session id>`).
    fn read(&self, file: &SessionFile) -> String {
        let display = file.path.to_string_lossy().into_owned();
        let Some((db, sid)) = display.rsplit_once('#') else {
            return String::new();
        };
        let Ok(conn) = open_read_only(Path::new(db)) else {
            return String::new();
        };
        if store_family(&conn) == Some(true) {
            return read_v2(&conn, sid);
        }
        let Ok(mut stmt) = conn.prepare(PART_SQL) else {
            return String::new();
        };
        let Ok(rows) = stmt
            .query_map([sid], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(|e| e.to_string())
        else {
            return String::new();
        };
        // Parts of one message are contiguous in the ordering above; the
        // message id groups them.
        let mut current: Option<(String, String, Vec<(String, i64)>)> = None;
        let mut out = String::new();
        for row in rows.flatten() {
            let (m_id, m_data, p_data, time_created) = row;
            match &mut current {
                Some((cur_id, _, parts)) if *cur_id == m_id => parts.push((p_data, time_created)),
                _ => {
                    if let Some((_, m_data, parts)) = current.take() {
                        render_message(&mut out, &m_data, &parts);
                    }
                    current = Some((m_id, m_data, vec![(p_data, time_created)]));
                }
            }
        }
        if let Some((_, m_data, parts)) = current.take() {
            render_message(&mut out, &m_data, &parts);
        }
        out
    }

    fn turns(&self, raw: &str) -> Vec<Turn> {
        claude_shaped_turns(raw)
    }

    fn tool_uses(&self, raw: &str) -> usize {
        claude_shaped_tool_uses(raw)
    }
}

/// One message's parts rendered as claude-shaped JSONL lines. A user
/// message's typed text parts join into one user row, its `synthetic: true`
/// text parts become the same row with `isMeta`; each `type: tool` part
/// becomes an assistant row carrying one `tool_use` block. Other shapes
/// render nothing.
fn render_message(out: &mut String, m_data: &str, parts: &[(String, i64)]) {
    let Ok(msg) = serde_json::from_str::<Value>(m_data) else {
        return;
    };
    let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
    let ts = parts.first().map(|p| p.1).unwrap_or(0).max(0);
    if role == "user" {
        let mut typed: Vec<String> = Vec::new();
        let mut synthetic: Vec<String> = Vec::new();
        for (p_data, _) in parts {
            let Ok(part) = serde_json::from_str::<Value>(p_data) else {
                continue;
            };
            if part.get("type").and_then(|v| v.as_str()) != Some("text") {
                continue;
            }
            let Some(text) = part.get("text").and_then(|v| v.as_str()) else {
                continue;
            };
            if part
                .get("synthetic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                synthetic.push(text.to_string());
            } else {
                typed.push(text.to_string());
            }
        }
        if !typed.is_empty() {
            push_user_row(out, ts, &typed.join("\n"));
        }
        for text in synthetic {
            push_row(
                out,
                &serde_json::json!({
                    "type": "user", "isMeta": true, "timestamp": rfc3339_ms(ts),
                    "message": {"role": "user", "content": text},
                }),
            );
        }
    }
    for (p_data, _) in parts {
        let Ok(part) = serde_json::from_str::<Value>(p_data) else {
            continue;
        };
        if part.get("type").and_then(|v| v.as_str()) == Some("tool") {
            push_row(
                out,
                &serde_json::json!({
                    "type": "assistant",
                    "message": {"content": [{"type": "tool_use"}]},
                }),
            );
        }
    }
}

/// The 2.x read: group the stream rows by message and render each group.
fn read_v2(conn: &rusqlite::Connection, sid: &str) -> String {
    let Ok(mut stmt) = conn.prepare(V2_READ_SQL) else {
        return String::new();
    };
    let Ok(rows) = stmt
        .query_map([sid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(8)?,
            ))
        })
        .map_err(|e| e.to_string())
    else {
        return String::new();
    };
    // The ordering keeps a message's rows adjacent: the message row first
    // (ordinal NULL), then its parts by ordinal.
    let mut current: Option<(String, String, String, Vec<(String, String, i64)>)> = None;
    let mut out = String::new();
    for row in rows.flatten() {
        let (_k, mid, mtype, mdata, ordinal, ptype, created) = row;
        match &mut current {
            Some((cur_id, _, _, parts)) if *cur_id == mid => {
                if let (Some(ordinal), Some(ptype)) = (ordinal, ptype) {
                    parts.push((ordinal.to_string(), ptype, created));
                }
            }
            _ => {
                if let Some((_, mtype, mdata, parts)) = current.take() {
                    render_v2_message(&mut out, &mtype, &mdata, parts);
                }
                current = Some((mid, mtype, mdata, vec![]));
            }
        }
    }
    if let Some((_, mtype, mdata, parts)) = current.take() {
        render_v2_message(&mut out, &mtype, &mdata, parts);
    }
    out
}

/// The 2.x message-row fields the renderer reads, typed at the boundary.
#[derive(serde::Deserialize, Default)]
struct V2RenderMsg {
    #[serde(default)]
    time: V2RenderTime,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    content: Vec<Value>,
}

#[derive(serde::Deserialize, Default)]
struct V2RenderTime {
    #[serde(default)]
    created: i64,
}

/// One 2.x message group rendered as claude-shaped JSONL: a user message's
/// text comes from the message row itself, a synthetic message renders the
/// isMeta row, and an assistant message's tool parts render tool_use rows
/// (the same shapes the 1.x renderer emits).
fn render_v2_message(
    out: &mut String,
    mtype: &str,
    mdata: &str,
    parts: Vec<(String, String, i64)>,
) {
    let msg: V2RenderMsg = serde_json::from_str(mdata).unwrap_or_default();
    let ts = msg.time.created;
    if mtype == "user" {
        if let Some(text) = msg.text.as_deref() {
            push_user_row(out, ts, text);
        }
    }
    if mtype == "synthetic" {
        if let Some(text) = msg.text.as_deref() {
            let row = serde_json::json!({
                "type": "user", "isMeta": true, "timestamp": rfc3339_ms(ts),
                "message": {"role": "user", "content": text},
            });
            push_row(out, &row);
        }
    }
    if mtype == "assistant" {
        // Real stores keep the content items inline in the message row;
        // part rows are the alternative shape. Prefer part rows.
        if parts.iter().any(|(_, ptype, _)| ptype == "tool") {
            for (_, ptype, _) in &parts {
                if ptype == "tool" {
                    push_v2_tool_row(out);
                }
            }
        } else {
            for item in &msg.content {
                if let Ok(V2AssistantPart::Tool { .. }) =
                    serde_json::from_value::<V2AssistantPart>(item.clone())
                {
                    push_v2_tool_row(out);
                }
            }
        }
    }
}

/// The coarse assistant tool row the peek window renders per tool item.
fn push_v2_tool_row(out: &mut String) {
    let row = serde_json::json!({
        "type": "assistant",
        "message": {"content": [{"type": "tool_use"}]},
    });
    push_row(out, &row);
}

pub(crate) fn push_row(out: &mut String, row: &Value) {
    out.push_str(&row.to_string());
    out.push('\n');
}

/// The claude-shaped user row every renderer emits: the shared wire shape
/// the classifier reads. `isMeta` rows (synthetic text) build their own via
/// [`push_row`].
pub(crate) fn push_user_row(out: &mut String, ts_ms: i64, content: &str) {
    push_row(
        out,
        &serde_json::json!({
            "type": "user", "timestamp": rfc3339_ms(ts_ms),
            "message": {"role": "user", "content": content},
        }),
    );
}

pub(crate) fn rfc3339_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp(ms.div_euclid(1000), 0)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "opencode_transcript_tests.rs"]
mod tests;
