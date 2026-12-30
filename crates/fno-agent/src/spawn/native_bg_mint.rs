//! The roster adopt: registry rows for `claude --bg` sessions the user
//! launched outside fno and that joined fno (`join_marker`). The sweep
//! already reads the harness listing every beat, so a listing row no registry row holds is born there - within one
//! beat of `claude --bg`. Report minting (`native_adopt`) never sees these
//! sessions: a hand launch produces no launch record and no `--agent-self`.
//! Transcript IO runs outside the write lock; the write closure re-decides
//! absence via `session_report::find_row`, so a racing report and this
//! adopt mint one row, never two.

use crate::harness::Harness;
use std::io::BufRead;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::claude_roster::ClaudeAgentsSnapshot;
use crate::events::EventEmitter;
use crate::state::{Lineage, RegistryEntry};
use crate::AgentStatus;

/// Per-beat cap on mint candidates and backfill candidates: a pathological
/// first beat (a claude restart surfacing every historical worker) must not
/// hold the registry write lock minting them all. The rest wait for later
/// beats.
const BUDGET_PER_BEAT: usize = 8;

/// The substrate word for a session claude's own daemon hosts: never
/// `thread`/`pane` (fno-managed lanes), so the convert/portal machinery does
/// not adopt these rows. Documented on `RegistryEntry::substrate`.
const SUBSTRATE: &str = "native-bg";

/// The `start_source` basis for a roster-minted row.
const START_SOURCE: &str = "claude-agents-listing";

/// The lineage reason every roster birth carries: the site names why it
/// cannot name a parent.
const LINEAGE_REASON: &str =
    "adopted from the claude agents listing: no launch record named this session";

