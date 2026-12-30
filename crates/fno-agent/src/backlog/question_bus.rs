//! The question bus: open questions shared across the machines of one store.
//!
//! One `fleet_question` table on the shared primary, in the mail bus's shape:
//! one row per (machine_id, question_id), written only by the machine that
//! asked, holding the raw `operator_question` record and its close. Every
//! other machine pulls those rows and appends a copy to its own
//! `questions.jsonl`, stamped `data.origin_machine` and `data.host`, so every
//! local reader (the list, the Waiting on you block, the mux tab) sees it with
//! no change. The table never joins `SHARED_TABLES` or `SHARED_PREFIXES`.
//!
//! Answers to copies ride the same primary on a second carrier,
//! `fleet_question_answer`: one row per (answering machine, copy question
//! id), written only by the machine that answered a copy. The asking
//! machine's beat applies each answer through the shared `append_answer_row`
//! seam (clear, mail, resume) and stamps `applied_at`, so one writer owns
//! each fact: the answer belongs to the answerer, the close to the origin.
//! An answer the origin cannot take comes back the same way: the origin
//! stamps `refused` with its reason, and the answering machine's beat tells
//! the user once and stamps `reported_at`.
//!
//! The same carrier takes two acts that are not the user's board answer, keyed
//! `chat:<copy id>` and `withdraw:<copy id>`: the user's answer given in chat
//! and relayed by a session, and a lead's withdrawal. Their record names the
//! question as `relay_of`, never `origin_question_id`, so an asking machine
//! that predates them refuses the row rather than apply it as the user's
//! answer. The asking machine closes the question through its own clear door
//! under `chat_attested` authority, which mints no merge grant and retracts no
//! law, or closes it withdrawn with no answer.
//!
//! The shots ride a third carrier, `fleet_question_image`: the ask machine's
//! beat ships each `--image` file's bytes to the primary, and a peer's beat
//! writes them under copy-id-prefixed names in its own screens dir, so a
//! copy's `images` always name files that exist on the reading machine.

use crate::store_remote::{Remote, SqlValue};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A closed row leaves the primary this long after its close.
pub const RETAIN_SECS: i64 = 7 * 24 * 3600;

/// A machine whose newest sign of life on the primary is older than this no
/// longer beats: a chat answer or a withdrawal on its question closes the copy
/// here instead of waiting on a machine that may never come back.
const ORIGIN_GONE_SECS: i64 = 3 * 24 * 3600;

/// How long a carried answer may keep failing its write on the asking machine
/// before the user hears. A busy answer lock clears in seconds; this does not.
const APPLY_PATIENCE_SECS: i64 = 600;

const DDL: &str = "CREATE TABLE IF NOT EXISTS fleet_question (\
machine_id TEXT NOT NULL, \
question_id TEXT NOT NULL, \
host TEXT NOT NULL, \
record TEXT NOT NULL, \
opened_at INTEGER NOT NULL, \
closed_at INTEGER, \
close_reason TEXT, \
PRIMARY KEY (machine_id, question_id))";

const ANSWER_DDL: &str = "CREATE TABLE IF NOT EXISTS fleet_question_answer (\
machine_id TEXT NOT NULL, \
question_id TEXT NOT NULL, \
origin_machine TEXT NOT NULL, \
answer_host TEXT NOT NULL, \
record TEXT NOT NULL, \
created_at INTEGER NOT NULL, \
applied_at INTEGER, \
refused TEXT, \
reported_at INTEGER, \
PRIMARY KEY (machine_id, question_id))";

const ANSWER_ADDED_COLUMNS: [(&str, &str); 2] = [
    (
        "refused",
        "ALTER TABLE fleet_question_answer ADD COLUMN refused TEXT",
    ),
    (
        "reported_at",
        "ALTER TABLE fleet_question_answer ADD COLUMN reported_at INTEGER",
    ),
];

const IMAGE_DDL: &str = "CREATE TABLE IF NOT EXISTS fleet_question_image (\
machine_id TEXT NOT NULL, \
question_id TEXT NOT NULL, \
seq INTEGER NOT NULL, \
name TEXT NOT NULL, \
bytes BLOB NOT NULL, \
PRIMARY KEY (machine_id, question_id, seq))";

const NOW: &str = "(SELECT strftime('%s','now'))";

pub fn ensure_schema(remote: &Remote) -> Result<(), String> {
    remote.script(&format!("{DDL}; {ANSWER_DDL}; {IMAGE_DDL}"))?;
    let reply = remote.execute(
        "SELECT name FROM pragma_table_info('fleet_question_answer')",
        &[],
    )?;
    let present: HashSet<&str> = reply
        .rows
        .iter()
        .filter_map(|r| r.first()?.text())
        .collect();
    for (column, alter) in ANSWER_ADDED_COLUMNS {
        if !present.contains(column) {
            match remote.execute(alter, &[]) {
                Err(e) if !e.contains("duplicate column name") => return Err(e),
                _ => {}
            }
        }
    }
    Ok(())
}

/// The origin machine of a copied question, or `None` for a question this
/// machine asked.
pub(crate) fn peer_origin(question: &Value) -> Option<&str> {
    question
        .get("data")
        .and_then(|d| d.get("origin_machine"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty() && *m != crate::claims::machine_id())
}

/// What one machine sends the asking machine besides a board answer. It
/// rides the `attention_answer` row written `superseded`, so no answer fold
/// reads it as an answer.
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Relay {
    /// The user's answer, given in chat and recorded by a session with the
    /// user's own words.
    Chat {
        answer: String,
        quote: String,
        #[serde(default)]
        decided_by: Option<String>,
        #[serde(default)]
        relayed_by: Option<String>,
    },
    /// The question closes with no answer.
    Withdraw {
        reason: String,
        /// The ground was `--expired`: the asking machine refuses it while
        /// the asker is live.
        #[serde(default)]
        expired: bool,
        /// The session that withdrew it, told when the asking machine refuses.
        #[serde(default)]
        by_session: Option<String>,
        /// The question that stands, by its id on the machine that asked it.
        #[serde(default)]
        duplicate_of: Option<String>,
        /// A lead ruled it: [`ruled_digest`] of the copy the lead read.
        /// `reason` then carries the ruling.
        #[serde(default)]
        ruling: Option<String>,
    },
}

impl Relay {
    fn kind(&self) -> &'static str {
        match self {
            Relay::Chat { .. } => "chat",
            Relay::Withdraw { .. } => "withdraw",
        }
    }

    /// The answer row's `authority` word.
    pub(crate) fn authority(&self) -> &'static str {
        match self {
            Relay::Chat { .. } => "chat_attested",
            Relay::Withdraw { .. } => "withdrawal",
        }
    }

    /// Whether this recorded relay stops `next`: a chat answer stops every
    /// later one, and a withdrawal stops a second withdrawal. The user's
    /// chat answer still travels after a withdrawal.
    pub(crate) fn outranks(&self, next: &Relay) -> bool {
        matches!(self, Relay::Chat { .. }) || matches!(next, Relay::Withdraw { .. })
    }
}

/// The record field an asking machine stamps on what it publishes when it
/// can take a lead's ruling. A copy without it gets none: an older build
/// would close the row and drop the checks below.
pub(crate) const TAKES_RULING: &str = "takes_ruling";

