//! The cross-host mail bus: one `fno_mail_bus` table on the shared primary.
//!
//! A send to `<name>@<host>` writes one row. Each host's daemon
//! pulls the rows that name it, injects them through the local send path with
//! its holds intact, and marks them delivered. The table lives only on the
//! primary: it never joins `SHARED_PREFIXES` or `SHARED_TABLES`, and no local
//! schema carries it. The primary's AUTOINCREMENT `seq` is the only ordering,
//! the same store-clock-beats-host-clocks rule the claim leases use.
//!
//! Each row carries the sending machine's public key and its signature over
//! [`signed_bytes`]. The receiver checks both before it injects
//! ([`crate::machine_key::check`]), so a row edited on the primary, or one
//! that claims a host whose pinned key did not sign it, never lands.

use crate::store_remote::{Remote, Reply, SqlValue};
use fno_mail::address::normalize_host;

/// How long a pending row waits for its host before the expire leg flips it.
pub const MAIL_TTL_SECS: i64 = 7 * 24 * 3600;

pub const PENDING: &str = "pending";
pub const DELIVERED: &str = "delivered";
pub const EXPIRED: &str = "expired";
pub const REFUSED: &str = "refused";

const DDL: &str = "CREATE TABLE IF NOT EXISTS fno_mail_bus (\
seq INTEGER PRIMARY KEY AUTOINCREMENT, \
msg_id TEXT NOT NULL UNIQUE, \
from_id TEXT NOT NULL, \
from_host TEXT NOT NULL, \
to_name TEXT NOT NULL, \
to_host TEXT NOT NULL, \
payload TEXT NOT NULL, \
raw INTEGER NOT NULL DEFAULT 0, \
subject TEXT, \
created_at INTEGER NOT NULL, \
expire_at INTEGER NOT NULL, \
status TEXT NOT NULL DEFAULT 'pending', \
delivered_at INTEGER, \
refused TEXT, \
pubkey TEXT, \
sig TEXT, \
in_reply_to TEXT)";

/// Columns added to a table created before they existed. SQLite has no
/// `ADD COLUMN IF NOT EXISTS`, so each runs alone and a duplicate-column
/// error from a host that won the race reads as success.
const ADDED_COLUMNS: [(&str, &str); 4] = [
    ("pubkey", "ALTER TABLE fno_mail_bus ADD COLUMN pubkey TEXT"),
    ("sig", "ALTER TABLE fno_mail_bus ADD COLUMN sig TEXT"),
    (
        "refused",
        "ALTER TABLE fno_mail_bus ADD COLUMN refused TEXT",
    ),
    (
        "in_reply_to",
        "ALTER TABLE fno_mail_bus ADD COLUMN in_reply_to TEXT",
    ),
];

/// A unique bus msg_id. 12 hex like the Python bus ids (`fmail-…`), minted
/// from clock, pid and a process-lifetime counter, hashed: no rand
/// dependency, and uniqueness only has to survive collisions on one primary,
/// where the UNIQUE index turns a collision into an `INSERT OR IGNORE` miss
/// the sender reads as "already queued".
pub fn mint_msg_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in [
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
        std::process::id() as u64,
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ]
    .iter()
    .flat_map(|v| v.to_le_bytes())
    {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    // The mask is load-bearing: `012x` is a minimum width, not a cap, so an
    // unmasked u64 prints up to 16 hex digits. Low 48 bits = exactly 12.
    format!("fmail-{:012x}", hash & 0xffff_ffff_ffff)
}