pub(crate) fn mint_missing_native_bg(
    home: &crate::paths::AgentsHome,
    listing: &ClaudeAgentsSnapshot,
    emitter: &EventEmitter,
) -> usize {
    // An Unknown union still carries every root that parsed (a partial
    // read). Minting from present rows is a presence read, which stays
    // sound there; only absence checks need a full Known.
    let rows = match listing {
        ClaudeAgentsSnapshot::Known { rows, .. } | ClaudeAgentsSnapshot::Unknown { rows, .. } => {
            rows
        }
    };
    if rows.is_empty() {
        return 0;
    }
    // A broken registry is the sweep's own failure (it already reports it);
    // this pass degrades to a no-op rather than piling a second error on.
    let Ok(registry) = crate::daemon::load_registry_asserted(&home.registry_json()) else {
        return 0;
    };
    let entries = registry.entries;

    let heals: Vec<_> = rows
        .iter()
        .filter(|row| row.has_live_process(listing.carries_pids()))
        .filter(|row| {
            entries.iter().any(|e| {
                e.harness_kind() == Harness::Claude
                    && e.mux.is_none()
                    && (e.short_id == row.short_id || e.harness_session_id == row.session_id)
                    && (e.short_id != row.short_id
                        || e.harness_session_id != row.session_id
                        || (e.pid.is_none() && row.pid.is_some())
                        || row.session_id.as_ref().is_some_and(|session| {
                            e.transcript_path
                                .as_deref()
                                .and_then(|p| Path::new(p).file_name())
                                .and_then(|p| p.to_str())
                                != Some(format!("{session}.jsonl").as_str())
                        }))
            })
        })
        .filter_map(|row| {
            row.session_id.as_ref().map(|session| {
                (
                    row.clone(),
                    session.clone(),
                    find_transcript_for(row, session),
                )
            })
        })
        .take(BUDGET_PER_BEAT)
        .collect();

    // Pre-lock work: transcript facts for absent listing rows, and node fills
    // for rows born before their transcript existed. The write closure
    // re-decides both under the lock.
    let mut prepared = Vec::new();
    // (child, parent, child pid): a `/clear` successor of a stopped session
    // takes its row, never a new one.
    let mut forks: Vec<(String, String, Option<u32>)> = Vec::new();
    let mut deferred = false;
    // State alone lies: a died session keeps its last `working`/`blocked`
    // row with no pid. A listing that carries pids makes the missing pid a
    // death witness, so liveness runs through `has_live_process`.
    let carries_pids = listing.carries_pids();
    for row in rows.iter().filter(|r| r.has_live_process(carries_pids)) {
        if prepared.len() + forks.len() >= BUDGET_PER_BEAT {
            deferred = true;
            break;
        }
        let session: &str = row
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&row.short_id);
        // Two-key dedup, the same shape liveness_sweep's find() runs: a row
        // keyed only by its short id still holds this session.
        let held_by_short = entries.iter().any(|e| e.short_id == row.short_id);
        if held_by_short
            || crate::session_report::find_row(&entries, "claude", session, None).is_some()
        {
            continue;
        }
        if crate::native_adopt::superseded(&entries, session) {
            continue;
        }
        let parent = find_transcript_for(row, session).and_then(|transcript| {
            crate::session_lineage::dead_held_parent(
                &entries,
                session,
                &transcript,
                &crate::session_lineage::running,
            )
        });
        if let Some(parent) = parent {
            forks.push((session.to_string(), parent, row.pid));
            continue;
        }
        // Only a session whose join cause is a law trigger (user law D2402: a
        // /fno: skill other than using-fno, a prompt naming one, /fno:fno-me,
        // or spawn birth), or one a launch record names, is adopted; the
        // listing then only rescues a row that went missing.
        let record = crate::launch_record::claimed_edge(home.root(), session);
        if record.is_none()
            && crate::join_marker::adoption_trigger(home.root(), "claude", session).is_none()
        {
            continue;
        }
        let transcript = find_transcript_for(row, session);
        let (node, model) = transcript_facts(transcript.as_deref());
        prepared.push(prepare_row(
            row,
            session,
            transcript,
            node,
            model,
            record.as_ref(),
        ));
    }

    // A row an earlier beat birthed with no parent: the launch record its
    // child claimed still names the spawner. The mail-hold register can win
    // the birth race and write the child's row first with no origin and no
    // substrate; both minters then skip the held session, so the record is
    // the only witness left. Without it the reaper keeps the row as not-spawn
    // for the process's whole life. A spawn-door mint whose ambient capture
    // found nothing (a claude shell carries no identity markers) is in the
    // same boat: origin=spawn with an empty edge and the record is the
    // witness, so it is revisited here too.
    let mut parented: Vec<(String, crate::launch_record::Record)> = Vec::new();
    for e in entries.iter().filter(|e| {
        e.harness_kind() == Harness::Claude
            && match e.origin.as_deref() {
                Some("adopted") => e.substrate.as_deref() == Some(SUBSTRATE),
                None | Some("spawn") => true,
                Some(_) => false,
            }
            && (e
                .spawned_by_session
                .as_deref()
                .unwrap_or_default()
                .is_empty()
                || unseated(e))
    }) {
        if parented.len() >= BUDGET_PER_BEAT {
            deferred = true;
            break;
        }
        let Some(session) = e.harness_session_id.as_deref() else {
            continue;
        };
        if let Some(record) = crate::launch_record::claimed_edge(home.root(), session) {
            parented.push((session.to_string(), record));
        }
    }

    let mut backfills: Vec<(String, String)> = Vec::new();
    for e in entries.iter().filter(|e| {
        e.harness_kind() == Harness::Claude
            && e.substrate.as_deref() == Some(SUBSTRATE)
            && e.node.is_none()
    }) {
        if backfills.len() >= BUDGET_PER_BEAT {
            deferred = true;
            break;
        }
        let session = e
            .harness_session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&e.short_id);
        if let Some(node) = (match e.transcript_path.as_deref() {
            // A row minted with a transcript path re-reads that file
            // directly; the ambient re-scan is for rows without one (it
            // also misses account roots).
            Some(path) => transcript_facts(Some(Path::new(path))),
            None => transcript_facts(crate::claude_drive::find_transcript(session).as_deref()),
        })
        .0
        {
            backfills.push((session.to_string(), node));
        }
    }

    // The mail-hold register can write `sid[..8]` before any beat mints, and
    // both minters skip a held session: rename it here, or on a later beat.
    let mut renames: Vec<(String, String)> = Vec::new();
    for e in entries
        .iter()
        .filter(|e| e.harness_kind() == Harness::Claude)
    {
        let Some(session) = e.harness_session_id.as_deref() else {
            continue;
        };
        if !named_by_short_id(&e.name, session) {
            continue;
        }
        if renames.len() >= BUDGET_PER_BEAT {
            deferred = true;
            break;
        }
        let record = crate::launch_record::claimed_edge(home.root(), session);
        let handle = crate::identity::canonical_handle(session);
        let listed = rows
            .iter()
            .find(|r| r.short_id == handle)
            .and_then(|r| r.name.as_deref());
        if let Some(name) =
            worker_row_name(session, record.as_ref(), e.node.as_deref(), &e.cwd, listed)
        {
            renames.push((session.to_string(), name));
        }
    }

    // A native row minted before the mint read its record's lane carries the
    // load backfill's first-party default, and the gate counts it on the
    // wrong lane. The claimed record names the lane it launched on. A row
    // with a recorded route was re-routed on purpose and keeps its stamp.
    let default_lane = crate::claude_adopt::first_party_provider("claude");
    let mut relanes: Vec<(String, String)> = Vec::new();
    for e in entries.iter().filter(|e| {
        e.harness_kind() == Harness::Claude
            && e.provider.as_deref() == default_lane
            && e.route_settings_path.as_deref().is_none_or(str::is_empty)
            && crate::spawn_gate::status_is_liveish(&e.status)
    }) {
        if relanes.len() >= BUDGET_PER_BEAT {
            deferred = true;
            break;
        }
        let Some(session) = e.harness_session_id.as_deref() else {
            continue;
        };
        let lane = crate::launch_record::claimed_edge(home.root(), session)
            .as_ref()
            .and_then(crate::native_adopt::record_lane)
            .filter(|lane| Some(lane.as_str()) != default_lane);
        if let Some(lane) = lane {
            relanes.push((session.to_string(), lane));
        }
    }

    let mut born: Vec<Value> = Vec::new();
    let mut filled: Vec<Value> = Vec::new();
    let mut parent_filled: Vec<Value> = Vec::new();
    let mut renamed: Vec<Value> = Vec::new();
    let write = crate::state::update_registry(&home.registry_json(), |r| {
        for (job, session, transcript) in &heals {
            let primary = r.entries.iter().position(|e| {
                e.harness_kind() == Harness::Claude
                    && e.mux.is_none()
                    && e.harness_session_id.as_deref() == Some(session)
            });
            if let Some(i) = primary {
                if r.entries.iter().enumerate().any(|(j, e)| {
                    j != i
                        && crate::register::address_taken(
                            std::slice::from_ref(e),
                            &job.short_id,
                            false,
                        )
                }) {
                    continue;
                }
                if let Some(entry) = r.entries.get_mut(i) {
                    entry.short_id = job.short_id.clone();
                }
            }
            if let Some(i) = crate::claude_adopt::follow_job_session(
                &mut r.entries,
                &job.short_id,
                session,
                transcript.as_ref().and_then(|p| p.to_str()),
            ) {
                if let Some(entry) = r.entries.get_mut(i) {
                    if entry.pid.is_none() {
                        entry.pid = job.pid;
                    }
                }
            }
        }
        for (child, parent, pid) in forks {
            if crate::session_report::find_row(&r.entries, "claude", &child, None).is_none() {
                crate::native_adopt::bind_fork_child(&mut r.entries, &parent, &child, pid);
            }
        }
        for cand in prepared {
            let session = cand
                .harness_session_id
                .clone()
                .or_else(|| cand.claude_session_uuid.clone())
                .unwrap_or_else(|| cand.short_id.clone());
            let held_by_short = r.entries.iter().any(|e| e.short_id == cand.short_id);
            if held_by_short
                || crate::session_report::find_row(&r.entries, "claude", &session, None).is_some()
            {
                continue;
            }
            let mut entry = cand;
            entry.name = crate::native_adopt::unique_name(&r.entries, &entry.name);
            let launch = match entry.origin.as_deref() {
                Some("spawn") => "native",
                _ => "adopted",
            };
            born.push(json!({
                "name": entry.name.clone(),
                "launch": launch,
                "spawned_by_session": entry.spawned_by_session.clone(),
                "spawned_by_harness": entry.spawned_by_harness.clone(),
                "spawned_by_cwd": entry.spawned_by_cwd.clone(),
                "harness_session_id": entry.harness_session_id.clone(),
                "cwd": entry.cwd.clone(),
                "node": entry.node.clone(),
                "pid": entry.pid,
                "model": entry.model.clone(),
            }));
            r.entries.push(entry);
        }
        for (session, node) in backfills {
            let Some(e) = r.entries.iter_mut().find(|e| {
                e.harness_kind() == Harness::Claude
                    && (e.harness_session_id.as_deref() == Some(session.as_str())
                        || e.claude_session_uuid.as_deref() == Some(session.as_str())
                        || session == e.short_id)
            }) else {
                continue;
            };
            if e.node.is_none() {
                e.node = Some(node.clone());
                e.node_basis = Some("first-turn".into());
                filled.push(json!({"name": e.name.clone(), "node": node}));
            }
        }
        for (session, lane) in relanes {
            let Some(e) = r
                .entries
                .iter_mut()
                .find(|e| e.harness_session_id.as_deref() == Some(session.as_str()))
            else {
                continue;
            };
            if e.provider.as_deref() == default_lane {
                e.provider = Some(lane);
            }
        }
        for (session, record) in parented {
            let Some(e) = r.entries.iter_mut().find(|e| {
                e.harness_session_id.as_deref() == Some(session.as_str())
                    && (e
                        .spawned_by_session
                        .as_deref()
                        .unwrap_or_default()
                        .is_empty()
                        || unseated(e))
            }) else {
                continue;
            };
            if e.spawned_by_session
                .as_deref()
                .unwrap_or_default()
                .is_empty()
            {
                let lineage = crate::native_adopt::launcher_lineage(&record);
                e.origin = Some("spawn".into());
                e.spawned_by_session = lineage.session;
                e.spawned_by_harness = lineage.harness;
                e.spawned_by_cwd = lineage.cwd;
                e.lineage_reason = None;
            }
            // The row a racing minter wrote first never learned its lane: a
            // launch the record names is a thread, and a thread row reads its
            // transport key.
            if matches!(e.substrate.as_deref(), None | Some(SUBSTRATE)) {
                e.substrate = Some(crate::launch_record::native_substrate_word("claude").into());
            }
            if e.short_id.is_empty() {
                e.short_id = crate::identity::canonical_handle(&session);
            }
            // The launch's own node outranks one read off the first prompt.
            let mentioned = e.node_basis.as_deref() == Some("first-turn")
                && record.launch.node.is_some()
                && record.node_basis.is_none();
            if e.node.is_none() || mentioned {
                e.node = record.launch.node.clone();
                e.node_basis = record.node_basis.clone();
            }
            parent_filled.push(json!({
                "name": e.name.clone(),
                "spawned_by_session": e.spawned_by_session.clone(),
            }));
        }
        for (session, name) in renames {
            let Some(i) = r.entries.iter().position(|e| {
                e.harness_session_id.as_deref() == Some(session.as_str())
                    && named_by_short_id(&e.name, &session)
            }) else {
                continue;
            };
            let name = crate::native_adopt::unique_name(&r.entries, &name);
            let e = &mut r.entries[i];
            renamed.push(json!({"from": e.name.clone(), "name": name.clone()}));
            // The old label keeps resolving, as `rename_agent` keeps it.
            let old = std::mem::replace(&mut e.name, name);
            e.aliases.push(old);
        }
    });
    if let Err(e) = write {
        // A failed birth write surfaces as an event, never a silent zero:
        // the sweep's own report does not name this pass.
        let _ = emitter.emit("native_bg_mint_failed", &json!({"error": e.to_string()}));
        return 0;
    }
    for b in &born {
        // The birth key set mirrors the report mint's native birth (AC9): a
        // spawned birth's keys are all present, with the listing's values
        // where it observed them and null where it did not.
        let extras = json!({
            "spawn_id": Value::Null,
            "harness_session_id": b["harness_session_id"],
            "cwd": b["cwd"],
            "substrate": SUBSTRATE,
            "pid": b["pid"],
            "launch": b["launch"],
        });
        let lineage = match b["spawned_by_session"].as_str() {
            Some(session) => Lineage::captured((
                Some(session.to_string()),
                b["spawned_by_harness"].as_str().map(str::to_string),
                b["spawned_by_cwd"].as_str().map(str::to_string),
            )),
            None => Lineage::unproven(LINEAGE_REASON),
        };
        let _ = emitter.emit(
            "agent_spawned",
            &crate::spawn_edge::birth_event(
                b["name"].as_str().unwrap_or_default(),
                &lineage,
                extras,
            ),
        );
    }
    for f in &filled {
        let _ = emitter.emit("native_bg_node_backfilled", f);
    }
    for f in &parent_filled {
        let _ = emitter.emit("native_bg_parent_backfilled", f);
    }
    for f in &renamed {
        let _ = emitter.emit("native_bg_renamed", f);
    }
    if deferred {
        let _ = emitter.emit(
            "native_bg_mint_deferred",
            &json!({"budget": BUDGET_PER_BEAT}),
        );
    }
    born.len()
}

