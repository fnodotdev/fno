//! The rows gates trust, in a folder no worker is granted.
//!
//! `db/` is open to every worker, so a merge grant, a PR link or a user
//! ruling found only there can be forged. Each door that holds the authority
//! for such a row also records it here, from its own process, after its own
//! write. The operating system refuses that second write to a sandboxed
//! worker, so nothing has to be signed.
//!
//! Never call this from a path that writes for somebody else: the store
//! keeper's socket, or the drain of queued rulings. Both take their input
//! from `db/`, so a row recorded there would launder a forged one.

use crate::trust_broker::Ask;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS grants (
  node_id TEXT NOT NULL, harness TEXT NOT NULL, session_id TEXT NOT NULL,
  approved INTEGER NOT NULL, source TEXT NOT NULL,
  recorded_by TEXT NOT NULL, recorded_at TEXT NOT NULL,
  PRIMARY KEY (node_id, session_id, recorded_at)) STRICT;
CREATE TABLE IF NOT EXISTS pr_links (
  node_id TEXT NOT NULL, pr_url TEXT NOT NULL, linked_at TEXT NOT NULL,
  session_id TEXT, recorded_by TEXT,
  PRIMARY KEY (node_id, pr_url)) STRICT;
CREATE TABLE IF NOT EXISTS reviews (
  event_id TEXT PRIMARY KEY, type TEXT NOT NULL, repo TEXT, node_id TEXT,
  branch TEXT, head_sha TEXT, session_id TEXT, recorded_by TEXT NOT NULL,
  recorded_at TEXT NOT NULL, envelope TEXT NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS rulings (
  decision_id TEXT PRIMARY KEY, subject TEXT NOT NULL,
  authority TEXT NOT NULL, recorded_at TEXT NOT NULL,
  envelope TEXT NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS access (
  id INTEGER PRIMARY KEY, harness TEXT NOT NULL, session_id TEXT NOT NULL,
  recorded_by TEXT NOT NULL, recorded_at TEXT NOT NULL,
  access TEXT NOT NULL) STRICT;
CREATE INDEX IF NOT EXISTS access_by_session ON access (harness, session_id);
CREATE TABLE IF NOT EXISTS copies (copied_at TEXT NOT NULL) STRICT;
";

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    /// This process runs inside a sandbox that does not grant the folder.
    #[error("this process may not write {}", .0.display())]
    Bounded(PathBuf),
    #[error("the envelope names another {0} than its row")]
    Mismatch(&'static str),
    #[error("{0}")]
    Store(String),
}

impl From<rusqlite::Error> for TrustError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.to_string())
    }
}

/// The trust store under one state root.
pub struct TrustStore {
    connection: Connection,
}