/// What a ruling rules: the question, its options and its class. A climb or
/// a new stamp leaves it unchanged.
#[allow(clippy::indexing_slicing)]
pub(crate) fn ruled_digest(data: &Value) -> String {
    use sha2::{Digest, Sha256};
    let ruled = json!([data["question"], data["options"], data["class"]]);
    Sha256::digest(ruled.to_string().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A ruling sent to another machine whose copy here is still open.
pub(crate) struct SentRuling {
    pub qid: String,
    pub by_session: Option<String>,
    pub sent_at: i64,
    pub reminded: bool,
}

/// Every ruling this machine sent that no close has answered yet.
pub(crate) fn rulings_waiting(index: &Path) -> Vec<SentRuling> {
    let closed = crate::question_intake::question_rows(index).1;
    let mut out: Vec<SentRuling> = Vec::new();
    for line in crate::event_store::journal_text(index, &["attention_answer"]).lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(qid) = event.pointer("/data/item_id").and_then(Value::as_str) else {
            continue;
        };
        if event.pointer("/data/relay_refused").is_some() {
            out.retain(|sent| sent.qid != qid);
            continue;
        }
        if event.pointer("/data/relay_unanswered").is_some() {
            out.iter_mut()
                .filter(|sent| sent.qid == qid)
                .for_each(|sent| sent.reminded = true);
            continue;
        }
        let relay = event.pointer("/data/relay").map(Relay::deserialize);
        let Some(Ok(Relay::Withdraw {
            ruling: Some(_),
            by_session,
            ..
        })) = relay
        else {
            continue;
        };
        let sent_at = event
            .pointer("/ts")
            .and_then(Value::as_str)
            .and_then(crate::event_store::parse_rfc3339_ms);
        if let (false, Some(sent_at)) = (closed.contains(qid), sent_at) {
            out.push(SentRuling {
                qid: qid.to_string(),
                by_session,
                sent_at: sent_at / 1000,
                reminded: false,
            });
        }
    }
    out
}

/// The carrier key of a relay on `copy`.
fn relay_key(relay: &Relay, copy: &str) -> String {
    format!("{}:{copy}", relay.kind())
}

/// The copy id a carrier key names, and whether the key is a relay's.
fn split_key(key: &str) -> (&str, bool) {
    match key
        .strip_prefix("chat:")
        .or_else(|| key.strip_prefix("withdraw:"))
    {
        Some(copy) => (copy, true),
        None => (key, false),
    }
}

/// The field of the row that marks a refused withdrawal. It frees the copy:
/// the relays before it no longer stand, so a new one can travel.
const RELAY_REFUSED: &str = "relay_refused";

/// A superseded `attention_answer` row that notes `mark` on a relayed copy.
/// No answer fold reads it. The store requires its `sink` and `authority`.
pub(crate) fn mark_relay(
    index: &Path,
    item_id: &str,
    mark: &str,
) -> Result<(), crate::backlog::api::ApiError> {
    let mut fields = serde_json::Map::new();
    fields.insert("item_id".into(), Value::from(item_id));
    fields.insert("sink".into(), Value::from("terminal"));
    fields.insert("authority".into(), Value::from("sink"));
    fields.insert("superseded".into(), Value::from(true));
    fields.insert(mark.into(), Value::from(true));
    crate::events::EventEmitter::new(index, "daemon")
        .emit_fields("attention_answer", fields)
        .map_err(|e| crate::backlog::api::ApiError(format!("{mark} {item_id}: {e}")))
}

/// Drop the withdrawals a refusal ended.
fn drop_withdrawals(relays: &mut Vec<Relay>) {
    relays.retain(|relay| !matches!(relay, Relay::Withdraw { .. }));
}

/// The relays this machine recorded for `item_id`, oldest first.
pub(crate) fn relays(index: &Path, item_id: &str) -> Vec<Relay> {
    let mut out = Vec::new();
    for v in crate::event_store::journal_text(index, &["attention_answer"])
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v.pointer("/data/item_id").and_then(Value::as_str) == Some(item_id))
    {
        if v.pointer("/data/relay_refused").is_some() {
            drop_withdrawals(&mut out);
        } else if let Some(Ok(relay)) = v.pointer("/data/relay").map(Relay::deserialize) {
            out.push(relay);
        }
    }
    out
}

/// Whether the machine that asked a question still beats: its fleet beacon
/// or its own question rows on the primary are newer than
/// `ORIGIN_GONE_SECS`. An unreadable primary reads as beating, so the act
/// waits for it. With no primary configured, nothing can travel.
pub(crate) fn origin_beats(machine: &str) -> bool {
    match crate::store_remote::configured() {
        Ok(Some(remote)) => !matches!(
            seen_age(&remote, machine),
            Ok(age) if age.is_none_or(|age| age > ORIGIN_GONE_SECS)
        ),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Seconds since the newest sign of life of `machine` on the primary, `None`
/// when it left none.
fn seen_age(remote: &Remote, machine: &str) -> Result<Option<i64>, crate::backlog::api::ApiError> {
    let failed = crate::backlog::api::ApiError;
    let id = [SqlValue::Text(machine.to_string())];
    let asked = remote
        .execute(
            &format!(
                "SELECT CAST({NOW} - MAX(MAX(opened_at, COALESCE(closed_at, 0))) AS TEXT) \
FROM fleet_question WHERE machine_id = ?"
            ),
            &id,
        )
        .map_err(failed)?;
    // The fleet map's own table, absent on a primary no beacon ever wrote.
    let beacon = match remote.execute(
        &format!("SELECT CAST({NOW} - beat_at AS TEXT) FROM fleet_machine WHERE machine_id = ?"),
        &id,
    ) {
        Ok(reply) => Some(reply),
        Err(error) if error.contains("no such table") => None,
        Err(error) => return Err(failed(error)),
    };
    let age = |reply: &crate::store_remote::Reply| -> Option<i64> {
        reply.rows.first()?.first()?.text()?.parse().ok()
    };
    Ok([Some(&asked), beacon.as_ref()]
        .into_iter()
        .flatten()
        .filter_map(age)
        .min())
}

/// Who this machine is and where its `questions.jsonl` lives (the state
/// root). The home is the agents home the store belongs to: the apply half
/// records an applied peer answer through it, so the row lands in this
/// machine's journal and the answer lock stays beside it. Tests build one
/// per fake machine. `notify` tells the user, and returns whether it landed.
/// `deliver` mails the asker of a question closed here, or the session whose
/// withdrawal was refused, and returns its posture line. `asker_live` reads
/// whether a session is live, for an expired withdrawal.
pub(crate) struct Host {
    pub machine: String,
    pub host: String,
    pub root: PathBuf,
    pub home: crate::paths::AgentsHome,
    pub graph: PathBuf,
    pub notify: Box<dyn Fn(&str, &str) -> bool>,
    /// Wakes the lead here that a copied row's rung names.
    pub wake: Box<dyn Fn(&Value, &str, Option<&str>, &str)>,
    pub deliver: Box<dyn Fn(&crate::question_clear::Delivery, &str) -> String>,
    pub asker_live: fn(&str) -> bool,
}

impl Host {
    fn live() -> Self {
        let home = crate::paths::AgentsHome::from_env();
        let index = crate::provider_cap::questions_path(&home);
        Host {
            machine: crate::claims::machine_id(),
            host: fno_mail::address::normalize_host(&crate::claims::hostname()),
            root: index
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".fno")),
            home,
            graph: crate::graph_get::default_graph_path(),
            notify: Box::new(|title, body| {
                crate::operator_notice::notify_operator_confirmed(title, body, None)
            }),
            wake: Box::new(crate::question_ladder::wake_holder),
            deliver: Box::new(crate::outstanding_cmds::deliver),
            asker_live: |session| {
                matches!(
                    crate::claim_commands::session_witness(session),
                    crate::claims::SessionLiveness::Live(_)
                )
            },
        }
    }

    fn index(&self) -> PathBuf {
        self.root.join("questions.jsonl")
    }
}