/// Transcript discovery that honors the listing row's account: a row read
/// from an isolated account's config dir keeps its transcript under that
/// root, so the ambient scan alone would miss it.
fn find_transcript_for(
    row: &crate::claude_roster::ClaudeAgentRow,
    session: &str,
) -> Option<PathBuf> {
    crate::claude_drive::find_transcript_for_account(session, row.account.as_deref())
        .or_else(|| crate::claude_drive::find_transcript(session))
}

/// One transcript walk, two birth facts: the first user entry's node id and
/// the running model (the last real `message.model`). Both are
/// absence-honest: a missing or unreadable transcript yields `(None, None)`
/// and the row still mints.
fn transcript_facts(path: Option<&Path>) -> (Option<String>, Option<String>) {
    let Some(path) = path else {
        return (None, None);
    };
    let Ok(file) = std::fs::File::open(path) else {
        return (None, None);
    };
    let mut node: Option<String> = None;
    let mut model: Option<String> = None;
    let mut seen_user = false;
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // The launch prompt is the FIRST user entry only: later user turns
        // mention node ids in conversation, and attributing one of those
        // would pin the wrong node on the row.
        if !seen_user && v.get("type").and_then(Value::as_str) == Some("user") {
            seen_user = true;
            node = user_text(&v).and_then(|text| {
                text.split_whitespace()
                    .find(|t| crate::backlog::node_ref::is_wellformed_node_id(t))
                    .map(str::to_string)
            });
        }
        if let Some(m) = v
            .get("message")
            .and_then(|m| m.get("model"))
            .and_then(Value::as_str)
        {
            // A synthetic tail turn is not the running model; the last real
            // one is (the transcript_model precedence).
            if !m.is_empty() && m != crate::resume_pin::SYNTHETIC_MODEL {
                model = Some(m.to_string());
            }
        }
    }
    (node, model)
}