impl TrustStore {
    /// The store the caller's own state root holds, opened for writing.
    pub fn open() -> Result<Self, TrustError> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let root = crate::agents_config::state_dir(&cwd).ok_or_else(|| {
            TrustError::Store("no state root (set FNO_STATE_DIR or HOME)".to_string())
        })?;
        Self::open_at(&root)
    }

    /// SQLite opens a file it may not write as read-only and says nothing, so
    /// a plain file answers first whether this process may write the folder.
    pub fn open_at(root: &Path) -> Result<Self, TrustError> {
        let dir = root.join("trust");
        // Before the probe, which would leave a file in a live store's folder.
        crate::live_store_fence::refuse_worktree_build_on_operator_store(&dir)
            .map_err(TrustError::Store)?;
        let probe = std::fs::create_dir_all(&dir).and_then(|()| {
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(dir.join("write.lock"))
        });
        if let Err(error) = probe {
            return Err(match error.kind() {
                std::io::ErrorKind::PermissionDenied => TrustError::Bounded(dir),
                _ => TrustError::Store(format!("{}: {error}", dir.display())),
            });
        }
        let mut connection =
            crate::store_conn::open_write(&dir.join("trust.db")).map_err(TrustError::Store)?;
        connection.execute_batch(SCHEMA)?;
        add_link_columns(&mut connection)?;
        Ok(Self { connection })
    }

    /// The posture a spawner resolved for one worker. A refusal is kept too.
    pub fn grant(
        &self,
        node: &str,
        harness: &str,
        session: &str,
        grant: &Grant,
    ) -> Result<(), TrustError> {
        self.connection.execute(
            "INSERT INTO grants VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT DO NOTHING",
            params![
                node,
                harness,
                session,
                grant.approved,
                grant.source,
                grant.recorded_by,
                grant.recorded_at
            ],
        )?;
        Ok(())
    }

    /// The access that a session was started with. The newest one counts.
    pub(crate) fn record_access(
        &self,
        harness: &str,
        session: &str,
        recorded_by: &str,
        access: &Value,
    ) -> Result<(), TrustError> {
        self.connection.execute(
            "INSERT INTO access (harness, session_id, recorded_by, recorded_at, access)
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), ?4)",
            params![harness, session, recorded_by, access.to_string()],
        )?;
        Ok(())
    }

    /// `recorded_by` is None for a link copied from before this store, which
    /// has no known recorder.
    pub fn pr_link(
        &self,
        node: &str,
        pr_url: &str,
        at: &str,
        recorded_by: Option<&str>,
        session: Option<&str>,
    ) -> Result<(), TrustError> {
        self.connection.execute(
            "INSERT INTO pr_links (node_id, pr_url, linked_at, session_id, recorded_by)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![node, pr_url, at, session, recorded_by],
        )?;
        Ok(())
    }

    /// One review row. A reader matches on the columns and takes the verdict
    /// from the envelope, so an envelope that names another subject than its
    /// columns is refused.
    pub fn review(
        &self,
        row: &Review<'_>,
        recorded_by: &str,
        envelope: &Value,
    ) -> Result<(), TrustError> {
        let named = ReviewEnvelope::read(envelope)?;
        let pairs = [
            ("repo", row.repo, &named.data.repo),
            ("node", row.node_id, &named.data.node_id),
            ("branch", row.branch, &named.data.branch),
            ("head", row.head_sha, &named.data.head_sha),
            ("session", row.session_id, &named.data.attester_session_id),
        ];
        for (what, column, named) in pairs {
            let named = present(named);
            if named.is_some() && named != column {
                return Err(TrustError::Mismatch(what));
            }
        }
        self.connection.execute(
            "INSERT INTO reviews (event_id, type, repo, node_id, branch, head_sha,
               session_id, recorded_by, recorded_at, envelope)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT DO NOTHING",
            params![
                row.event_id,
                named.kind.as_str(),
                row.repo,
                row.node_id,
                row.branch,
                row.head_sha,
                row.session_id,
                recorded_by,
                named.ts,
                envelope.to_string()
            ],
        )?;
        Ok(())
    }

    /// The harness of the spawn that bound this session to this node, or None
    /// when no spawner recorded one.
    pub(crate) fn spawned(&self, node: &str, session: &str) -> Result<Option<String>, TrustError> {
        Ok(self
            .connection
            .query_row(
                "SELECT harness FROM grants WHERE node_id = ?1 AND session_id = ?2 LIMIT 1",
                params![node, session],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// How many review rows the broker wrote for this node since `at`.
    pub(crate) fn brokered_since(&self, node: &str, at: &str) -> Result<i64, TrustError> {
        Ok(self.connection.query_row(
            "SELECT count(*) FROM reviews
             WHERE node_id = ?1 AND recorded_by = 'broker' AND recorded_at >= ?2",
            params![node, at],
            |row| row.get(0),
        )?)
    }

    /// The base of the diff served for exactly this subject. A session that may
    /// write the store records its own receipt, which names no node.
    pub(crate) fn served_base(&self, row: &Review<'_>) -> Result<Option<String>, TrustError> {
        Ok(self
            .connection
            .query_row(
                "SELECT json_extract(envelope, '$.data.base') FROM reviews
                 WHERE type = 'review_receipt' AND repo = ?1 AND branch = ?3
                   AND (node_id = ?2 OR node_id IS NULL) AND head_sha = ?4 AND session_id = ?5
                 ORDER BY recorded_at DESC LIMIT 1",
                params![
                    row.repo,
                    row.node_id,
                    row.branch,
                    row.head_sha,
                    row.session_id
                ],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The other heads this repo's branch was reviewed at, newest first,
    /// without a head whose review was retracted.
    pub(crate) fn reviewed_heads(&self, row: &Review<'_>) -> Result<Vec<String>, TrustError> {
        let mut statement = self.connection.prepare(
            "SELECT head_sha FROM reviews AS r
             WHERE type = 'review_attestation' AND node_id = ?1 AND branch = ?2
               AND head_sha <> ?3 AND repo = ?4 AND NOT EXISTS (
                 SELECT 1 FROM reviews AS x WHERE x.head_sha = r.head_sha
                   AND json_extract(x.envelope, '$.data.retracts_attester') IS NOT NULL)
             GROUP BY head_sha ORDER BY max(recorded_at) DESC LIMIT 5",
        )?;
        let heads = statement.query_map(
            params![row.node_id, row.branch, row.head_sha, row.repo],
            |row| row.get(0),
        )?;
        Ok(heads.collect::<Result<_, _>>()?)
    }

    /// Whether another node already holds this PR.
    pub(crate) fn linked_elsewhere(&self, node: &str, pr_url: &str) -> Result<bool, TrustError> {
        Ok(self.connection.query_row(
            "SELECT count(*) > 0 FROM pr_links
             WHERE pr_url = ?1 COLLATE NOCASE AND node_id <> ?2",
            params![pr_url, node],
            |row| row.get(0),
        )?)
    }

    /// When the last copy ran, or None before the first one.
    pub(crate) fn copied_at(&self) -> Result<Option<String>, TrustError> {
        Ok(self
            .connection
            .query_row("SELECT max(copied_at) FROM copies", [], |row| row.get(0))?)
    }

    /// Mark that the rows from before this store were copied and listed.
    pub(crate) fn mark_copied(&self, at: &str) -> Result<(), TrustError> {
        self.connection
            .execute("INSERT INTO copies VALUES (?1)", params![at])?;
        Ok(())
    }

    /// One user ruling, whole, so a later reader needs nothing from `db/`.
    pub fn ruling(&self, envelope: &Value) -> Result<(), TrustError> {
        let row: Ruling = serde_json::from_value(envelope.clone())
            .map_err(|error| TrustError::Store(format!("ruling: {error}")))?;
        self.connection.execute(
            "INSERT INTO rulings VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![
                row.data.decision_id,
                row.data.subject,
                row.data.authority_source,
                row.ts,
                envelope.to_string()
            ],
        )?;
        Ok(())
    }
}

/// The newest access of a session under `root`, or None without a record. It
/// opens the store for reading only, so a reader makes no file and no table.
pub(crate) fn read_access(
    root: &Path,
    harness: &str,
    session: &str,
) -> Result<Option<String>, TrustError> {
    let path = root.join("trust/trust.db");
    let missing = std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if missing {
        return Ok(None);
    }
    let connection = crate::store_conn::open_read(&path).map_err(TrustError::Store)?;
    let has_table: bool = connection.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE name = 'access'",
        [],
        |row| row.get(0),
    )?;
    if !has_table {
        return Ok(None);
    }
    Ok(connection
        .query_row(
            "SELECT access FROM access WHERE harness = ?1 AND session_id = ?2
             ORDER BY id DESC LIMIT 1",
            params![harness, session],
            |row| row.get(0),
        )
        .optional()?)
}

/// The store shipped `pr_links` without these two columns. A row from then
/// keeps NULL in both.
fn add_link_columns(connection: &mut Connection) -> Result<(), TrustError> {
    fn has_columns(connection: &Connection) -> rusqlite::Result<bool> {
        connection.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('pr_links') WHERE name = 'recorded_by'",
            [],
            |row| row.get(0),
        )
    }
    if has_columns(connection)? {
        return Ok(());
    }
    // Two commands can open an old store at once. The second waits here and
    // then finds the columns.
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !has_columns(&tx)? {
        tx.execute_batch(
            "ALTER TABLE pr_links ADD COLUMN session_id TEXT;
             ALTER TABLE pr_links ADD COLUMN recorded_by TEXT;",
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// What one review row is about, as its writer vouches for it. None where the
/// row names none.
#[derive(Debug, Clone, Copy)]
pub struct Review<'a> {
    pub event_id: &'a str,
    pub repo: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub head_sha: Option<&'a str>,
    pub session_id: Option<&'a str>,
}

/// The review rows a gate trusts. Any other type is refused.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReviewKind {
    ReviewAttestation,
    ReviewReceipt,
    FindingResolve,
}

impl ReviewKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::ReviewAttestation => "review_attestation",
            Self::ReviewReceipt => "review_receipt",
            Self::FindingResolve => "finding_resolve",
        }
    }
}

