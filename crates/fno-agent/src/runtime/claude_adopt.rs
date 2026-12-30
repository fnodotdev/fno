//! Transcript reads, the manifest line reader, and the adopted-row registry
//! write for claude workers.
//!
//! The live heal path in `client_commands` mints its rows directly; this module
//! carries what stays shared: the transcript readers (`transcript_stamp`,
//! `transcript_model`, `provider_from_route_settings`), the manifest line
//! reader (`manifest_field`), and `upsert_adopted_row`. The claim helpers
//! (`pty_claim_holder`, `acquire_pty_claim`) answer the `pty:<short_id>`
//! single-writer claim for an adopted session. The claim is anchored to the
//! long-lived holder pid from the first acquire, so it is live from birth.
//! The `session:<uuid>` key routes to the host-global claims root, so two
//! checkouts cannot take separate project-local claims for the same session.

use std::io::BufRead;
use std::path::{Path, PathBuf};

use crate::state::{update_registry, RegistryEntry, StateError};

pub(crate) fn follow_job_session(
    entries: &mut [RegistryEntry],
    job: &str,
    session: &str,
    transcript: Option<&str>,
) -> Option<usize> {
    if job.is_empty() || session.is_empty() {
        return None;
    }
    let mut candidates = entries.iter().enumerate().filter(|(_, e)| {
        e.harness_kind() == crate::harness::Harness::Claude && e.mux.is_none() && e.short_id == job
    });
    let index = candidates.next()?.0;
    if candidates.next().is_some()
        || entries.iter().enumerate().any(|(i, e)| {
            i != index
                && e.harness_kind() == crate::harness::Harness::Claude
                && (e.harness_session_id.as_deref() == Some(session)
                    || e.claude_session_uuid.as_deref() == Some(session))
        })
    {
        return None;
    }
    let row = entries.get_mut(index)?;
    if let Some(old) = row.harness_session_id.clone().filter(|old| old != session) {
        if !row.apply_succession(&old, session) {
            return None;
        }
    } else {
        row.harness_session_id = Some(session.to_string());
    }
    row.claude_session_uuid = Some(session.to_string());
    if let Some(path) = transcript {
        row.transcript_path = Some(path.to_string());
    }
    Some(index)
}

/// The single-writer claim holder for an adopted session: `pty:<short_id>`. The
/// claimed RESOURCE is `session:<uuid>` (the durable session identity); the holder
/// string names WHO holds it. Matches the daemon's interactive-claim holder.
pub fn pty_claim_holder(short_id: &str) -> String {
    format!("pty:{short_id}")
}

/// The registry `name` for an adopted session: `cc-<short_id>`. Stable and
/// derivable from the roster, so re-adopting the same session upserts one row.
pub fn adopted_name(short_id: &str) -> String {
    format!("cc-{short_id}")
}

/// Read the transcript's last filesystem activity before publishing an adopt
/// row. A missing or unreadable transcript is unknown, never "now".
pub fn transcript_activity(session_id: &str) -> Option<(String, u64)> {
    let path = crate::claude_drive::find_transcript(session_id)?;
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .ok()?
        .as_secs();
    let stamp = chrono::DateTime::<chrono::Utc>::from(modified)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Some((stamp, age))
}

/// The adopted row's `last_message_at` stamp: the truth probe's
/// `last_event_at`, the NEWEST TIMESTAMPED transcript entry. The file mtime
/// overstates liveness, never understates it - trailing untimestamped records
/// keep the file young while the conversation is silent - so the
/// mtime reading is only the fallback for a session the probe cannot resolve.
/// The existence question stays on [`transcript_activity`]: a probe that
/// fails to answer must not read as "no transcript".
pub fn transcript_stamp(session_id: &str) -> Option<String> {
    let probed =
        crate::truth_probe::family1_truth_probe(session_id).and_then(|probe| probe.last_event_at);
    transcript_stamp_from_probe(session_id, probed)
}

/// [`transcript_stamp`] with the probe answer injected, so the precedence is
/// unit-testable without shelling the truth probe.
fn transcript_stamp_from_probe(session_id: &str, probed: Option<String>) -> Option<String> {
    probed.or_else(|| transcript_activity(session_id).map(|(stamp, _)| stamp))
}