/// The user entry's prompt text: a string content, or the first text block
/// of a block-array content.
fn user_text(v: &Value) -> Option<String> {
    let content = v.get("message")?.get("content")?;
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => blocks.iter().find_map(|b| {
            match (
                b.get("type").and_then(Value::as_str),
                b.get("text").and_then(Value::as_str),
            ) {
                (Some("text"), Some(text)) => Some(text.to_string()),
                _ => None,
            }
        }),
        _ => None,
    }
}

/// The row a listing observation mints. The listing is the evidence: name
/// from `--name`, pid and cwd from the listing, node and model from the
/// transcript. Every field carries its basis; nothing is guessed.
/// An unnamed `claude --bg` job is listed under its prompt, so the listing
/// name is slugged and capped before it becomes a registry name.
fn listing_name_slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

/// A row name that says nothing but the session's short id: the bare handle,
/// its `-N` collision form, or the `t-<short>` fallback.
fn named_by_short_id(name: &str, session: &str) -> bool {
    let handle = crate::identity::canonical_handle(session);
    let tail = name.strip_prefix("t-").unwrap_or(name);
    match tail.strip_prefix(handle.as_str()) {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        None => false,
    }
}

/// A claude worker row's name: the launch record's name (`fno agent spawn
/// --name`), then the `agents.naming.worker` name of its node, then the
/// listing's name (`claude --bg --name`, or the one claude drew). The
/// template outranks the listing so a node worker reads the same however it
/// was launched. `None` when all three are absent or say only the short id.
fn worker_row_name(
    session: &str,
    record: Option<&crate::launch_record::Record>,
    node: Option<&str>,
    cwd: &str,
    listed: Option<&str>,
) -> Option<String> {
    let names = |n: &String| !n.is_empty() && !named_by_short_id(n, session);
    record
        .and_then(|r| r.launch.name.clone())
        .filter(names)
        .or_else(|| {
            let node = node.or_else(|| record.and_then(|r| r.launch.node.as_deref()))?;
            crate::naming::node_worker_name(node, Path::new(cwd), session)
        })
        .or_else(|| listed.map(listing_name_slug).filter(names))
}