#[derive(Debug, serde::Deserialize)]
struct ReviewEnvelope {
    ts: String,
    #[serde(rename = "type")]
    kind: ReviewKind,
    data: ReviewSubject,
}

/// The subject an envelope names. `attester_session_id` is the harness
/// session, which the `session_id` column holds.
#[derive(Debug, serde::Deserialize)]
struct ReviewSubject {
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    head_sha: Option<String>,
    #[serde(default)]
    attester_session_id: Option<String>,
    #[serde(default)]
    reviewer: Option<String>,
    #[serde(default)]
    verdict: Option<String>,
    #[serde(default)]
    findings: Option<Value>,
    #[serde(default)]
    finding_id: Option<String>,
    #[serde(default)]
    retracts_attester: Option<String>,
    #[serde(default)]
    stamp_provenance: Option<String>,
    #[serde(default)]
    harness: Option<String>,
}

impl ReviewSubject {
    /// The codex review hook repeats the worker's own last message, so its
    /// row gets the broker's checks even where this process may write.
    fn is_from_codex_hook(&self) -> bool {
        self.harness.as_deref() == Some("codex")
            && self.stamp_provenance.as_deref() == Some("derived")
    }
}

impl ReviewEnvelope {
    fn read(envelope: &Value) -> Result<Self, TrustError> {
        serde_json::from_value(envelope.clone())
            .map_err(|error| TrustError::Store(format!("review: {error}")))
    }