/// The model the session is actually running, read from its transcript.
/// The LAST `message.model` on the file wins: a session can be switched
/// mid-run, and the most recent value is the only one that answers "what is
/// this worker running now". `None` for a missing/unreadable transcript or a
/// session that has stated no model yet - an absence, never a guess.
pub fn transcript_model(session_id: &str) -> Option<String> {
    let path = crate::claude_drive::find_transcript(session_id)?;
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    let mut model = None;
    for line in reader.lines().map_while(Result::ok) {
        // Parse lazily per line; a transcript is append-only JSONL and the
        // model lives at ["message"]["model"] on assistant entries.
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if let Some(m) = v
            .get("message")
            .and_then(|m| m.get("model"))
            .and_then(|m| m.as_str())
        {
            // A synthetic tail turn is not the running model; the last real
            // one is.
            if !m.is_empty() && m != crate::resume_pin::SYNTHETIC_MODEL {
                model = Some(m.to_string());
            }
        }
    }
    model
}

/// The thread title an adopt names its row after: the transcript's FIRST
/// `summary` entry. `None` for a missing/unreadable transcript or a session
/// that stated no summary yet - the caller falls through to the next naming
/// source, never to a guess.
pub fn transcript_title(session_id: &str) -> Option<String> {
    transcript_title_in(&crate::claude_drive::claude_projects_dir(), session_id)
}

/// The synthesized registry row's display name: the linked node's
/// `agents.naming.worker` name, else the thread title when the transcript
/// carries one (capped, so a long title still fits the sideline cell), else
/// the derivable `t-<short>` form (`t-` is the bridge's manual form: no
/// provenance). A bare short id reads as a phantom row, never as work.
pub fn synthesized_entry_name(session: &str, short: &str, node_name: Option<String>) -> String {
    node_name
        .or_else(|| transcript_title(session).map(|t| t.chars().take(48).collect::<String>()))
        .unwrap_or_else(|| format!("t-{short}"))
}

/// [`transcript_title`] under an explicit projects base, so the read is
/// unit-testable without touching the ambient `~/.claude`.
pub fn transcript_title_in(base: &Path, session_id: &str) -> Option<String> {
    let path = crate::claude_drive::find_transcript_in(base, session_id)?;
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    for line in reader.lines().map_while(Result::ok) {
        // A transcript is append-only JSONL; summaries live on their own
        // `type: "summary"` entries and the first one is the thread's title.
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some("summary") {
            if let Some(title) = v
                .get("summary")
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(title.to_string());
            }
        }
    }
    None
}

/// The provider axis a spawn gate decides on: the spawn seam's bound
/// `FNO_ROUTE_PROVIDER` stamp wins, else the spawn's own `--route` value
/// (pair form or a declared lane's vendor), else the recorded route-settings
/// lookup by the request's model. The route step exists for the FIRST spawn
/// of a model: the gate can run before any route-settings file is written,
/// and a routed spawn often carries no `--model` for the lookup to match on.
/// A route naming no vendor keeps the recorded lookup. `None` keeps the
/// axis-skipped semantics for an unrouted spawn, the same posture the Python
/// lane's gate takes when it resolved no route.
pub fn gate_route_provider(params: &serde_json::Value) -> Option<String> {
    // An opencode spawn takes no `--route`, so no seam binds the stamp for it:
    // an ambient `FNO_ROUTE_PROVIDER` is the spawning session's own route, and
    // the model it names decides the lane instead. A spawn naming no model has
    // no vendor: unknown skips the axis (the `None` this returns), it never
    // rides the ambient stamp.
    if is_opencode_request(params) {
        return opencode_params_vendor(params);
    }
    if let Some(stamp) = std::env::var_os("FNO_ROUTE_PROVIDER")
        .map(|v| v.to_string_lossy().trim().to_string())
        .filter(|v| !v.is_empty())
    {
        return Some(stamp);
    }
    if let Some(route) = params.get("route").and_then(|v| v.as_str()) {
        // The cwd read mirrors `route_settings_root` below: the gate runs in
        // the spawning process, whose cwd is the spawn's.
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        if let Some(provider) = crate::spawn_route::route_vendor(route, &cwd) {
            return Some(provider);
        }
    }
    let model = params.get("model").and_then(|v| v.as_str());
    provider_from_route_settings(model)
}

/// The fno provider an opencode `provider/model` id runs on: the id's provider
/// half, lowercased, with opencode's `-coding-plan` plan suffix dropped so
/// `zai-coding-plan/glm-5.3` counts against `agents.provider_limits.zai`. A
/// bare model (no provider half) names none.
pub fn opencode_model_vendor(model: &str) -> Option<String> {
    let (provider, rest) = model.trim().split_once('/')?;
    let provider = provider.trim().to_lowercase();
    if provider.is_empty() || rest.trim().is_empty() {
        return None;
    }
    Some(
        provider
            .strip_suffix("-coding-plan")
            .unwrap_or(&provider)
            .to_string(),
    )
}