/// The local fold: the first asked record and the first close, by id, plus
/// the unsuperseded answer rows and the relays, by item id, and the evidence
/// of each ladder that gave up, by item id.
struct Fold {
    asked: HashMap<String, Value>,
    closed: HashMap<String, Value>,
    answers: HashMap<String, Value>,
    relays: HashMap<String, Vec<Relay>>,
    failed: HashMap<String, String>,
}

#[cfg(test)]
thread_local! {
    static FOLDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn fold(index: &Path) -> Fold {
    #[cfg(test)]
    FOLDS.with(|n| n.set(n.get() + 1));
    let mut out = Fold {
        asked: HashMap::new(),
        closed: HashMap::new(),
        answers: HashMap::new(),
        relays: HashMap::new(),
        failed: HashMap::new(),
    };
    let text = crate::event_store::journal_text(
        index,
        &[
            "operator_question",
            "operator_question_closed",
            "attention_answer",
            "attention_delivery",
        ],
    );
    for event in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let data = &event["data"];
        if event["type"].as_str() == Some("attention_delivery") {
            if let (Some("failed"), Some(id)) = (data["outcome"].as_str(), data["item_id"].as_str())
            {
                let evidence = data["evidence"].as_str().unwrap_or("its ladder gave up");
                out.failed.insert(id.to_string(), evidence.to_string());
            }
            continue;
        }
        if event["type"].as_str() == Some("attention_answer") {
            // A superseded row never answers (the seam wrote it as a marker,
            // or it carries a relay).
            let Some(id) = data["item_id"].as_str().map(str::to_string) else {
                continue;
            };
            if data.get(RELAY_REFUSED).is_some() {
                drop_withdrawals(out.relays.entry(id).or_default());
            } else if data["superseded"].as_bool() != Some(true) {
                out.answers.insert(id, event);
            } else if let Ok(relay) = Relay::deserialize(&data["relay"]) {
                out.relays.entry(id).or_default().push(relay);
            }
            continue;
        }
        let Some(qid) = data["question_id"].as_str().map(str::to_string) else {
            continue;
        };
        let map = match event["type"].as_str() {
            Some("operator_question") => &mut out.asked,
            Some("operator_question_closed") => &mut out.closed,
            _ => continue,
        };
        // The newest row wins: a ladder climb re-appends its question.
        map.insert(qid, event);
    }
    out
}

/// How many rungs a question row climbed.
fn climbs(event: &Value) -> usize {
    event["data"]["via"].as_array().map_or(0, Vec::len)
}

/// What the other side compares: the climbs, then the stamp. The top lead
/// keeps a row with a new stamp each beat and no climb, and a copy that missed
/// the stamp reads as a row nobody holds.
type Revision = (usize, Option<i64>);

fn revision(event: &Value) -> Revision {
    let ts = event.pointer("/ts").and_then(Value::as_str);
    (
        climbs(event),
        ts.and_then(crate::event_store::parse_rfc3339_ms),
    )
}

const REVISION_SQL: &str = "CAST(COALESCE(json_array_length(record, '$.data.via'), 0) AS TEXT), \
COALESCE(json_extract(record, '$.ts'), '')";

/// The [`REVISION_SQL`] pair of a primary row, from column `at` on.
fn primary_revision(row: &[SqlValue], at: usize) -> Revision {
    let text = |i: usize| row.get(i).and_then(SqlValue::text).unwrap_or_default();
    (
        text(at).parse().unwrap_or(0),
        crate::event_store::parse_rfc3339_ms(text(at + 1)),
    )
}

fn is_own(event: &Value, machine: &str) -> bool {
    event["data"]["origin_machine"]
        .as_str()
        .is_none_or(|m| m.is_empty() || m == machine)
}

fn close_reason(close: &Value) -> String {
    let data = &close["data"];
    match (
        data["reason"].as_str().filter(|r| !r.is_empty()),
        data["answer"].as_str(),
    ) {
        (Some(reason), _) => reason.to_string(),
        (None, Some(answer)) => format!("answered: {answer}"),
        (None, None) => "closed".to_string(),
    }
}

/// What one beat did: the status file's body.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Beat {
    pub published: usize,
    pub copied: usize,
    pub closed: usize,
    pub answers_published: usize,
    pub answers_applied: usize,
    pub answers_refused: usize,
    pub refusals_reported: usize,
    /// Shots this beat shipped to the primary, and ask-time copies that no
    /// longer read from this machine's disk. A missing shot is counted,
    /// never silent.
    pub images_published: usize,
    pub images_missing: usize,
    /// Shots a copied question landed on this machine's disk.
    pub images_materialized: usize,
    pub peer_hosts: Vec<String>,
}

/// One beat: publish this machine's questions and closes, pull the peers',
/// publish answers this machine recorded for copies, apply answers recorded
/// for this machine's questions, tell the user which of this machine's answers
/// the asking machine refused, then drop rows past the retention.
pub(crate) fn beat(remote: &Remote, me: &Host) -> Result<Beat, String> {
    if me.machine.is_empty() {
        return Err("no machine id; the question bus needs one".into());
    }
    let mut local = fold(&me.index());
    let published = publish(remote, me, &local)?;
    let (images_published, images_missing) = publish_images(remote, me, &local)?;
    let (copied, closed, images_materialized, peer_hosts) = pull(remote, me, &local)?;
    // Only a step that wrote the journal invalidates the fold.
    if copied + closed > 0 {
        local = fold(&me.index());
    }
    let answers_published = publish_answers(remote, me, &local)?;
    let (answers_applied, refused_now) = apply_answers(remote, me, &local)?;
    if answers_applied > 0 {
        local = fold(&me.index());
    }
    let answers_refused = refused_now + refuse_failed_doors(remote, me, &local)?;
    let refusals_reported = report_refusals(remote, me)?;
    remote.execute(
        &format!("DELETE FROM fleet_question WHERE closed_at < {NOW} - ?"),
        &[SqlValue::Integer(RETAIN_SECS)],
    )?;
    remote.execute(
        &format!(
            "DELETE FROM fleet_question_answer WHERE COALESCE(applied_at, created_at) < {NOW} - ?"
        ),
        &[SqlValue::Integer(RETAIN_SECS)],
    )?;
    remote.execute(
        "DELETE FROM fleet_question_image WHERE NOT EXISTS (\
SELECT 1 FROM fleet_question f WHERE f.machine_id = fleet_question_image.machine_id \
AND f.question_id = fleet_question_image.question_id)",
        &[],
    )?;
    Ok(Beat {
        published,
        copied,
        closed,
        answers_published,
        answers_applied,
        answers_refused,
        refusals_reported,
        images_published,
        images_missing,
        images_materialized,
        peer_hosts,
    })
}