    /// What this row asks of the broker, or None for one it never records: a
    /// receipt, which it writes itself, and a retraction.
    fn ask(&self, row: &Review<'_>) -> Option<Ask> {
        let session = row.session_id?.to_string();
        match self.kind {
            ReviewKind::ReviewAttestation if self.data.retracts_attester.is_none() => {
                Some(Ask::Review {
                    session,
                    repo: row.repo?.to_string(),
                    branch: row.branch?.to_string(),
                    head: row.head_sha?.to_string(),
                    reviewer: self.data.reviewer.clone()?,
                    passed: self.data.verdict.as_deref() == Some("pass"),
                    findings: self.data.findings.clone().unwrap_or(Value::Null),
                })
            }
            ReviewKind::FindingResolve => Some(Ask::Resolve {
                session,
                node: row.node_id?.to_string(),
                finding: self.data.finding_id.clone()?,
            }),
            _ => None,
        }
    }
}

fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

/// The `merge_grant` a session row carries.
#[derive(Debug, serde::Deserialize)]
pub struct Grant {
    pub approved: bool,
    pub source: String,
    pub recorded_by: String,
    pub recorded_at: String,
}

#[derive(serde::Deserialize)]
struct Ruling {
    ts: String,
    data: RulingData,
}

#[derive(serde::Deserialize)]
struct RulingData {
    decision_id: String,
    subject: String,
    authority_source: String,
}

/// Whether a resolved authority speaks for the user.
pub fn is_user(authority: Option<&str>) -> bool {
    matches!(authority, Some("operator" | "chat_attested"))
}