/// The model an opencode spawn names: the request's `model`, else the value
/// after `--model` / `-m` in `harness_args`. `None` for any other harness,
/// and for an opencode request naming no model - unknown reads unknown,
/// never a guess.
pub fn opencode_params_model(params: &serde_json::Value) -> Option<String> {
    /// The three request fields this read needs, parsed once.
    #[derive(serde::Deserialize, Default)]
    struct Request {
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        harness_args: Vec<String>,
    }
    let request: Request = serde_json::from_value(params.clone()).unwrap_or_default();
    if request.provider.as_deref() != Some("opencode") {
        return None;
    }
    request
        .model
        .filter(|m| !m.is_empty())
        .or_else(|| opencode_model_flag(&request.harness_args).map(str::to_string))
}

/// The value after the first `--model` / `-m` token, if one is present.
pub fn opencode_model_flag(args: &[String]) -> Option<&str> {
    let mut tokens = args.iter();
    while let Some(token) = tokens.next() {
        if token == "--model" || token == "-m" {
            return tokens.next().map(String::as_str);
        }
    }
    None
}

/// [`opencode_model_vendor`] over a spawn request's params.
pub fn opencode_params_vendor(params: &serde_json::Value) -> Option<String> {
    opencode_model_vendor(&opencode_params_model(params)?)
}

/// Whether the spawn request addresses the opencode harness at all: the
/// provider field the dispatch reads. This is the gate's request classifier,
/// distinct from [`opencode_params_vendor`]'s "names a vendor", so an
/// unnamed opencode spawn skips the provider axis instead of falling through
/// to the ambient stamp.
fn is_opencode_request(params: &serde_json::Value) -> bool {
    /// The one field this read needs, parsed once (R1).
    #[derive(serde::Deserialize, Default)]
    struct ProviderField {
        provider: Option<String>,
    }
    let Ok(request) = serde_json::from_value::<ProviderField>(params.clone()) else {
        return false;
    };
    request.provider.as_deref() == Some("opencode")
}

/// The model-provider this session's observed model is recorded to run on,
/// matched against `~/.fno/route-settings/*.json`. The file's
/// `FNO_ROUTE_PROVIDER` stamp is the source - the observed model only SELECTS
/// which recorded routes to consult, so this is a lookup, never the barred
/// derive-provider-from-model-string inference. `None` when no file matches or
/// the matches disagree: a row with no real provider source records none.
///
/// `FNO_ROUTE_SETTINGS_DIR` overrides the directory for tests.
pub fn provider_from_route_settings(model: Option<&str>) -> Option<String> {
    let model = model.filter(|m| !m.is_empty())?;
    let mut providers: Vec<String> = Vec::new();
    for (_path, v) in route_settings_files() {
        let Some(env) = v.get("env").and_then(|e| e.as_object()) else {
            continue;
        };
        let file_model = env.get("ANTHROPIC_MODEL").and_then(|m| m.as_str());
        if file_model == Some(model) {
            if let Some(p) = env
                .get("FNO_ROUTE_PROVIDER")
                .and_then(|p| p.as_str())
                .filter(|p| !p.is_empty())
            {
                if !providers.iter().any(|x| x == p) {
                    providers.push(p.to_string());
                }
            }
        }
    }
    if providers.len() == 1 {
        providers.pop()
    } else {
        None
    }
}

/// The harness's own vendor: what an unrouted row of this harness runs on,
/// the same stamp the spawn mints record (claude_ask mints anthropic,
/// codex_ask openai, zcode_ask zcode). Harnesses with no first-party vendor
/// (agy, opencode) answer None: a row with no real provider source records
/// none, the same silence the route-settings lookup keeps.
pub fn first_party_provider(harness: &str) -> Option<&'static str> {
    match harness {
        "claude" => Some("anthropic"),
        "codex" => Some("openai"),
        "zcode" => Some("zcode"),
        _ => None,
    }
}

/// Every parseable route-settings overlay as (path, parsed JSON) pairs.
/// `FNO_ROUTE_SETTINGS_DIR` pins one dir; otherwise the layout table's
/// `route-settings` row answers (`list_dir_children` keeps a straggler at
/// the legacy spelling visible until its drain empties it). Unreadable or
/// malformed files drop out; a missing dir answers empty.
pub(crate) fn route_settings_files() -> Vec<(PathBuf, serde_json::Value)> {
    let mut out: Vec<(PathBuf, serde_json::Value)> = Vec::new();
    for path in route_settings_paths() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        out.push((path, v));
    }
    out
}