/// A spawn row whose lane is unknown (a racing minter wrote it before any
/// seat) or was filed `native-bg` by the sweep, or whose transport key is
/// empty. A record-claimed launch is never one of these once seated.
fn unseated(e: &RegistryEntry) -> bool {
    e.origin.as_deref() != Some("adopted")
        && (matches!(e.substrate.as_deref(), None | Some(SUBSTRATE)) || e.short_id.is_empty())
}

fn prepare_row(
    row: &crate::claude_roster::ClaudeAgentRow,
    session: &str,
    transcript: Option<PathBuf>,
    node: Option<String>,
    model: Option<String>,
    record: Option<&crate::launch_record::Record>,
) -> RegistryEntry {
    let model_basis = model.as_ref().map(|_| "verified".to_string());
    let cwd = row.cwd.clone().unwrap_or_default();
    // The session report that carries the claimed record can die after the
    // claim, so the record is read here too: it names the spawner.
    let (origin, lineage) = match record {
        Some(r) => ("spawn", crate::native_adopt::launcher_lineage(r)),
        None => ("adopted", Lineage::unproven(LINEAGE_REASON)),
    };
    let (node, node_basis) = match record.and_then(|r| Some((r.launch.node.clone()?, r))) {
        Some((launched, r)) => (Some(launched), r.node_basis.clone()),
        None => {
            let basis = node.as_ref().map(|_| "first-turn".to_string());
            (node, basis)
        }
    };
    RegistryEntry {
        name: worker_row_name(session, record, node.as_deref(), &cwd, row.name.as_deref())
            .unwrap_or_else(|| {
                crate::claude_adopt::synthesized_entry_name(session, &row.short_id, None)
            }),
        origin: Some(origin.into()),
        status: AgentStatus::Live,
        short_id: row.short_id.clone(),
        harness: Some("claude".into()),
        substrate: Some(match record {
            Some(_) => crate::launch_record::native_substrate_word("claude").into(),
            None => SUBSTRATE.into(),
        }),
        node,
        node_basis,
        created_at: crate::daemon::now_rfc3339_like(),
        // The listing pid can be a pre-warmed spare in claude's bg daemon,
        // not this session; the row stays pidless and routes by short id.
        pid: None,
        transcript_path: transcript.map(|p| p.display().to_string()),
        start_source: Some(START_SOURCE.into()),
        sandbox_transcript: None,
        cwd: cwd.clone(),
        project_root: cwd,
        claude_session_uuid: row.session_id.clone().filter(|s| !s.is_empty()),
        provider: record.and_then(crate::native_adopt::record_lane),
        requested_model: record.and_then(|r| r.launch.model.clone()),
        requested_provider: record.and_then(crate::native_adopt::record_lane),
        model: model.or_else(|| record.and_then(|r| r.launch.model.clone())),
        model_basis: model_basis.or_else(|| {
            record
                .and_then(|r| r.launch.model.as_ref())
                .map(|_| "requested".to_string())
        }),
        ..RegistryEntry::new(Some(session.to_string()), lineage)
    }
}

#[cfg(test)]
#[path = "native_bg_mint_tests.rs"]
mod tests;