/// One read of the primary's open rows for this machine decides the writes,
/// so a quiet beat sends one statement; the writes ride one transaction.
fn publish(remote: &Remote, me: &Host, local: &Fold) -> Result<usize, String> {
    let reply = remote.execute(
        &format!(
            "SELECT question_id, {REVISION_SQL} FROM fleet_question \
WHERE machine_id = ? AND closed_at IS NULL"
        ),
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let on_primary: HashMap<&str, Revision> = reply
        .rows
        .iter()
        .filter_map(|r| Some((r.first()?.text()?, primary_revision(r, 1))))
        .collect();
    let mine = SqlValue::Text(me.machine.clone());
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for (qid, event) in local.asked.iter().filter(|(_, e)| is_own(e, &me.machine)) {
        let id = SqlValue::Text(qid.clone());
        let published = on_primary.get(qid.as_str()).copied();
        let mut record = event.clone();
        if let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) {
            data.insert(TAKES_RULING.into(), json!(true));
        }
        if local.closed.get(qid).is_none() && published.is_some_and(|old| old < revision(event)) {
            steps.push((
                "UPDATE fleet_question SET record = ? \
WHERE machine_id = ? AND question_id = ? AND closed_at IS NULL"
                    .to_string(),
                vec![SqlValue::Text(record.to_string()), mine.clone(), id.clone()],
            ));
            continue;
        }
        match (local.closed.get(qid), published.is_some()) {
            (None, false) => steps.push((
                format!(
                    "INSERT OR IGNORE INTO fleet_question \
(machine_id, question_id, host, record, opened_at) VALUES (?, ?, ?, ?, {NOW})"
                ),
                vec![
                    mine.clone(),
                    id,
                    SqlValue::Text(me.host.clone()),
                    SqlValue::Text(record.to_string()),
                ],
            )),
            (Some(close), true) => steps.push((
                format!(
                    "UPDATE fleet_question SET closed_at = {NOW}, close_reason = ? \
WHERE machine_id = ? AND question_id = ? AND closed_at IS NULL"
                ),
                vec![SqlValue::Text(close_reason(close)), mine.clone(), id],
            )),
            _ => {}
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("publish: {error}"))?;
    }
    Ok(steps.len())
}