/// Whether `path` is a file in the folder that only fno writes.
pub(crate) fn is_own_route_file(path: &Path) -> bool {
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    route_settings_paths()
        .iter()
        .filter(|own| own.file_name() == real.file_name())
        .any(|own| own.canonicalize().is_ok_and(|own| own == real))
}

fn route_settings_paths() -> Vec<PathBuf> {
    match std::env::var_os("FNO_ROUTE_SETTINGS_DIR") {
        Some(dir) => match std::fs::read_dir(PathBuf::from(dir)) {
            Ok(entries) => entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_json_path(p))
                .collect(),
            Err(_) => Vec::new(),
        },
        None => crate::state_layout::list_dir_children(&route_settings_root(), "route-settings")
            .into_iter()
            .filter(|p| is_json_path(p))
            .collect(),
    }
}

fn is_json_path(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()) == Some("json")
}

/// The state root the no-env branch reads overlays from: the same
/// resolution `route_settings::write` publishes into.
fn route_settings_root() -> PathBuf {
    let anchor = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::agents_config::state_dir(&anchor).unwrap_or_else(|| PathBuf::from(".").join(".fno"))
}

/// One frontmatter scalar from a lead manifest: `key: value`, quotes stripped,
/// empty reads as absent. The line-scan idiom `cleanup_lead_manifest` uses; a
/// full parser lives in loopcheck (shrink-only) and carries no team fields.
pub(crate) fn manifest_field(content: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    content
        .lines()
        .find_map(|line| line.trim().strip_prefix(&prefix))
        .map(|v| v.trim().trim_matches('"').to_string())
        .filter(|v| !v.is_empty())
}

/// Upsert an adopted row into `registry.json`, keyed by the full
/// `claude_session_uuid` (the row identity), replacing in place or pushing.
/// Idempotent: re-adopting the same session refreshes the row rather than
/// duplicating it.
pub fn upsert_adopted_row(registry_path: &Path, entry: RegistryEntry) -> Result<(), StateError> {
    update_registry(registry_path, |reg| {
        // Find the row index by the session uuid first, then move `entry`
        // into place. The key is kept for the launch-edge fill below.
        let key = entry.claude_session_uuid.clone();
        let idx = key.as_deref().and_then(|k| {
            reg.entries
                .iter()
                .position(|e| e.claude_session_uuid.as_deref() == Some(k))
        });
        match idx {
            Some(i) => {
                // `delivery_policy` is a stamp the SESSION declared
                // about itself; the adopt path does not own it, so a refresh
                // carries it forward instead of reverting the row to the
                // injectable default (a re-adopted leader must stay bus-only).
                let policy = reg.entries[i].delivery_policy.clone();
                // x-aaaa: same for `node` - adoption observed nothing about
                // the node, so replacing the row must not erase one a spawn
                // or register path stamped.
                let node = reg.entries[i].node.clone();
                let node_basis = reg.entries[i].node_basis.clone();
                // The birth context is what adoption must
                // PRESERVE, not rewrite. Origin, the parent edge, the door's
                // structured provenance, the requested axes, and the
                // predecessor/fork edges all belong to the row's birth; the
                // fresh mint observed none of them. Only the adopter's own
                // voucher (adopted_by_session) refreshes.
                let prev = reg.entries[i].clone();
                reg.entries[i] = entry;
                reg.entries[i].delivery_policy = policy;
                // Same for the seed and the substrate. The spawn mint
                // recorded what it delivered; a refresh that observed nothing
                // about the seed must not erase it, or the attended guard
                // reads the machine's own spawn prompt as a person and holds
                // the worker against `fno agent session stop`.
                if let Some(new_row) = reg.entries.get_mut(i) {
                    if prev.spawn_payload.is_some() {
                        new_row.spawn_payload = prev.spawn_payload.clone();
                    }
                    if prev.substrate.is_some() {
                        new_row.substrate = prev.substrate.clone();
                    }
                }
                // The name is the row's birth label (law d-0a0d988c: a label,
                // never a lookup key): a re-adopt or a refresh keeps the name
                // the row was born with, never the synthesized short id.
                reg.entries[i].name = prev.name.clone();
                if reg.entries[i].node.is_none() {
                    reg.entries[i].node = node;
                    // The basis travels with the node it explains; a refresh
                    // never downgrades a first-turn bind to claimed work.
                    reg.entries[i].node_basis = node_basis;
                }
                // An agent adopt keeps the row's prior origin (the adopt
                // observed nothing about the birth); a user-typed adopt
                // upgrades it to `operator`, the origin the gc keeps
                // (rev-2 scope, ruling d-79e0186b).
                let named_spawner = prev
                    .spawned_by_session
                    .as_deref()
                    .is_some_and(|s| !s.is_empty());
                reg.entries[i].origin = if crate::claims::adopter_is_operator() {
                    if named_spawner {
                        prev.origin
                    } else {
                        Some("operator".to_string())
                    }
                } else {
                    prev.origin
                };
                reg.entries[i].spawned_by_session = prev.spawned_by_session;
                reg.entries[i].spawned_by_harness = prev.spawned_by_harness;
                reg.entries[i].spawned_by_cwd = prev.spawned_by_cwd;
                reg.entries[i].lineage_reason = prev.lineage_reason;
                reg.entries[i].spawn_id = prev.spawn_id;
                reg.entries[i].spawn_provenance = prev.spawn_provenance;
                reg.entries[i].requested_model = prev.requested_model;
                reg.entries[i].requested_provider = prev.requested_provider;
                reg.entries[i].requested_effort = prev.requested_effort;
                reg.entries[i].forked_from_session_id = prev.forked_from_session_id;
                reg.entries[i].predecessor_session_ids = prev.predecessor_session_ids;
                reg.entries[i].created_at = prev.created_at;
            }
            None => reg.entries.push(entry),
        }
        // A claude --bg worker has no spawn birth, so its launcher is the
        // launch record its SessionStart claimed. A born edge always wins.
        let root = registry_path.parent().unwrap_or(Path::new("."));
        for row in reg
            .entries
            .iter_mut()
            .filter(|r| r.claude_session_uuid.as_deref() == key.as_deref())
        {
            if let Some(uuid) = row.claude_session_uuid.clone() {
                apply_launch_edge(root, &uuid, row);
            }
        }
    })
}