/// Is `id` the shape `mint_msg_id` writes: `fmail-` and 12 lowercase hex
/// digits? The receiver's local send keeps only an id of this shape.
pub fn is_msg_id(id: &str) -> bool {
    id.strip_prefix("fmail-").is_some_and(|hex| {
        hex.len() == 12 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Run `setup` until it succeeds once, then never again. A failure is
/// returned and not kept: a store that was down at daemon start must not
/// read as down for the daemon's life.
pub(crate) fn once_ok(
    done: &std::sync::OnceLock<()>,
    setup: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if done.get().is_none() {
        setup()?;
        done.get_or_init(|| ());
    }
    Ok(())
}

/// Log a beat's failure when it changes, and once when it clears. A down
/// store fails every beat with the same words.
pub(crate) fn say_on_change(last: &std::sync::Mutex<String>, label: &str, failure: Option<&str>) {
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    match failure {
        Some(failure) if *last != failure => {
            eprintln!("{label}: failed: {failure}");
            *last = failure.to_string();
        }
        None if !last.is_empty() => {
            eprintln!("{label}: recovered");
            last.clear();
        }
        _ => {}
    }
}

/// Create the bus table, or add the signature columns it lacks. The column
/// read comes first and writes nothing, so a send that finds the table
/// current pays one round trip and never waits on the primary's write lock.
/// `IF NOT EXISTS`, so every host can run it at first use; concurrent
/// creates are idempotent on sqld like on SQLite.
pub fn ensure_schema(remote: &Remote) -> Result<(), String> {
    let columns: Vec<String> = remote
        .execute("SELECT name FROM pragma_table_info('fno_mail_bus')", &[])?
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(|v| v.text()).map(str::to_string))
        .collect();
    if columns.is_empty() {
        return remote.script(DDL);
    }
    for (column, alter) in ADDED_COLUMNS {
        if columns.iter().any(|c| c == column) {
            continue;
        }
        match remote.execute(alter, &[]) {
            Err(e) if !e.contains("duplicate column name") => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// The bytes a row's signature covers: every field the sender writes and
/// the receiver acts on, hosts already normalized. A JSON array, so no
/// field can bleed into the next. `in_reply_to` joins the array only when a
/// reply names a parent, so a row signed before the field existed still
/// verifies, while a stripped or forged parent breaks the signature.
pub fn signed_bytes(
    msg_id: &str,
    from_id: &str,
    from_host: &str,
    to_name: &str,
    to_host: &str,
    payload: &str,
    raw: bool,
    subject: &str,
    in_reply_to: &str,
) -> Vec<u8> {
    let mut fields = vec![
        serde_json::json!(msg_id),
        serde_json::json!(from_id),
        serde_json::json!(from_host),
        serde_json::json!(to_name),
        serde_json::json!(to_host),
        serde_json::json!(payload),
        serde_json::json!(raw),
        serde_json::json!(subject),
    ];
    if !in_reply_to.is_empty() {
        fields.push(serde_json::json!(in_reply_to));
    }
    serde_json::Value::Array(fields).to_string().into_bytes()
}

/// What one send wrote. `duplicated` marks an `INSERT OR IGNORE` miss: the
/// msg_id was already queued (a retry after an ambiguous timeout), which the
/// sender reports as queued, not as a failure (at-least-once, edge 5).
#[derive(Debug, PartialEq, Eq)]
pub struct InsertOutcome {
    pub seq: i64,
    pub duplicated: bool,
}

/// Insert one row. The clock read rides inside the statement as scalar
/// subqueries, so the primary stamps `created_at`/`expire_at` and one request
/// carries the whole write.
pub fn insert(
    remote: &Remote,
    msg_id: &str,
    from_id: &str,
    from_host: &str,
    to_name: &str,
    to_host: &str,
    payload: &str,
    raw: bool,
    subject: Option<&str>,
    in_reply_to: Option<&str>,
) -> Result<InsertOutcome, String> {
    let insert = "INSERT OR IGNORE INTO fno_mail_bus \
(msg_id, from_id, from_host, to_name, to_host, payload, raw, subject, pubkey, sig, \
in_reply_to, created_at, expire_at) \
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, (SELECT strftime('%s','now')), \
(SELECT strftime('%s','now')) + ?)";
    let (from_host, to_host) = (normalize_host(from_host), normalize_host(to_host));
    let subject = subject.unwrap_or_default();
    let in_reply_to = in_reply_to.unwrap_or_default();
    let key = crate::machine_key::own()?;
    let signature = key.sign(&signed_bytes(
        msg_id,
        from_id,
        &from_host,
        to_name,
        &to_host,
        payload,
        raw,
        subject,
        in_reply_to,
    ));
    let args = vec![
        SqlValue::Text(msg_id.to_string()),
        SqlValue::Text(from_id.to_string()),
        SqlValue::Text(from_host),
        SqlValue::Text(to_name.to_string()),
        SqlValue::Text(to_host),
        SqlValue::Text(payload.to_string()),
        SqlValue::Integer(raw as i64),
        SqlValue::Text(subject.to_string()),
        SqlValue::Text(key.public_key()),
        SqlValue::Text(signature),
        SqlValue::Text(in_reply_to.to_string()),
        SqlValue::Integer(MAIL_TTL_SECS),
    ];
    let reply = remote.execute(insert, &args)?;
    if reply.affected == 1 {
        let seq = read_seq(remote, msg_id)?;
        return Ok(InsertOutcome {
            seq,
            duplicated: false,
        });
    }
    // Either a duplicate msg_id or a lost race with nothing; the UNIQUE index
    // is the only way affected reads 0 here, so read the row that won.
    let seq = read_seq(remote, msg_id)?;
    Ok(InsertOutcome {
        seq,
        duplicated: true,
    })
}

fn read_seq(remote: &Remote, msg_id: &str) -> Result<i64, String> {
    let reply = remote.execute(
        "SELECT seq FROM fno_mail_bus WHERE msg_id = ?",
        &[SqlValue::Text(msg_id.to_string())],
    )?;
    reply
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(|v| v.integer())
        .ok_or_else(|| format!("bus row {msg_id} vanished after insert"))
}

/// One pending row pulled for this host, in primary-seq order.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BusRow {
    pub seq: i64,
    pub msg_id: String,
    pub from_id: String,
    pub to_name: String,
    pub payload: String,
    pub raw: bool,
    pub expire_at: i64,
    pub from_host: String,
    pub to_host: String,
    pub subject: String,
    /// The bus id of the mail this one answers; empty for a first message.
    pub in_reply_to: String,
    /// The sender's public key and signature; `None` from a sender that
    /// predates signing.
    pub pubkey: Option<String>,
    pub sig: Option<String>,
}

impl BusRow {
    /// The bytes this row's signature must cover.
    pub fn signed_bytes(&self) -> Vec<u8> {
        signed_bytes(
            &self.msg_id,
            &self.from_id,
            &self.from_host,
            &self.to_name,
            &self.to_host,
            &self.payload,
            self.raw,
            &self.subject,
            &self.in_reply_to,
        )
    }
}

const PENDING_COLUMNS: &str =
    "seq, msg_id, from_id, to_name, payload, raw, expire_at, from_host, to_host, subject, pubkey, sig, \
in_reply_to";

fn row_from_values(values: &[SqlValue]) -> Option<BusRow> {
    let optional = |i: usize| values.get(i).and_then(|v| v.text()).map(str::to_string);
    Some(BusRow {
        seq: values.first()?.integer()?,
        msg_id: values.get(1)?.text()?.to_string(),
        from_id: values.get(2)?.text()?.to_string(),
        to_name: values.get(3)?.text()?.to_string(),
        payload: values.get(4)?.text()?.to_string(),
        raw: values.get(5)?.integer()? != 0,
        expire_at: values.get(6)?.integer()?,
        from_host: optional(7).unwrap_or_default(),
        to_host: optional(8).unwrap_or_default(),
        subject: optional(9).unwrap_or_default(),
        pubkey: optional(10),
        sig: optional(11),
        in_reply_to: optional(12).unwrap_or_default(),
    })
}

fn rows_from_reply(reply: &Reply) -> Vec<BusRow> {
    reply
        .rows
        .iter()
        .filter_map(|v| row_from_values(v))
        .collect()
}

/// The pending rows addressed to any of `hosts`, oldest first. Each host is
/// already normalized by the caller (the same normalizer the write ran). A row
/// stays keyed to the label it was sent to, because the signature covers that
/// label; a machine that was renamed pulls under every label it has held.
pub fn fetch_pending(remote: &Remote, hosts: &[String]) -> Result<Vec<BusRow>, String> {
    if hosts.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; hosts.len()].join(",");
    let sql = format!(
        "SELECT {PENDING_COLUMNS} FROM fno_mail_bus \
WHERE to_host IN ({marks}) AND status = 'pending' ORDER BY seq"
    );
    let args: Vec<SqlValue> = hosts.iter().cloned().map(SqlValue::Text).collect();
    let reply = remote.execute(&sql, &args)?;
    Ok(rows_from_reply(&reply))
}

/// Flip one row to `status`. Guarded on `pending`, so a pull that delivered a
/// row and an expire leg that raced it cannot double-write; the loser's
/// affected reads 0 and it leaves the winner alone. A `refused` mark carries
/// `refusal`: the rule the receiver refused the row by, which the sender's
/// status read shows instead of a bare status word.
pub fn mark(
    remote: &Remote,
    msg_id: &str,
    status: &str,
    refusal: Option<&str>,
) -> Result<u64, String> {
    let (sql, args) = if status == DELIVERED {
        (
            "UPDATE fno_mail_bus SET status = ?, delivered_at = (SELECT strftime('%s','now')) \
WHERE msg_id = ? AND status = 'pending'",
            vec![
                SqlValue::Text(status.to_string()),
                SqlValue::Text(msg_id.to_string()),
            ],
        )
    } else if status == REFUSED {
        match refusal {
            Some(reason) => (
                "UPDATE fno_mail_bus SET status = ?, refused = ? \
WHERE msg_id = ? AND status = 'pending'",
                vec![
                    SqlValue::Text(status.to_string()),
                    SqlValue::Text(reason.to_string()),
                    SqlValue::Text(msg_id.to_string()),
                ],
            ),
            None => (
                "UPDATE fno_mail_bus SET status = ? WHERE msg_id = ? AND status = 'pending'",
                vec![
                    SqlValue::Text(status.to_string()),
                    SqlValue::Text(msg_id.to_string()),
                ],
            ),
        }
    } else {
        (
            "UPDATE fno_mail_bus SET status = ? WHERE msg_id = ? AND status = 'pending'",
            vec![
                SqlValue::Text(status.to_string()),
                SqlValue::Text(msg_id.to_string()),
            ],
        )
    };
    let reply = remote.execute(sql, &args)?;
    Ok(reply.affected)
}

/// Flip every pending row past its TTL to expired. Runs on any host's daemon;
/// every flip is guarded on pending, so hosts racing this leg agree.
pub fn expire_stale(remote: &Remote) -> Result<u64, String> {
    let reply = remote.execute(
        "UPDATE fno_mail_bus SET status = 'expired' \
WHERE status = 'pending' AND expire_at < (SELECT strftime('%s','now'))",
        &[],
    )?;
    Ok(reply.affected)
}

/// One of this host's sent rows as the status read returns it. `refused`
/// carries the receiver-side refusal rule for a refused row; `None` from a
/// sender that predates the column or a row refused by an old receiver.
#[derive(Debug, PartialEq, Eq)]
pub struct SentRow {
    pub msg_id: String,
    pub status: String,
    pub refused: Option<String>,
}

/// The send-side status read: this host's own rows, newest last, so a sender
/// learns delivered, expired, or refused (with the rule) per msg_id.
pub fn sent_rows(remote: &Remote, from_host: &str) -> Result<Vec<SentRow>, String> {
    let reply = remote.execute(
        "SELECT msg_id, status, refused FROM fno_mail_bus \
WHERE from_host = ? ORDER BY seq LIMIT 200",
        &[SqlValue::Text(normalize_host(from_host).to_string())],
    )?;
    Ok(reply
        .rows
        .iter()
        .filter_map(|row| {
            Some(SentRow {
                msg_id: row.first()?.text()?.to_string(),
                status: row.get(1)?.text()?.to_string(),
                refused: row.get(2).and_then(|v| v.text()).map(str::to_string),
            })
        })
        .collect())
}

/// The fleet's name-to-host binding, read off the bus itself: a row names a
/// name on a host both as sender (`from_id`'s `/name` tail) and as recipient
/// (`to_name`/`to_host`). The newest seq wins, so a name that moved machines
/// resolves to where it was seen last. `None` when the store knows nothing.
pub fn latest_host_for_name(remote: &Remote, name: &str) -> Result<Option<String>, String> {
    let reply = remote.execute(
        "SELECT CASE \
WHEN lower(substr(from_id, instr(from_id, '/') + 1)) = lower(?1) THEN from_host \
ELSE to_host END \
FROM fno_mail_bus \
WHERE (instr(from_id, '/') > 0 AND lower(substr(from_id, instr(from_id, '/') + 1)) = lower(?1)) \
OR lower(to_name) = lower(?1) \
ORDER BY seq DESC LIMIT 1",
        &[SqlValue::Text(name.to_string())],
    )?;
    Ok(reply
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(|v| v.text())
        .map(|h| normalize_host(h)))
}

/// One bus row as the Messages projection shows it, any status.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FleetRow {
    pub msg_id: String,
    pub from_id: String,
    pub from_host: String,
    pub to_name: String,
    pub to_host: String,
    pub payload: String,
    pub subject: String,
    pub in_reply_to: String,
    pub created_at: i64,
    pub status: String,
    /// The sending machine's public key; empty from a sender that predates
    /// signing.
    pub pubkey: String,
}

/// The newest `limit` rows written at or after `since` (epoch seconds), on
/// every host, oldest first. The Messages tab reads them to show the mail
/// other machines exchange.
pub fn recent_rows(remote: &Remote, since: i64, limit: i64) -> Result<Vec<FleetRow>, String> {
    let reply = remote.execute(
        "SELECT msg_id, from_id, from_host, to_name, to_host, payload, subject, created_at, status, \
pubkey, in_reply_to FROM fno_mail_bus WHERE created_at >= ? ORDER BY seq DESC LIMIT ?",
        &[SqlValue::Integer(since), SqlValue::Integer(limit)],
    )?;
    let mut rows: Vec<FleetRow> = reply
        .rows
        .iter()
        .filter_map(|v| {
            let text = |i: usize| {
                v.get(i)
                    .and_then(|x| x.text())
                    .unwrap_or_default()
                    .to_string()
            };
            Some(FleetRow {
                msg_id: v.first()?.text()?.to_string(),
                from_id: text(1),
                from_host: text(2),
                to_name: text(3),
                to_host: text(4),
                payload: text(5),
                subject: text(6),
                created_at: v.get(7)?.integer()?,
                status: text(8),
                pubkey: text(9),
                in_reply_to: text(10),
            })
        })
        .collect();
    rows.reverse();
    Ok(rows)
}

#[cfg(test)]
#[path = "mail_bus_tests.rs"]
mod tests;