/// Publish the shots of this machine's own open questions: the ask-time
/// copies live only on this machine's disk, so a peer can never judge the
/// paint until the primary holds the bytes. One metadata read decides the
/// writes, so a quiet beat sends nothing. Returns (shipped, missing).
fn publish_images(remote: &Remote, me: &Host, local: &Fold) -> Result<(usize, usize), String> {
    let reply = remote.execute(
        "SELECT question_id, seq FROM fleet_question_image WHERE machine_id = ?",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let shipped: HashSet<(String, i64)> = reply
        .rows
        .iter()
        .filter_map(|r| {
            let qid = r.first()?.text()?;
            match r.get(1)? {
                SqlValue::Integer(seq) => Some((qid.to_string(), *seq)),
                _ => None,
            }
        })
        .collect();
    let mine = SqlValue::Text(me.machine.clone());
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    let mut missing = 0;
    for (qid, event) in local.asked.iter().filter(|(_, e)| is_own(e, &me.machine)) {
        if local.closed.contains_key(qid) {
            continue;
        }
        let Some(images) = event["data"]["images"].as_array() else {
            continue;
        };
        for (i, img) in images.iter().enumerate() {
            let Some(path) = img.as_str() else { continue };
            let seq = i as i64;
            if shipped.contains(&(qid.clone(), seq)) {
                continue;
            }
            let name = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match std::fs::read(path) {
                Ok(bytes) => steps.push((
                    "INSERT OR IGNORE INTO fleet_question_image \
(machine_id, question_id, seq, name, bytes) VALUES (?, ?, ?, ?, ?)"
                        .to_string(),
                    vec![
                        mine.clone(),
                        SqlValue::Text(qid.clone()),
                        SqlValue::Integer(seq),
                        SqlValue::Text(name),
                        SqlValue::Blob(bytes),
                    ],
                )),
                Err(_) => missing += 1,
            }
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("publish_images: {error}"))?;
    }
    Ok((steps.len(), missing))
}

/// Publish answers this machine recorded on copies of peer questions: one
/// `fleet_question_answer` row per copy answer, written only by the machine
/// that answered. One metadata read decides the writes, so a quiet beat
/// sends nothing.
fn publish_answers(remote: &Remote, me: &Host, local: &Fold) -> Result<usize, String> {
    let reply = remote.execute(
        "SELECT question_id FROM fleet_question_answer WHERE machine_id = ?",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let on_primary: HashSet<&str> = reply
        .rows
        .iter()
        .filter_map(|r| r.first()?.text())
        .collect();
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for (id, event) in &local.answers {
        // Only answers on copies publish: the origin applies an answer to
        // its own question locally, through the door, and never publishes.
        let Some(asked) = local.asked.get(id) else {
            continue;
        };
        let Some(origin_machine) = peer_origin(asked) else {
            continue;
        };
        if on_primary.contains(id.as_str()) {
            continue;
        }
        // The apply half reads these two from the record: the copy's origin
        // id (stamped on the question beside origin_machine at pull time),
        // and this machine as the answering host.
        let Some(origin_id) = asked["data"]["origin_question_id"].as_str() else {
            continue;
        };
        if !event.get("data").map(|d| d.is_object()).unwrap_or(false) {
            continue;
        }
        let mut record = event.clone();
        record["data"]["origin_question_id"] = json!(origin_id);
        record["data"]["host"] = json!(me.host.clone());
        steps.push(answer_insert(me, id, origin_machine, &record));
    }
    for (id, relays) in &local.relays {
        let Some(asked) = local.asked.get(id) else {
            continue;
        };
        let (Some(origin_machine), Some(origin_id)) = (
            peer_origin(asked),
            asked
                .pointer("/data/origin_question_id")
                .and_then(Value::as_str),
        ) else {
            continue;
        };
        // A copy that already closed here has nothing left to send.
        if local.closed.contains_key(id) {
            continue;
        }
        for relay in relays {
            let key = relay_key(relay, id);
            if on_primary.contains(key.as_str()) {
                continue;
            }
            let record = json!({"type": "question_relay", "data": {
                "relay_of": origin_id, "host": me.host, "relay": relay}});
            steps.push(answer_insert(me, &key, origin_machine, &record));
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("publish_answers: {error}"))?;
    }
    Ok(steps.len())
}

/// One carrier row this machine writes for a copy of `origin_machine`'s
/// question.
fn answer_insert(
    me: &Host,
    key: &str,
    origin_machine: &str,
    record: &Value,
) -> (String, Vec<SqlValue>) {
    (
        format!(
            "INSERT OR IGNORE INTO fleet_question_answer \
(machine_id, question_id, origin_machine, answer_host, record, created_at) \
VALUES (?, ?, ?, ?, ?, {NOW})"
        ),
        vec![
            SqlValue::Text(me.machine.clone()),
            SqlValue::Text(key.to_string()),
            SqlValue::Text(origin_machine.to_string()),
            SqlValue::Text(me.host.clone()),
            SqlValue::Text(record.to_string()),
        ],
    )
}

/// What the asking machine did with one carried answer.
enum Applied {
    /// The row is in this machine's journal, now or from a beat whose stamp
    /// never reached the primary.
    Done,
    /// The answer can never apply; the answering machine hears why.
    Refused(String),
    /// The write failed; the row retries next beat.
    Retry(String),
}

fn apply_one(me: &Host, local: &Fold, answerer: &str, record: &Value) -> Applied {
    const EARLIER: &str = "an earlier answer won";
    let Some(origin_id) = record["data"]["origin_question_id"].as_str() else {
        return Applied::Refused("the answer row names no question".into());
    };
    let own = local.asked.get(origin_id);
    if !own.is_some_and(|event| is_own(event, &me.machine)) {
        return Applied::Refused("this machine no longer holds the question".into());
    }
    if let Some(won) = local.answers.get(origin_id) {
        return if won["data"]["attested_by"].as_str() == Some(answerer) {
            Applied::Done
        } else {
            Applied::Refused(EARLIER.into())
        };
    }
    if let Some(close) = local.closed.get(origin_id) {
        return Applied::Refused(format!("it closed first: {}", close_reason(close)));
    }
    let answer = record_to_answer(record);
    // Notes ride beside an option pick: the record's words field carries
    // them, so the re-recorded row holds both.
    let notes = match answer {
        crate::attention_file::FileAnswer::Option(_) => record
            .pointer("/data/words")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|w| !w.is_empty()),
        _ => None,
    };
    let answerer_host = record["data"]["host"].as_str().unwrap_or(answerer);
    // This machine RECEIVED the answer: the machine that gave it minted the
    // ruling under the id its board showed, and the decisions share delivers
    // that row here. Minting again would record one answer as two decisions
    // in one store, so the seam skips the law row on this lane.
    match crate::attention_arm::append_answer_row_stamped(
        &me.home,
        origin_id,
        &format!("peer:{answerer_host}"),
        &answer,
        notes,
        "sink",
        "question_bus",
        answerer,
        None,
        crate::attention_arm::Lane::Elsewhere,
    ) {
        Ok((_, false)) => Applied::Done,
        Ok((_, true)) => Applied::Refused(EARLIER.into()),
        Err(e) => Applied::Retry(e),
    }
}

/// The origin's half: apply each peer answer to its own question through the
/// same seam a local mux answer takes, then stamp `applied_at` so the row is
/// applied exactly once. An answer that can never apply stamps `refused`
/// instead, so the answering machine can tell the user. A failed write retries
/// until `APPLY_PATIENCE_SECS`, then refuses. Returns (applied, refused).
fn apply_answers(remote: &Remote, me: &Host, local: &Fold) -> Result<(usize, usize), String> {
    let reply = remote.execute(
        &format!(
            "SELECT machine_id, question_id, CAST({NOW} - created_at AS TEXT) \
FROM fleet_question_answer \
WHERE origin_machine = ? AND applied_at IS NULL AND refused IS NULL \
ORDER BY question_id"
        ),
        &[SqlValue::Text(me.machine.clone())],
    )?;
    if reply.rows.is_empty() {
        return Ok((0, 0));
    }
    // A row addressed here means this machine asked, so an empty fold is a
    // failed read (the journal read degrades to empty), never a lost question.
    if local.asked.is_empty() {
        return Ok((0, 0));
    }
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    let (mut applied, mut refused) = (0usize, 0usize);
    for row in &reply.rows {
        let text = |i: usize| row.get(i).and_then(SqlValue::text);
        let (Some(answerer), Some(copy_id)) = (text(0), text(1)) else {
            continue;
        };
        // The record rides a second read, one row at a time: a full table of
        // records in one reply crosses the primary's reply limit.
        let Some(record) = fetch_answer_record(remote, answerer, copy_id)? else {
            continue;
        };
        // The carrier row's machine_id is the answerer, not the origin: a
        // stamp must match the insert keys.
        let keys = vec![
            SqlValue::Text(answerer.to_string()),
            SqlValue::Text(copy_id.to_string()),
        ];
        // `chat:` sorts before `withdraw:`, so the user's chat answer
        // applies before a withdrawal of the same question.
        let outcome = match split_key(copy_id) {
            (_, true) => apply_relay(me, answerer, &record),
            (_, false) => apply_one(me, local, answerer, &record),
        };
        let why = match outcome {
            Applied::Done => {
                applied += 1;
                steps.push((
                    format!(
                        "UPDATE fleet_question_answer SET applied_at = {NOW} \
WHERE machine_id = ? AND question_id = ?"
                    ),
                    keys,
                ));
                continue;
            }
            Applied::Refused(why) => why,
            Applied::Retry(error) => {
                let age: i64 = text(2).and_then(|t| t.parse().ok()).unwrap_or(0);
                if age < APPLY_PATIENCE_SECS {
                    eprintln!("question-bus: apply {copy_id}: {error}");
                    continue;
                }
                format!("it could not record the answer: {error}")
            }
        };
        refused += 1;
        steps.push(refusal_step(why, keys));
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("apply_answers: {error}"))?;
    }
    Ok((applied, refused))
}

/// The origin's half for a relay: re-read the journal, since an earlier row
/// of this beat may have closed the question, then close it through this
/// machine's own door. A chat answer records as unproven with the user's
/// quote, because the relay row travels through stores a worker can write; a
/// withdrawal closes with no answer.
#[allow(clippy::indexing_slicing)]
fn apply_relay(me: &Host, answerer: &str, record: &Value) -> Applied {
    let data = &record["data"];
    let (Some(origin_id), Ok(relay)) = (
        data["relay_of"].as_str(),
        Relay::deserialize(&data["relay"]),
    ) else {
        return Applied::Refused("the relay row names no question".into());
    };
    let host = data["host"].as_str().unwrap_or(answerer);
    let by = format!("peer:{host}");
    let now = fold(&me.index());
    let Some(question) = now
        .asked
        .get(origin_id)
        .filter(|event| is_own(event, &me.machine))
    else {
        return Applied::Refused("this machine no longer holds the question".into());
    };
    if let Some(close) = now.closed.get(origin_id) {
        return if close.pointer("/data/closed_by").and_then(Value::as_str) == Some(by.as_str()) {
            Applied::Done
        } else {
            Applied::Refused(format!("it closed first: {}", close_reason(close)))
        };
    }
    if now.answers.contains_key(origin_id) {
        return Applied::Refused("an earlier answer won".into());
    }
    let mut req = peer_request(me, origin_id, question, &by);
    match relay {
        Relay::Chat {
            answer,
            quote,
            decided_by,
            relayed_by,
        } => {
            req.answer = Some(answer.clone());
            req.provenance = json!({"decided_by": decided_by, "authority_source": "chat_attested",
                "attested_by": "user in chat", "relayed_by": relayed_by, "quote": quote});
            let result = crate::question_clear::run_clear(&req);
            if result.closed.is_empty() {
                let why = result.lines.first().cloned().unwrap_or_default();
                return match result.exit_code {
                    1 => Applied::Retry(why),
                    _ => Applied::Refused(why),
                };
            }
            for delivery in &result.deliveries {
                eprintln!("question-bus: {}", (me.deliver)(delivery, &answer));
            }
            Applied::Done
        }
        Relay::Withdraw {
            reason,
            expired,
            duplicate_of,
            ruling,
            ..
        } => {
            // Run here too, on this machine's own row and rules: the sender
            // read a copy.
            if let Some(read) = &ruling {
                if *read != ruled_digest(&question["data"]) {
                    return Applied::Refused("the question changed since it was read".into());
                }
                if crate::question_clear::denied_class(question).is_some()
                    || crate::question_ladder::needs_user_here(&question["data"])
                {
                    return Applied::Refused("only the user rules this question".into());
                }
            }
            let asker = crate::question_intake::str_field(question, "session_id");
            if let Some(asker) = asker.filter(|session| expired && (me.asker_live)(session)) {
                return Applied::Refused(format!("its asker {asker} is live and still owns it"));
            }
            let reason = format!("{reason} (on {host})");
            // This machine can hold the twin as a copy, under its stored id.
            let twin = duplicate_of.map(|twin| {
                now.asked
                    .keys()
                    .find(|id| crate::numbers::canonical(id) == twin)
                    .cloned()
                    .unwrap_or(twin)
            });
            let closed = crate::question_clear::withdraw_for_peer(
                &req,
                origin_id,
                question,
                &reason,
                twin,
                ruling.is_some(),
            );
            match closed {
                Ok(notice) => {
                    if let Some(notice) = notice {
                        eprintln!("question-bus: {}", (me.deliver)(&notice, ""));
                    }
                    Applied::Done
                }
                Err(error) => Applied::Retry(error.0),
            }
        }
    }
}

