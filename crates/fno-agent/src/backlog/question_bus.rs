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
//! A row applies only when its sending machine's proof opens against the
//! confirmed pins ([`crate::question_proof`]). A row that does not open
//! changes nothing and waits, and each machine rewrites its own rows from its
//! own journal until they carry a current proof.
//!
//! The shots ride a third carrier, `fleet_question_image`: the ask machine's
//! beat ships each `--image` file's bytes to the primary, and a peer's beat
//! writes them under copy-id-prefixed names in its own screens dir, so a
//! copy's `images` always name files that exist on the reading machine.

use crate::machine_key::{MachineKey, Trusted};
use crate::question_proof::{self, Held, Waiting};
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

const ADDED_COLUMNS: [(&str, &str, &str); 6] = [
    (
        "fleet_question_answer",
        "refused",
        "ALTER TABLE fleet_question_answer ADD COLUMN refused TEXT",
    ),
    (
        "fleet_question_answer",
        "reported_at",
        "ALTER TABLE fleet_question_answer ADD COLUMN reported_at INTEGER",
    ),
    (
        "fleet_question_answer",
        "proof",
        "ALTER TABLE fleet_question_answer ADD COLUMN proof TEXT",
    ),
    (
        "fleet_question_answer",
        "stamp_proof",
        "ALTER TABLE fleet_question_answer ADD COLUMN stamp_proof TEXT",
    ),
    (
        "fleet_question",
        "proof",
        "ALTER TABLE fleet_question ADD COLUMN proof TEXT",
    ),
    (
        "fleet_question_image",
        "proof",
        "ALTER TABLE fleet_question_image ADD COLUMN proof TEXT",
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
    for table in [
        "fleet_question_answer",
        "fleet_question",
        "fleet_question_image",
    ] {
        let reply = remote.execute(
            &format!("SELECT name FROM pragma_table_info('{table}')"),
            &[],
        )?;
        let present: HashSet<&str> = reply
            .rows
            .iter()
            .filter_map(|r| r.first()?.text())
            .collect();
        for (_, column, alter) in ADDED_COLUMNS.iter().filter(|added| added.0 == table) {
            if !present.contains(column) {
                match remote.execute(alter, &[]) {
                    Err(e) if !e.contains("duplicate column name") => return Err(e),
                    _ => {}
                }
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
            host: crate::name_ledger::local_bus_host(),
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

    /// The machine key in this host's agents home, made on the first use.
    fn key(&self) -> Result<MachineKey, crate::backlog::api::ApiError> {
        let failed = crate::backlog::api::ApiError;
        self.home.ensure_root().map_err(|e| failed(e.to_string()))?;
        MachineKey::load_or_create(&crate::machine_key::key_path(self.home.root())).map_err(failed)
    }

    fn pins(&self) -> PathBuf {
        crate::machine_key::pins_path(self.home.root())
    }

    /// The proof of `fields` as a `kind` row from this machine.
    fn seal(&self, key: &MachineKey, kind: &str, fields: &[Value]) -> String {
        question_proof::seal(key, &self.host, kind, fields)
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
    /// Rows that did not apply, and the notices already sent about them.
    pub waiting: Vec<Waiting>,
    pub noticed: Vec<String>,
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
    let view = crate::machine_key::trusted(&me.pins()).map_err(|error| error.0)?;
    announce_confirmed(me, &view);
    let mut held: Vec<Held> = Vec::new();
    let (copied, closed, images_materialized, peer_hosts) =
        pull(remote, me, &local, &view, &mut held)?;
    // Only a step that wrote the journal invalidates the fold.
    if copied + closed > 0 {
        local = fold(&me.index());
    }
    let answers_published = publish_answers(remote, me, &local)?;
    let (answers_applied, refused_now) = apply_answers(remote, me, &local, &view, &mut held)?;
    if answers_applied > 0 {
        local = fold(&me.index());
    }
    let answers_refused = refused_now + refuse_failed_doors(remote, me, &local)?;
    let refusals_reported = report_refusals(remote, me, &local, &view, &mut held)?;
    let waiting = question_proof::waiting(&held);
    let noticed = notice_waiting(me, &waiting);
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
        waiting,
        noticed,
    })
}

/// Tell the user once which pinned machines the first read confirmed.
fn announce_confirmed(me: &Host, view: &Trusted) {
    let hosts = view.unannounced();
    if hosts.is_empty() {
        return;
    }
    let names: Vec<&str> = hosts.iter().map(|h| question_proof::shown(h)).collect();
    let body = format!(
        "Question rows are now accepted from these pinned machines: {}. To remove one, run \
         \"fno-agent mail-remote key forget <host>\".",
        names.join(", ")
    );
    if (me.notify)("Machines confirmed for questions", &body) {
        if let Err(e) = crate::machine_key::announced(&me.pins()) {
            eprintln!("question-bus: {}", e.0);
        }
    }
}

/// One notice per reason that waits, remembered in the status file so a
/// restart does not repeat it. Returns the reasons the user has heard.
fn notice_waiting(me: &Host, waiting: &[Waiting]) -> Vec<String> {
    let heard = read_status(&me.index()).noticed;
    let mut told = Vec::new();
    // A failed notice can hold its 15 s bound, so the rest wait a beat.
    let mut failed = false;
    for w in waiting {
        if !heard.contains(&w.key) {
            if failed || !(me.notify)("Question rows are waiting", &w.line) {
                failed = true;
                continue;
            }
        }
        told.push(w.key.clone());
    }
    told
}

/// One read of this machine's rows on the primary decides the writes, so a
/// quiet beat sends one statement; the writes ride one transaction. A row
/// whose proof is not the one this journal seals to is written again from the
/// journal: nothing read off the store is ever signed.
fn publish(remote: &Remote, me: &Host, local: &Fold) -> Result<usize, String> {
    let key = me.key().map_err(|error| error.0)?;
    let labels = crate::mail_arm::held_hosts(me.home.root(), &me.host);
    let reply = remote.execute(
        "SELECT question_id, host, CASE WHEN closed_at IS NULL THEN '1' ELSE '0' END, proof \
FROM fleet_question WHERE machine_id = ?",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let on_primary: HashMap<&str, (&str, bool, &str)> = reply
        .rows
        .iter()
        .filter_map(|r| {
            let text = |i: usize| r.get(i).and_then(SqlValue::text).unwrap_or_default();
            Some((r.first()?.text()?, (text(1), text(2) == "1", text(3))))
        })
        .collect();
    let mine = SqlValue::Text(me.machine.clone());
    let mut steps: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for (qid, event) in local.asked.iter().filter(|(_, e)| is_own(e, &me.machine)) {
        let id = SqlValue::Text(qid.clone());
        let mut record = event.clone();
        if let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) {
            data.insert(TAKES_RULING.into(), json!(true));
        }
        let record = record.to_string();
        let reason = local.closed.get(qid).map(close_reason);
        let published = on_primary.get(qid.as_str()).copied();
        if reason.is_some() && published.is_none() {
            continue;
        }
        // A renamed machine keeps the label its copies were named under.
        let host = match published {
            Some((host, _, _)) if labels.iter().any(|label| label == host) => host.to_string(),
            _ => me.host.clone(),
        };
        let proof = me.seal(
            &key,
            "question",
            &[
                json!(me.machine),
                json!(qid),
                json!(host),
                json!(record),
                json!(reason),
            ],
        );
        match published {
            None => steps.push((
                format!(
                    "INSERT OR IGNORE INTO fleet_question \
(machine_id, question_id, host, record, opened_at, proof) VALUES (?, ?, ?, ?, {NOW}, ?)"
                ),
                vec![
                    mine.clone(),
                    id,
                    SqlValue::Text(host),
                    SqlValue::Text(record),
                    SqlValue::Text(proof),
                ],
            )),
            // The row follows the journal, open or closed.
            Some((_, open, have)) if have != proof || open == reason.is_some() => {
                let mut params = vec![
                    SqlValue::Text(host),
                    SqlValue::Text(record),
                    SqlValue::Text(proof),
                ];
                let close = match reason {
                    Some(reason) => {
                        params.push(SqlValue::Text(reason));
                        format!(", close_reason = ?, closed_at = COALESCE(closed_at, {NOW})")
                    }
                    None => ", close_reason = NULL, closed_at = NULL".to_string(),
                };
                params.extend([mine.clone(), id]);
                steps.push((
                    format!(
                        "UPDATE fleet_question SET host = ?, record = ?, proof = ?{close} \
WHERE machine_id = ? AND question_id = ?"
                    ),
                    params,
                ));
            }
            Some(_) => {}
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("publish: {error}"))?;
    }
    Ok(steps.len())
}

/// The fields a shot's proof covers.
fn shot_fields(machine: &str, qid: &str, seq: i64, name: &str, bytes: &[u8]) -> [Value; 5] {
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    [
        json!(machine),
        json!(qid),
        json!(seq),
        json!(name),
        json!(digest),
    ]
}

/// Publish the shots of this machine's own open questions: the ask-time
/// copies live only on this machine's disk, so a peer can never judge the
/// paint until the primary holds the bytes. One metadata read decides the
/// writes, so a quiet beat sends nothing. Returns (shipped, missing).
fn publish_images(remote: &Remote, me: &Host, local: &Fold) -> Result<(usize, usize), String> {
    let key = me.key().map_err(|error| error.0)?;
    let public = key.public_key();
    let reply = remote.execute(
        "SELECT question_id, seq, proof FROM fleet_question_image WHERE machine_id = ?",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let shipped: HashSet<(String, i64)> = reply
        .rows
        .iter()
        .filter_map(|r| {
            let qid = r.first()?.text()?;
            // A shot under another key or label, or with none, is sealed again.
            let proof: Value = serde_json::from_str(r.get(2)?.text()?).ok()?;
            if proof.pointer("/key").and_then(Value::as_str) != Some(public.as_str())
                || proof.pointer("/signer").and_then(Value::as_str) != Some(me.host.as_str())
            {
                return None;
            }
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
                Ok(bytes) => {
                    let proof = me.seal(
                        &key,
                        "shot",
                        &shot_fields(&me.machine, qid, seq, &name, &bytes),
                    );
                    steps.push((
                        "INSERT OR REPLACE INTO fleet_question_image \
(machine_id, question_id, seq, name, bytes, proof) VALUES (?, ?, ?, ?, ?, ?)"
                            .to_string(),
                        vec![
                            mine.clone(),
                            SqlValue::Text(qid.clone()),
                            SqlValue::Integer(seq),
                            SqlValue::Text(name),
                            SqlValue::Blob(bytes),
                            SqlValue::Text(proof),
                        ],
                    ));
                }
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
    let key = me.key().map_err(|error| error.0)?;
    let reply = remote.execute(
        "SELECT question_id, proof, \
CASE WHEN applied_at IS NULL AND refused IS NULL THEN '1' ELSE '0' END \
FROM fleet_question_answer WHERE machine_id = ?",
        &[SqlValue::Text(me.machine.clone())],
    )?;
    let on_primary: HashMap<&str, (&str, bool)> = reply
        .rows
        .iter()
        .filter_map(|r| {
            let text = |i: usize| r.get(i).and_then(SqlValue::text).unwrap_or_default();
            Some((r.first()?.text()?, (text(1), text(2) == "1")))
        })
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
        let published = on_primary.get(id.as_str()).copied();
        steps.extend(answer_write(
            me,
            &key,
            id,
            origin_machine,
            &record,
            published,
        ));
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
            let carrier = relay_key(relay, id);
            let record = json!({"type": "question_relay", "data": {
                "relay_of": origin_id, "host": me.host, "relay": relay}});
            let published = on_primary.get(carrier.as_str()).copied();
            steps.extend(answer_write(
                me,
                &key,
                &carrier,
                origin_machine,
                &record,
                published,
            ));
        }
    }
    if !steps.is_empty() {
        remote
            .transaction(&steps)
            .map_err(|(_, error)| format!("publish_answers: {error}"))?;
    }
    Ok(steps.len())
}

/// The write of one carrier row this machine owes for a copy of
/// `origin_machine`'s question: an insert, or a pending row sealed again.
fn answer_write(
    me: &Host,
    key: &MachineKey,
    carrier: &str,
    origin_machine: &str,
    record: &Value,
    published: Option<(&str, bool)>,
) -> Option<(String, Vec<SqlValue>)> {
    let record = record.to_string();
    let proof = me.seal(
        key,
        "answer",
        &[
            json!(me.machine),
            json!(carrier),
            json!(origin_machine),
            json!(me.host),
            json!(record),
        ],
    );
    let values = [origin_machine, me.host.as_str(), &record, &proof]
        .map(|text| SqlValue::Text(text.to_string()));
    let keys = [me.machine.as_str(), carrier].map(|text| SqlValue::Text(text.to_string()));
    match published {
        None => Some((
            format!(
                "INSERT OR IGNORE INTO fleet_question_answer \
(origin_machine, answer_host, record, proof, machine_id, question_id, created_at) \
VALUES (?, ?, ?, ?, ?, ?, {NOW})"
            ),
            values.into_iter().chain(keys).collect(),
        )),
        Some((have, true)) if have != proof => Some((
            "UPDATE fleet_question_answer SET origin_machine = ?, answer_host = ?, record = ?, \
proof = ? WHERE machine_id = ? AND question_id = ?"
                .to_string(),
            values.into_iter().chain(keys).collect(),
        )),
        Some(_) => None,
    }
}

/// One carrier row as one read returns it: what is verified is what applies.
struct CarrierRow {
    origin_machine: String,
    answer_host: String,
    record: String,
    proof: Option<String>,
    created_at: String,
    refused: String,
    stamp_proof: Option<String>,
    applied: bool,
}

impl CarrierRow {
    fn answer_fields(&self, answerer: &str, carrier: &str) -> [Value; 5] {
        [
            json!(answerer),
            json!(carrier),
            json!(self.origin_machine),
            json!(self.answer_host),
            json!(self.record),
        ]
    }

    /// The fields a refusal stamp's proof covers: bound to this record and
    /// the time the row was written, so it fits no later row.
    fn stamp_fields(&self, answerer: &str, carrier: &str, why: &str) -> [Value; 6] {
        use sha2::{Digest, Sha256};
        let digest: String = Sha256::digest(self.record.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        [
            json!(answerer),
            json!(carrier),
            json!(self.origin_machine),
            json!(digest),
            json!(self.created_at),
            json!(why),
        ]
    }
}

fn fetch_carrier(
    remote: &Remote,
    answerer: &str,
    carrier: &str,
) -> Result<Option<CarrierRow>, String> {
    let reply = remote.execute(
        "SELECT origin_machine, answer_host, record, proof, CAST(created_at AS TEXT), refused, \
stamp_proof, CASE WHEN applied_at IS NULL THEN '0' ELSE '1' END \
FROM fleet_question_answer WHERE machine_id = ? AND question_id = ?",
        &[
            SqlValue::Text(answerer.into()),
            SqlValue::Text(carrier.into()),
        ],
    )?;
    Ok(reply.rows.first().map(|r| {
        let optional = |i: usize| r.get(i).and_then(SqlValue::text).map(str::to_string);
        let text = |i: usize| optional(i).unwrap_or_default();
        CarrierRow {
            origin_machine: text(0),
            answer_host: text(1),
            record: text(2),
            proof: optional(3),
            created_at: text(4),
            refused: text(5),
            stamp_proof: optional(6),
            applied: text(7) == "1",
        }
    }))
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

/// A refusal stands only under this machine's own stamp. Sealing the same
/// fields gives the same text, so any other stamp is cleared and the row is
/// taken up again.
fn retake_refusals(
    remote: &Remote,
    me: &Host,
    key: &MachineKey,
) -> Result<(), crate::backlog::api::ApiError> {
    let failed = crate::backlog::api::ApiError;
    let reply = remote
        .execute(
            "SELECT machine_id, question_id FROM fleet_question_answer \
WHERE origin_machine = ? AND refused IS NOT NULL AND reported_at IS NULL",
            &[SqlValue::Text(me.machine.clone())],
        )
        .map_err(failed)?;
    for row in &reply.rows {
        let text = |i: usize| row.get(i).and_then(SqlValue::text);
        let (Some(answerer), Some(carrier)) = (text(0), text(1)) else {
            continue;
        };
        let Some(carried) = fetch_carrier(remote, answerer, carrier).map_err(failed)? else {
            continue;
        };
        let fields = carried.stamp_fields(answerer, carrier, &carried.refused);
        if carried.stamp_proof.as_deref() == Some(me.seal(key, "refusal", &fields).as_str()) {
            continue;
        }
        remote
            .execute(
                "UPDATE fleet_question_answer SET refused = NULL, stamp_proof = NULL \
WHERE machine_id = ? AND question_id = ?",
                &[answerer, carrier].map(|text| SqlValue::Text(text.to_string())),
            )
            .map_err(failed)?;
    }
    Ok(())
}

/// The origin's half: apply each peer answer to its own question through the
/// same seam a local mux answer takes, then stamp `applied_at` so the row is
/// applied exactly once. An answer that can never apply stamps `refused`
/// instead, so the answering machine can tell the user. A failed write retries
/// until `APPLY_PATIENCE_SECS`, then refuses. Returns (applied, refused).
fn apply_answers(
    remote: &Remote,
    me: &Host,
    local: &Fold,
    view: &Trusted,
    held: &mut Vec<Held>,
) -> Result<(usize, usize), String> {
    let key = me.key().map_err(|error| error.0)?;
    retake_refusals(remote, me, &key).map_err(|error| error.0)?;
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
        let Some(carried) = fetch_carrier(remote, answerer, copy_id)? else {
            continue;
        };
        // This read decides, not the list.
        if carried.origin_machine != me.machine || carried.applied || !carried.refused.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&carried.record) else {
            continue;
        };
        let named = record
            .pointer("/data/host")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Err(why) = question_proof::open(
            view,
            carried.proof.as_deref(),
            "answer",
            &carried.answer_fields(answerer, copy_id),
            &[&carried.answer_host, named],
        ) {
            held.push(why);
            continue;
        }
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
        steps.push(refusal_step(me, &key, &carried, answerer, copy_id, why));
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

fn refusal_step(
    me: &Host,
    key: &MachineKey,
    carried: &CarrierRow,
    answerer: &str,
    carrier: &str,
    why: String,
) -> (String, Vec<SqlValue>) {
    let proof = me.seal(
        key,
        "refusal",
        &carried.stamp_fields(answerer, carrier, &why),
    );
    (
        "UPDATE fleet_question_answer SET refused = ?, stamp_proof = ? \
WHERE machine_id = ? AND question_id = ?"
            .to_string(),
        [why.as_str(), &proof, answerer, carrier]
            .map(|text| SqlValue::Text(text.to_string()))
            .into(),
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
            let Some(carried) = fetch_carrier(remote, answerer, copy)? else {
                continue;
            };
            let key = me.key().map_err(|error| error.0)?;
            steps.push(refusal_step(
                me,
                &key,
                &carried,
                answerer,
                copy,
                evidence.clone(),
            ));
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
fn report_refusals(
    remote: &Remote,
    me: &Host,
    local: &Fold,
    view: &Trusted,
    held: &mut Vec<Held>,
) -> Result<usize, String> {
    let mine = SqlValue::Text(me.machine.clone());
    let reply = remote.execute(
        "SELECT question_id FROM fleet_question_answer \
WHERE machine_id = ? AND refused IS NOT NULL AND reported_at IS NULL",
        std::slice::from_ref(&mine),
    )?;
    let mut reported = 0;
    for row in &reply.rows {
        let Some(key) = row.first().and_then(SqlValue::text) else {
            continue;
        };
        let Some(carried) = fetch_carrier(remote, &me.machine, key)? else {
            continue;
        };
        let (copy, relayed) = split_key(key);
        // Only the machine that asked may say its question refused this.
        let asked = local.asked.get(copy);
        let origin_host = asked
            .and_then(|q| q.pointer("/data/host"))
            .and_then(Value::as_str);
        let why = carried.refused.as_str();
        let opened = question_proof::open(
            view,
            carried.stamp_proof.as_deref(),
            "refusal",
            &carried.stamp_fields(&me.machine, key, why),
            &origin_host.into_iter().collect::<Vec<_>>(),
        );
        if let Err(why) = opened {
            held.push(why);
            continue;
        }
        let (origin_id, host) = copy
            .rsplit_once('@')
            .unwrap_or((copy, "the asking machine"));
        let withdrawal = relayed && key.starts_with("withdraw:");
        if withdrawal {
            // An agent's act: the session that withdrew hears, never the user.
            mark_relay(&me.index(), copy, RELAY_REFUSED).map_err(|error| error.0)?;
            tell_withdrawer(me, &carried.record, copy, host, why);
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
fn tell_withdrawer(me: &Host, record: &str, copy: &str, host: &str, why: &str) {
    let by = serde_json::from_str::<Value>(record)
        .ok()
        .and_then(|record| Relay::deserialize(record.pointer("/data/relay")?).ok())
        .and_then(|relay| match relay {
            Relay::Withdraw { by_session, .. } => by_session,
            Relay::Chat { .. } => None,
        });
    let Some(session) = by else {
        eprintln!("question-bus: {host} refused the withdrawal of {copy}: {why}");
        return;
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
    view: &Trusted,
    held: &mut Vec<Held>,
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
        let listed_open = row.get(3).is_none_or(|v| *v == SqlValue::Null);
        let id = copy_id(qid, host);
        if !hosts.iter().any(|h| h == host) {
            hosts.push(host.to_string());
        }
        // A row that waits still counts as seen: its copy is not gone.
        seen.insert(id.clone());
        let published = primary_revision(row, 5);
        let local_copy = local.asked.get(&id);
        // A number has no host tail: a peer's row under the number of a
        // question asked here never amends or closes it.
        if local_copy.is_some_and(|row| is_own(row, &me.machine)) {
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
        let wants_copy = listed_open && (stale || local_copy.is_none() || needs_images);
        let wants_close = !listed_open && local_copy.is_some() && !local.closed.contains_key(&id);
        if !wants_copy && !wants_close {
            continue;
        }
        // The list only says a row needs a look.
        let verified = verified_row(remote, view, held, local_copy, machine, qid, &id);
        let Some(peer) = verified.map_err(|error| error.0)? else {
            continue;
        };
        let host = peer.host.as_str();
        match &peer.close_reason {
            None => {
                let Ok(mut record) = serde_json::from_str::<Value>(&peer.record) else {
                    continue;
                };
                // The verified record's revision decides: newer, or the same
                // one while its shots are retried.
                let verified = revision(&record);
                if local_copy.is_some_and(|copy| {
                    let have = revision(copy);
                    verified < have || (verified == have && !needs_images)
                }) {
                    continue;
                }
                images_materialized += materialize_images(
                    remote,
                    me,
                    view,
                    held,
                    machine,
                    qid,
                    &id,
                    host,
                    &mut record,
                );
                stamp_copy(&mut record, &id, qid, machine, host);
                // A retry that changed nothing appends nothing: the journal
                // would otherwise grow one row per beat while a shot stays
                // missing.
                if !(needs_images && local_copy.is_some_and(|prev| *prev == record)) {
                    crate::provider_cap::append_questions_row(&index, &record)?;
                    copied += 1;
                    wake_if_ours(me, &id, local_copy, &record);
                }
            }
            Some(why) if local_copy.is_some() && !local.closed.contains_key(&id) => {
                let reason = format!("closed on {host}: {why}");
                crate::provider_cap::append_questions_row(&index, &peer_close(&id, &reason, host))?;
                drop_copy_files(me, &id);
                closed += 1;
            }
            Some(_) => {}
        }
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

/// Mark `record` as this machine's copy of another machine's question.
fn stamp_copy(record: &mut Value, id: &str, qid: &str, machine: &str, host: &str) {
    if let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) {
        data.insert("question_id".into(), json!(id));
        data.insert("origin_question_id".into(), json!(qid));
        data.insert("origin_machine".into(), json!(machine));
        data.insert("host".into(), json!(host));
    }
}

/// The question row behind a listed one, read once and verified: what is
/// returned is what applies. `None` for a row that is gone or waits.
fn verified_row(
    remote: &Remote,
    view: &Trusted,
    held: &mut Vec<Held>,
    local_copy: Option<&Value>,
    machine: &str,
    qid: &str,
    id: &str,
) -> Result<Option<PeerRow>, crate::backlog::api::ApiError> {
    let fetched = fetch_row(remote, machine, qid).map_err(crate::backlog::api::ApiError)?;
    let Some(peer) = fetched else {
        return Ok(None);
    };
    if copy_id(qid, &peer.host) != id {
        return Ok(None);
    }
    let known = |field: &str| {
        local_copy
            .and_then(|copy| copy.pointer(field))
            .and_then(Value::as_str)
    };
    let known_host = known("/data/host");
    let named: Vec<&str> = std::iter::once(peer.host.as_str())
        .chain(known_host)
        .collect();
    let mut opened = question_proof::open(
        view,
        peer.proof.as_deref(),
        "question",
        &[
            json!(machine),
            json!(qid),
            json!(peer.host),
            json!(peer.record),
            json!(peer.close_reason),
        ],
        &named,
    );
    if opened.is_ok() && known("/data/origin_machine").is_some_and(|known| known != machine) {
        opened = Err(Held::WrongHost {
            signer: peer.host.clone(),
            host: known_host.unwrap_or_default().to_string(),
        });
    }
    match opened {
        Ok(()) => Ok(Some(peer)),
        Err(why) => {
            held.push(why);
            Ok(None)
        }
    }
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

/// One question row as one read returns it. `close_reason` is `None` while
/// the row is open.
struct PeerRow {
    host: String,
    close_reason: Option<String>,
    record: String,
    proof: Option<String>,
}

fn fetch_row(remote: &Remote, machine: &str, qid: &str) -> Result<Option<PeerRow>, String> {
    let reply = remote.execute(
        "SELECT host, CASE WHEN closed_at IS NULL THEN '1' ELSE '0' END, close_reason, record, \
proof FROM fleet_question WHERE machine_id = ? AND question_id = ?",
        &[SqlValue::Text(machine.into()), SqlValue::Text(qid.into())],
    )?;
    Ok(reply.rows.first().map(|r| {
        let optional = |i: usize| r.get(i).and_then(SqlValue::text).map(str::to_string);
        let text = |i: usize| optional(i).unwrap_or_default();
        PeerRow {
            host: text(0),
            close_reason: (text(1) != "1").then(|| text(2)),
            record: text(3),
            proof: optional(4),
        }
    }))
}

/// Write a copied question's shots onto this machine's disk under
/// copy-id-prefixed names, and point the copy's `images` at them, so every
/// local reader (the projection, the viewer, the board row) reads files
/// that exist here. A shot whose bytes the primary lacks keeps its origin
/// path: the vault re-root may still rescue it. Returns how many landed.
#[allow(clippy::too_many_arguments)]
fn materialize_images(
    remote: &Remote,
    me: &Host,
    view: &Trusted,
    held: &mut Vec<Held>,
    origin_machine: &str,
    qid: &str,
    copy: &str,
    host: &str,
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
            "SELECT name, bytes, proof FROM fleet_question_image \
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
            // A shot with no proof under an opened question is only gone
            // from its machine's disk, so nothing waits on it.
            let proof = row.get(2).and_then(SqlValue::text)?;
            if let Err(why) = question_proof::open(
                view,
                Some(proof),
                "shot",
                &shot_fields(origin_machine, qid, i as i64, name, bytes),
                &[host],
            ) {
                held.push(why);
                return None;
            }
            // A shot is written under a plain file name only.
            if copy.contains(['/', '\\']) || name.contains(['/', '\\']) {
                return None;
            }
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

/// What the status file keeps between beats.
#[derive(Debug, Default, Deserialize)]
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
    #[serde(default)]
    waiting: Vec<Waiting>,
    #[serde(default)]
    noticed: Vec<String>,
}

impl Status {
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

fn status_path(index: &Path) -> PathBuf {
    let root = index.parent().unwrap_or(index);
    root.join("state").join("question_bus").join("status.json")
}

fn read_status(index: &Path) -> Status {
    std::fs::read_to_string(status_path(index))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// One line per thing that waits, as the last landed beat left it.
pub(crate) fn waiting_lines(index: &Path) -> Vec<String> {
    let waiting = read_status(index).waiting;
    waiting.into_iter().map(|w| w.line).collect()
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
        questions,
        &fno_mail::address::normalize_host(&crate::claims::hostname()),
        chrono::Utc::now().timestamp(),
        LAG_SECS.max(pull.saturating_mul(3)),
    )
}

fn lag_at(index: &Path, host: &str, now: i64, limit: i64) -> Option<String> {
    let status = read_status(index);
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
/// `peer_hosts`, and [`lag_line`] reads `ok_at` and `failed_at`. A failed beat
/// keeps what waited.
fn write_status(me: &Host, outcome: &Result<Beat, String>) {
    let path = status_path(&me.index());
    if path
        .parent()
        .is_none_or(|dir| std::fs::create_dir_all(dir).is_err())
    {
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
            "waiting": b.waiting, "noticed": b.noticed, "last_error": null})
        }
        Err(e) => {
            let kept = read_status(&me.index());
            let ok_at = kept.finished_at();
            let failed_at = match ok_at {
                Some(_) => None,
                None => kept.failing_since().or(i64::try_from(at).ok()),
            };
            json!({"at": at, "ok_at": ok_at, "failed_at": failed_at, "published": 0,
                "peer_hosts": [], "waiting": kept.waiting, "noticed": kept.noticed,
                "last_error": e})
        }
    };
    let tmp = path.with_extension("json.tmp");
    let written = std::fs::write(&tmp, body.to_string()).and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        eprintln!("question-bus: status: {e}");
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