/// Stamp the launcher a claimed launch record names onto `row`. A born edge
/// always wins, so a row that already names its spawner is left alone. A row
/// with a recorded launcher is fleet work, never `operator`: an adopt that
/// guessed `operator` before the record was read is corrected here.
pub(crate) fn apply_launch_edge(root: &Path, session: &str, row: &mut RegistryEntry) {
    if row
        .spawned_by_session
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        return;
    }
    let Some(launch) = crate::launch_record::claimed_edge(root, session) else {
        return;
    };
    row.spawned_by_session = Some(launch.launcher_session);
    row.spawned_by_harness = launch.launcher_harness;
    row.spawned_by_cwd = launch.launcher_cwd;
    if row.origin.as_deref() == Some("operator") {
        row.origin = Some("spawn".to_string());
    }
}

/// Outcome of acquiring the `pty:<short_id>` single-writer claim.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimOutcome {
    /// We hold `session:<uuid>` (fresh acquire or idempotent re-acquire).
    Acquired,
    /// Another live writer holds it; refuse to double-adopt (AC1-EDGE).
    HeldByOther(String),
    /// The claim substrate could not be consulted (io / validation error from
    /// the native acquire). Fail OPEN -- the file-claim is the cross-process
    /// coordination record, best-effort like the daemon's.
    Unavailable(String),
}

/// Acquire the `session:<uuid>` claim for `holder`, anchored to `holder_pid`
/// (the long-lived attach holder). Native `crate::claims` call — no subprocess.
/// Pinning `--pid` to the long-lived holder from the very first acquire is what
/// keeps the claim from being born `stale`; with the native path there is no
/// transient `fno agent claim` subprocess to record in the first place, but the
/// explicit holder pid is preserved so the record still names the real writer
/// (codex P1). `session:<uuid>` keys route to the host-global claims root, so
/// two checkouts cannot take separate project-local claims for the same
/// session. Fails OPEN (`Unavailable`) on an unconsultable substrate.
pub fn acquire_pty_claim(uuid: &str, holder: &str, holder_pid: u32) -> ClaimOutcome {
    match crate::claims::acquire(
        &format!("session:{uuid}"),
        holder,
        crate::claims::AcquireOpts {
            pid: Some(holder_pid),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Acquired(_) => ClaimOutcome::Acquired,
        crate::claims::AcquireOutcome::HeldByOther { holder, .. } => {
            ClaimOutcome::HeldByOther(holder)
        }
        crate::claims::AcquireOutcome::Error(e) => ClaimOutcome::Unavailable(e),
    }
}

#[cfg(test)]
#[path = "claude_adopt_tests.rs"]
mod tests;