/// The clear request the origin runs for a relayed act on its own question.
/// The default caller carries no session, so this daemon never acts as an
/// agent. The relay proves no user, so an answer records as unproven.
fn peer_request(
    me: &Host,
    qid: &str,
    question: &Value,
    by: &str,
) -> crate::question_clear::ClearRequest {
    let cwd = question
        .pointer("/data/cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| me.root.clone());
    crate::question_clear::ClearRequest {
        ids: vec![qid.to_string()],
        answer: None,
        cap: crate::question_intake::QUESTION_CAP,
        provenance: json!({}),
        closed_by: Some(by.to_string()),
        closed_via_succession: None,
        ground: None,
        caller: Some(crate::question_clear::ClearCaller::default()),
        home: Some(me.home.clone()),
        proven: false,
        journal_path: crate::paths::events_path(&cwd),
        index_path: me.index(),
        decisions_path: me.root.join("decisions.jsonl"),
        graph: me.graph.clone(),
        repo_root: cwd,
    }
}

fn refusal_step(why: String, keys: Vec<SqlValue>) -> (String, Vec<SqlValue>) {
    let mut params = vec![SqlValue::Text(why)];
    params.extend(keys);
    (
        "UPDATE fleet_question_answer SET refused = ? WHERE machine_id = ? AND question_id = ?"
            .to_string(),
        params,
    )
}

/// An applied answer can still lose at this machine's door: the attention
/// arm's clear refuses it until its ladder gives up, and the question stays
/// open. That failed delivery row is the refusal the answering machine never
/// sees on its own. A failure on a closed question is a failed wake, and the
/// answer stands. Reads the primary only when such a ladder exists.
fn refuse_failed_doors(remote: &Remote, me: &Host, local: &Fold) -> Result<usize, String> {
    if local.failed.keys().all(|id| local.closed.contains_key(id)) {
        return Ok(0);
    }
    let reply = remote.execute(
        "SELECT machine_id, question_id FROM fleet_question_answer \
WHERE origin_machine = ? AND applied_at IS NOT NULL AND refused IS NULL",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for row in &reply.rows {
        let text = |i: usize| row.get(i).and_then(SqlValue::text);
        let (Some(answerer), Some(copy)) = (text(0), text(1)) else {
            continue;
        };
        let origin_id = copy.rsplit_once('@').map_or(copy, |(id, _)| id);
        let Some(evidence) = local.failed.get(origin_id) else {
            continue;
        };
        if !local.closed.contains_key(origin_id) {
            let keys = vec![
                SqlValue::Text(answerer.to_string()),
                SqlValue::Text(copy.to_string()),
            ];
            steps.push(refusal_step(evidence.clone(), keys));
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("refuse_failed_doors: {error}"))?;
    }
    Ok(steps.len())
}

/// The answering machine's half: one notice per refused answer, stamped only
/// after it lands, so a failed notice retries and a landed one never repeats.
fn report_refusals(remote: &Remote, me: &Host) -> Result<usize, String> {
    let mine = SqlValue::Text(me.machine.clone());
    let reply = remote.execute(
        "SELECT question_id, refused FROM fleet_question_answer \
WHERE machine_id = ? AND refused IS NOT NULL AND reported_at IS NULL",
        std::slice::from_ref(&mine),
    )?;
    let mut reported = 0;
    for row in &reply.rows {
        let text = |i: usize| row.get(i).and_then(SqlValue::text);
        let (Some(copy), Some(why)) = (text(0), text(1)) else {
            continue;
        };
        let (key, (copy, relayed)) = (copy, split_key(copy));
        let (origin_id, host) = copy
            .rsplit_once('@')
            .unwrap_or((copy, "the asking machine"));
        let withdrawal = relayed && key.starts_with("withdraw:");
        if withdrawal {
            // An agent's act: the session that withdrew hears, never the user.
            mark_relay(&me.index(), copy, RELAY_REFUSED).map_err(|error| error.0)?;
            tell_withdrawer(remote, me, key, copy, host, why).map_err(|error| error.0)?;
        } else {
            let title = format!("Your answer to {copy} did not apply");
            let body = format!(
                "{host} did not take your answer to {copy}: {why}. If it is still open, answer \
{origin_id} on {host}."
            );
            // A failed notice can hold its 15 s bound, so the rest wait a beat.
            if !(me.notify)(&title, &body) {
                break;
            }
        }
        // A refused withdrawal leaves no carrier row, so the next one's key is
        // free.
        let done = if withdrawal {
            "DELETE FROM fleet_question_answer WHERE machine_id = ? AND question_id = ?".to_string()
        } else {
            format!(
                "UPDATE fleet_question_answer SET reported_at = {NOW} \
WHERE machine_id = ? AND question_id = ?"
            )
        };
        remote.execute(&done, &[mine.clone(), SqlValue::Text(key.to_string())])?;
        reported += 1;
    }
    Ok(reported)
}

/// Tell the session whose withdrawal the asking machine refused. A record
/// that names no session is logged, since no one else acted.
fn tell_withdrawer(
    remote: &Remote,
    me: &Host,
    key: &str,
    copy: &str,
    host: &str,
    why: &str,
) -> Result<(), crate::backlog::api::ApiError> {
    let by = fetch_answer_record(remote, &me.machine, key)
        .map_err(crate::backlog::api::ApiError)?
        .and_then(|record| Relay::deserialize(record.pointer("/data/relay")?).ok())
        .and_then(|relay| match relay {
            Relay::Withdraw { by_session, .. } => by_session,
            Relay::Chat { .. } => None,
        });
    let Some(session) = by else {
        eprintln!("question-bus: {host} refused the withdrawal of {copy}: {why}");
        return Ok(());
    };
    let notice = crate::question_clear::Delivery {
        qid: copy.to_string(),
        question: String::new(),
        asker: session.clone(),
        session_id: Some(session),
        decision_id: String::new(),
        from_user: false,
        caveat: None,
        body: Some(format!(
            "{host} did not take your withdrawal of {copy}: {why}. The question stays open."
        )),
    };
    eprintln!("question-bus: {}", (me.deliver)(&notice, ""));
    Ok(())
}

/// The answer row's record, one row at a time under the reply limit.
fn fetch_answer_record(
    remote: &Remote,
    answerer: &str,
    copy_id: &str,
) -> Result<Option<Value>, String> {
    let reply = remote.execute(
        "SELECT record FROM fleet_question_answer WHERE machine_id = ? AND question_id = ?",
        &[
            SqlValue::Text(answerer.into()),
            SqlValue::Text(copy_id.into()),
        ],
    )?;
    let text = reply.rows.first().and_then(|r| r.first()?.text());
    Ok(text.and_then(|t| serde_json::from_str(t).ok()))
}

/// Map a copy answer record back to the answer kind the seam writes.
fn record_to_answer(record: &Value) -> crate::attention_file::FileAnswer {
    let data = &record["data"];
    if data["delegate"].as_bool() == Some(true) {
        return crate::attention_file::FileAnswer::Delegate;
    }
    if data["done"].as_bool() == Some(true) {
        return crate::attention_file::FileAnswer::Done;
    }
    if let Some(n) = data["option"].as_u64() {
        return crate::attention_file::FileAnswer::Option(n as u32);
    }
    crate::attention_file::FileAnswer::Words(data["words"].as_str().unwrap_or_default().to_string())
}

/// A copy's local id. A number is one question on every machine, so it
/// stands alone. Any other id takes its host, so a fixed id two machines
/// both use (`provider-cap:<lane>`) stays two questions here.
pub(crate) fn copy_id(qid: &str, host: &str) -> String {
    if crate::numbers::is_label_key(qid) {
        return qid.to_string();
    }
    format!("{qid}@{host}")
}

/// Copy new peer questions in, close copies their origin closed, and close
/// copies whose origin row is gone (closed and aged out while this machine
/// was away: an origin never deletes an open row). Returns (copied, closed,
/// materialized shots, peer hosts seen).
fn pull(
    remote: &Remote,
    me: &Host,
    local: &Fold,
) -> Result<(usize, usize, usize, Vec<String>), String> {
    let reply = remote.execute(
        &format!(
            "SELECT machine_id, question_id, host, closed_at, close_reason, {REVISION_SQL} \
FROM fleet_question WHERE machine_id != ?"
        ),
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let index = me.index();
    let mut seen: HashSet<String> = HashSet::new();
    let mut hosts: Vec<String> = Vec::new();
    let (mut copied, mut closed) = (0, 0);
    let mut images_materialized = 0;
    for row in &reply.rows {
        let text = |i: usize| row.get(i).and_then(SqlValue::text).unwrap_or_default();
        let (machine, qid, host) = (text(0), text(1), text(2));
        let open = row.get(3).is_none_or(|v| *v == SqlValue::Null);
        let id = copy_id(qid, host);
        if !hosts.iter().any(|h| h == host) {
            hosts.push(host.to_string());
        }
        let published = primary_revision(row, 5);
        let local_copy = local.asked.get(&id);
        // A number has no host tail: a peer's row under the number of a
        // question asked here never amends or closes it.
        if local_copy.is_some_and(|row| is_own(row, &me.machine)) {
            seen.insert(id);
            continue;
        }
        let stale = local_copy.is_some_and(|copy| revision(copy) < published);
        // A copy whose bytes never landed here retries: one small record
        // read per beat, and it stops once every shot exists locally.
        let needs_images = local_copy.is_some_and(|copy| {
            copy["data"]["origin_images"].is_array()
                && copy["data"]["images"].as_array().is_some_and(|imgs| {
                    imgs.iter()
                        .any(|p| p.as_str().is_some_and(|s| !Path::new(s).exists()))
                })
        });
        if open && (stale || !local.asked.contains_key(&id) || needs_images) {
            // The record rides a second read, one row at a time: a full
            // table of records in one reply crosses the primary's reply limit.
            let Some(mut record) = fetch_record(remote, machine, qid)? else {
                continue;
            };
            images_materialized += materialize_images(remote, me, machine, qid, &id, &mut record);
            // A retry that changed nothing appends nothing: the journal
            // would otherwise grow one row per beat while a shot stays
            // missing.
            let unchanged = needs_images && local_copy.is_some_and(|prev| *prev == record);
            if !unchanged {
                if let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) {
                    data.insert("question_id".into(), json!(id));
                    data.insert("origin_question_id".into(), json!(qid));
                    data.insert("origin_machine".into(), json!(machine));
                    data.insert("host".into(), json!(host));
                }
                crate::provider_cap::append_questions_row(&index, &record)?;
                copied += 1;
                wake_if_ours(me, &id, local_copy, &record);
            }
        } else if !open && local.asked.contains_key(&id) && !local.closed.contains_key(&id) {
            let reason = format!("closed on {host}: {}", text(4));
            crate::provider_cap::append_questions_row(&index, &peer_close(&id, &reason, host))?;
            drop_copy_files(me, &id);
            closed += 1;
        }
        seen.insert(id);
    }
    for (id, event) in &local.asked {
        if is_own(event, &me.machine) || local.closed.contains_key(id) || seen.contains(id) {
            continue;
        }
        let host = event["data"]["host"].as_str().unwrap_or("its machine");
        let reason = format!("gone from {host}");
        crate::provider_cap::append_questions_row(&index, &peer_close(id, &reason, host))?;
        drop_copy_files(me, id);
        closed += 1;
    }
    hosts.sort();
    Ok((copied, closed, images_materialized, hosts))
}

/// Wake the lead of this machine a copied row newly names. The asking
/// machine cannot reach it.
#[allow(clippy::indexing_slicing)]
fn wake_if_ours(me: &Host, id: &str, before: Option<&Value>, record: &Value) {
    let data = &record["data"];
    let rung = &data["rung"];
    let holder = crate::question_ladder::holder(data);
    if rung["machine"].as_str() != Some(me.machine.as_str())
        || holder.is_none()
        || before.is_some_and(|row| crate::question_ladder::holder(&row["data"]) == holder)
    {
        return;
    }
    let question = data["question"].as_str().unwrap_or("");
    (me.wake)(rung, id, data["node"].as_str(), question);
}

fn fetch_record(remote: &Remote, machine: &str, qid: &str) -> Result<Option<Value>, String> {
    let reply = remote.execute(
        "SELECT record FROM fleet_question WHERE machine_id = ? AND question_id = ?",
        &[SqlValue::Text(machine.into()), SqlValue::Text(qid.into())],
    )?;
    let text = reply.rows.first().and_then(|r| r.first()?.text());
    Ok(text.and_then(|t| serde_json::from_str(t).ok()))
}

/// Write a copied question's shots onto this machine's disk under
/// copy-id-prefixed names, and point the copy's `images` at them, so every
/// local reader (the projection, the viewer, the board row) reads files
/// that exist here. A shot whose bytes the primary lacks keeps its origin
/// path: the vault re-root may still rescue it. Returns how many landed.
fn materialize_images(
    remote: &Remote,
    me: &Host,
    origin_machine: &str,
    qid: &str,
    copy: &str,
    record: &mut Value,
) -> usize {
    let Some(images) = record["data"]["images"].as_array() else {
        return 0;
    };
    if images.is_empty() {
        return 0;
    }
    let screens = crate::state_layout::place_dir(&me.root, "screens")
        .unwrap_or_else(|| me.root.join("screens"));
    if std::fs::create_dir_all(&screens).is_err() {
        return 0;
    }
    let origin: Vec<Value> = images.clone();
    let mut landed = 0;
    let mut remapped: Vec<Value> = Vec::with_capacity(images.len());
    // One read per shot: a question's bytes together can cross the
    // primary's reply limit, the way fetch_record reads one row at a time.
    for (i, img) in images.iter().enumerate() {
        let fallback = img.as_str().unwrap_or_default().to_string();
        let fetched = remote.execute(
            "SELECT name, bytes FROM fleet_question_image \
WHERE machine_id = ? AND question_id = ? AND seq = ?",
            &[
                SqlValue::Text(origin_machine.into()),
                SqlValue::Text(qid.into()),
                SqlValue::Integer(i as i64),
            ],
        );
        let local = fetched.ok().and_then(|reply| {
            let row = reply.rows.first()?;
            let name = row.first()?.text()?;
            let SqlValue::Blob(bytes) = row.get(1)? else {
                return None;
            };
            let dest = screens.join(format!("{copy}-{}-{name}", i + 1));
            std::fs::write(&dest, bytes).ok()?;
            let abs = std::fs::canonicalize(&dest).unwrap_or(dest);
            Some(abs.to_string_lossy().into_owned())
        });
        match local {
            Some(path) => {
                landed += 1;
                remapped.push(json!(path));
            }
            None => remapped.push(json!(fallback)),
        }
    }
    if let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) {
        data.insert("origin_images".into(), json!(origin));
        data.insert("images".into(), Value::Array(remapped));
    }
    landed
}

/// Delete a copy's materialized screenshots, in the placed folder and the
/// legacy one it drains: the copy closed, so nothing here reads its files
/// any more.
fn drop_copy_files(me: &Host, copy: &str) {
    let prefix = format!("{copy}-");
    let placed = crate::state_layout::place_dir(&me.root, "screens");
    for dir in placed.into_iter().chain([me.root.join("screens")]) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn peer_close(qid: &str, reason: &str, host: &str) -> Value {
    json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "operator_question_closed",
        "source": "daemon",
        "data": {"question_id": qid, "reason": reason, "closed_by": format!("peer:{host}")},
    })
}