/// The refusal a sandboxed worker gets for a user ruling, or None. Asked
/// before anything is recorded, so a refused ruling leaves no row behind. A
/// store that fails for another reason does not stop the user's ruling.
pub fn ruling_refusal(authority: Option<&str>) -> Option<String> {
    if !is_user(authority) {
        return None;
    }
    match TrustStore::open() {
        Err(TrustError::Bounded(_)) => Some(
            "a sandboxed worker cannot record a user ruling. Mail your lead the user's \
             exact words: fno mail send <lead> \"<words>\" --from-self"
                .to_string(),
        ),
        _ => None,
    }
}

/// Record a user ruling beside the rows its door just wrote. Only a door that
/// built the ruling from the caller's own words calls this. One that copies an
/// older row out of `db/` does not, because that row can be forged.
pub fn record_ruling(envelope: &Value) {
    let authority = envelope
        .pointer("/data/authority_source")
        .and_then(Value::as_str);
    if !is_user(authority) {
        return;
    }
    if let Err(error) = TrustStore::open().and_then(|store| store.ruling(envelope)) {
        eprintln!("trust: the ruling is not recorded as trusted: {error}");
    }
}

/// Record the grant beside the session row its door just wrote. The row in
/// `db/` stands either way.
pub fn record_grant(node: &str, harness: &str, session: &str, grant: &Value) {
    let recorded = serde_json::from_value::<Grant>(grant.clone())
        .map_err(|error| TrustError::Store(format!("grant: {error}")))
        .and_then(|grant| TrustStore::open()?.grant(node, harness, session, &grant));
    if let Err(error) = recorded {
        eprintln!("trust: the merge grant on {node} is not recorded as trusted: {error}");
    }
}

/// Whether the operating system refuses this process the store.
pub fn is_bounded() -> bool {
    matches!(TrustStore::open(), Err(TrustError::Bounded(_)))
}

/// Record a PR link beside the node row its door just wrote.
pub fn record_pr_link(node: &str, pr_url: &str) {
    let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let session =
        crate::spawn_context::resolve_attester_identity(&|name: &str| std::env::var(name).ok()).0;
    let recorded = TrustStore::open()
        .and_then(|store| store.pr_link(node, pr_url, &at, Some("self"), session.as_deref()));
    match (recorded, session) {
        (Ok(()), _) => {}
        (Err(TrustError::Bounded(_)), Some(session)) => Ask::Link {
            session,
            node: node.to_string(),
            url: pr_url.to_string(),
        }
        .record(),
        (Err(error), _) => {
            eprintln!("trust: the PR link on {node} is not recorded as trusted: {error}");
        }
    }
}

/// Record a review row beside the one its command just wrote. `repo` and `node`
/// are what the command knows and the envelope may leave out. A process that
/// may not write the store asks the daemon.
pub fn record_review(event_id: &str, repo: Option<&str>, node: Option<&str>, envelope: &Value) {
    let recorded = ReviewEnvelope::read(envelope).and_then(|named| {
        let row = Review {
            event_id,
            repo: repo.or(present(&named.data.repo)),
            node_id: node.or(present(&named.data.node_id)),
            branch: present(&named.data.branch),
            head_sha: present(&named.data.head_sha),
            session_id: present(&named.data.attester_session_id),
        };
        let written = if named.data.is_from_codex_hook() {
            None
        } else {
            match TrustStore::open() {
                Err(TrustError::Bounded(_)) => None,
                store => Some(store?.review(&row, "self", envelope)),
            }
        };
        match (written, named.ask(&row)) {
            (Some(written), _) => written,
            (None, Some(ask)) => {
                ask.record();
                Ok(())
            }
            (None, None) => Err(TrustError::Store(
                "only a process outside the sandbox may record it".to_string(),
            )),
        }
    });
    if let Err(error) = recorded {
        eprintln!("trust: the review row is not recorded as trusted: {error}");
    }
}

#[cfg(test)]
#[path = "trust_store_tests.rs"]
mod tests;