/// The board reads as out of step this long after the last finished beat.
const LAG_SECS: i64 = 600;

fn status_dir(root: &Path) -> PathBuf {
    root.join("state").join("question_bus")
}

/// What the status file says about the beats, typed for its reader.
#[derive(Deserialize, Default)]
struct Status {
    #[serde(default)]
    at: i64,
    /// When the last beat that finished did so.
    #[serde(default)]
    ok_at: Option<i64>,
    /// The first failed beat, while none has finished.
    #[serde(default)]
    failed_at: Option<i64>,
    #[serde(default)]
    last_error: Option<String>,
}

impl Status {
    fn read(root: &Path) -> Self {
        std::fs::read_to_string(status_dir(root).join("status.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// A file from before `ok_at` still dates a beat that carried no error.
    fn finished_at(&self) -> Option<i64> {
        self.ok_at
            .or_else(|| (self.last_error.is_none() && self.at > 0).then_some(self.at))
    }

    /// When the failures began, as far back as the file knows. A file from
    /// before `failed_at` holds only its last beat.
    fn failing_since(&self) -> Option<i64> {
        self.failed_at.or((self.at > 0).then_some(self.at))
    }
}

/// The line every list of questions prints while this machine exchanges none
/// with the others. A daemon whose store check fails never reaches the bus,
/// so the age of the last finished beat is the only sign. `None` while the bus
/// beats, and on a machine with no shared store.
pub(crate) fn lag_line(questions: &Path) -> Option<String> {
    if matches!(crate::store_remote::configured(), Ok(None)) {
        return None;
    }
    let pull = i64::try_from(crate::mail_arm::pull_interval().as_secs()).unwrap_or(LAG_SECS);
    lag_at(
        questions.parent()?,
        &fno_mail::address::normalize_host(&crate::claims::hostname()),
        chrono::Utc::now().timestamp(),
        LAG_SECS.max(pull.saturating_mul(3)),
    )
}

fn lag_at(root: &Path, host: &str, now: i64, limit: i64) -> Option<String> {
    let status = Status::read(root);
    let local = |at: i64| {
        chrono::DateTime::from_timestamp(at, 0)
            .map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"))
    };
    let since = match status.finished_at() {
        Some(at) if now - at <= limit => return None,
        Some(at) => local(at).map(|at| format!("since {at}")),
        None => status
            .failing_since()
            .and_then(local)
            .map(|at| format!("since before {at}")),
    };
    let since = since.unwrap_or_else(|| "at all yet".to_string());
    Some(format!(
        "Board not synced on {host} {since}. Questions asked on other machines can be missing."
    ))
}

/// `state/question_bus/status.json`: the done probe reads `at` and
/// `peer_hosts`, and [`lag_line`] reads `ok_at` and `failed_at`.
fn write_status(me: &Host, outcome: &Result<Beat, String>) {
    let dir = status_dir(&me.root);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = match outcome {
        Ok(b) => {
            json!({"at": at, "ok_at": at, "published": b.published, "images_missing": b.images_missing,
            "peer_hosts": b.peer_hosts,
            "answers_refused": b.answers_refused, "refusals_reported": b.refusals_reported,
            "last_error": null})
        }
        Err(e) => {
            let prior = Status::read(&me.root);
            let ok_at = prior.finished_at();
            let failed_at = match ok_at {
                Some(_) => None,
                None => prior.failing_since().or(i64::try_from(at).ok()),
            };
            json!({"at": at, "ok_at": ok_at, "failed_at": failed_at,
            "published": 0, "peer_hosts": [], "last_error": e})
        }
    };
    let tmp = dir.join("status.json.tmp");
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("status.json"));
    }
}

/// One beat inside the mail arm's off-loop task, so it shares that arm's
/// cadence (`agents.remote.pull_interval_secs`), its one-in-flight gate and
/// its `store.remote_url` check.
pub fn tick(remote: &Remote) {
    static SCHEMA: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let me = Host::live();
    let outcome = crate::mail_bus::once_ok(&SCHEMA, || ensure_schema(remote))
        .and_then(|()| beat(remote, &me));
    crate::mail_bus::say_on_change(
        &LAST,
        "question-bus",
        outcome.as_ref().err().map(String::as_str),
    );
    match &outcome {
        Ok(b) if b.copied + b.closed > 0 => {
            eprintln!("question-bus: copied {} closed {}", b.copied, b.closed)
        }
        _ => {}
    }
    if let Ok(b) = &outcome {
        if b.answers_refused + b.refusals_reported > 0 {
            eprintln!(
                "question-bus: refused {} reported {}",
                b.answers_refused, b.refusals_reported
            );
        }
    }
    write_status(&me, &outcome);
}

#[cfg(test)]
#[path = "question_bus_tests.rs"]
mod tests;
