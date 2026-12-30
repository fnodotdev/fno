//! `fno-agent context-run`: one runner for every fno context producer.
//!
//! Producers are declared once in `<plugin-root>/hooks/context-hooks.json`,
//! grouped per harness and event. The runner starts every producer of the
//! selected group at once, measures each delivered directive, prints one JSON
//! object on stdout (the hook output contract), and appends exactly one
//! `context_snapshot` event. It replaces the 17-per-session
//! `context-observe-hook.sh` bash chains and the Python
//! `context_observation.py` record/collect pair.
//!
//! Direct dispatch (no daemon RPC): a session-start hook must work when
//! nothing else on the machine is answering. Same treatment as `loop-check`.

use crate::harness::{AsHarness, Harness};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::bounded_spawn::{kill_process_group, spawn_bounded};

const PRODUCER_BOUND_SECONDS: u64 = 45;
const DEFAULT_NATIVE_BOUND_SECONDS: f64 = 3.0;
const ENTRY_STATES: &[&str] = &["startup", "resume", "clear", "post_compact"];

struct Producer {
    id: String,
    argv: Vec<String>,
    deliver: bool,
    sources: Option<Vec<String>>,
    audience: Option<Vec<String>>,
    warning: bool,
}

impl Clone for Producer {
    fn clone(&self) -> Self {
        Producer {
            id: self.id.clone(),
            argv: self.argv.clone(),
            deliver: self.deliver,
            sources: self.sources.clone(),
            audience: self.audience.clone(),
            warning: self.warning,
        }
    }
}

struct Group {
    harness: String,
    event: String,
    entry: Option<String>,
    producers: Vec<Producer>,
}

/// The pieces of one run the caller (or a test) inspects.
struct CoreOutput {
    stdout: String,
    snapshot: Option<Value>,
}

struct CoreInput<'a> {
    group_name: &'a str,
    plugin_root: &'a Path,
    payload: Vec<u8>,
    producer_bound: Duration,
    native_bound: Duration,
    /// Tests override the `fno doctor --context-audit` command with a fixture.
    native_cmd: Option<Vec<String>>,
    /// The project directory the hook ran in: host of the native census and
    /// the space root the snapshot event appends to.
    host_dir: &'a Path,
    /// The session's role, resolved by the caller from the payload session
    /// id. run_core never reads the ambient home for it, so tests inject.
    role: crate::owner_ladder::Role,
    /// `None` (every existing caller): wait for every producer, as before.
    /// `Some(d)`: wait at most `d` total for the whole group, then answer
    /// with whichever producers already filled their slot. A straggler's
    /// thread keeps running (bounded by its own `producer_bound`) with
    /// nobody reading the result - the same tolerance the hook front
    /// already extends to a leg that outruns its own timeout. Without this,
    /// one slow producer holds back every other producer's already-finished
    /// output (even one with a real side effect already committed, like a
    /// mail drain that already advanced its read cursor) until its own
    /// `producer_bound`, which can run well past a caller's own deadline.
    group_deadline: Option<Duration>,
}

pub fn run_context_run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("--role") {
        let sid = args.get(1).map(String::as_str).unwrap_or("");
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let word = crate::owner_ladder::role_now(sid, &crate::paths::AgentsHome::from_env(), &cwd);
        println!("{}", word.word());
        return 0;
    }
    if args.first().map(String::as_str) == Some("--probe") {
        return run_context_probe(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("--audit") {
        return crate::context_audit::run_context_audit(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("--effective-window") {
        return run_effective_window(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("--model-price") {
        return run_model_price(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("--session-cost") {
        return crate::session_cost::run_session_cost(&args[1..]);
    }
    let mut group_name: Option<&str> = None;
    let mut plugin_root: Option<&str> = None;
    let mut producer_bound_secs: Option<u64> = None;
    let mut group_deadline_secs: Option<u64> = None;
    let mut rest = args.iter();
    while let Some(tok) = rest.next() {
        match tok.as_str() {
            "--group" => group_name = rest.next().map(String::as_str),
            "--plugin-root" => plugin_root = rest.next().map(String::as_str),
            // Both override the live group's own tighter defaults below;
            // every other caller leaves them unset and keeps today's
            // behavior exactly (45s per producer, an unbounded group wait).
            "--producer-bound-secs" => {
                producer_bound_secs = rest.next().and_then(|v| v.parse().ok())
            }
            "--group-deadline-secs" => {
                group_deadline_secs = rest.next().and_then(|v| v.parse().ok())
            }
            other => {
                eprintln!("context-run: unknown argument `{other}`");
                eprintln!("usage: fno-agent context-run --group <name> --plugin-root <dir> [--producer-bound-secs <n>] [--group-deadline-secs <n>]");
                return 2;
            }
        }
    }
    let (Some(group_name), Some(plugin_root)) = (group_name, plugin_root) else {
        eprintln!("usage: fno-agent context-run --group <name> --plugin-root <dir> [--producer-bound-secs <n>] [--group-deadline-secs <n>]");
        return 2;
    };

    let mut payload = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut payload);
    let host_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let session_id = serde_json::from_slice::<Value>(&payload)
        .unwrap_or(Value::Null)
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    // The role read fails soft: an unreadable source reads as User, which
    // is the pre-role behavior.
    let role = crate::owner_ladder::role_now(
        &session_id,
        &crate::paths::AgentsHome::from_env(),
        &host_dir,
    );

    let input = CoreInput {
        group_name,
        plugin_root: Path::new(plugin_root),
        payload,
        producer_bound: producer_bound_secs.map_or(
            Duration::from_secs(PRODUCER_BOUND_SECONDS),
            Duration::from_secs,
        ),
        native_bound: native_bound(),
        native_cmd: None,
        group_deadline: group_deadline_secs.map(Duration::from_secs),
        host_dir: &host_dir,
        role,
    };
    let out = run_core(&input);
    if !out.stdout.is_empty() {
        println!("{}", out.stdout);
    }
    if let Some(snapshot) = out.snapshot {
        let events = crate::paths::events_path(&host_dir);
        if let Err(e) =
            crate::claims::append_event_line(&events, &snapshot, Duration::from_millis(500))
        {
            eprintln!("context-run: snapshot append failed: {e}");
        }
    }
    0
}

/// `--model-price <model> <input> <output> [cache_read] [cache_write] [--route <provider>]`:
/// the one price leg's CLI door. Prints the dollar cost with four decimals
/// and exits 0, or prints `unpriced` and exits 3. The ledger shells this so
/// the card and the ledger price through the same models.dev table.
fn run_model_price(args: &[String]) -> i32 {
    let mut route = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--route" => route = rest.next().map(String::as_str),
            other => positional.push(other),
        }
    }
    if positional.len() < 3 || positional.len() > 5 {
        eprintln!(
            "usage: fno-agent context-run --model-price <model> <input> <output> [cache_read] [cache_write] [--route <provider>]"
        );
        return 2;
    }
    let nums: Result<Vec<u64>, _> = positional[1..].iter().map(|s| s.parse::<u64>()).collect();
    let Ok(nums) = nums else {
        eprintln!("context-run --model-price: token counts are integers");
        return 2;
    };
    let tokens = crate::session_activity::Tokens {
        input: nums[0],
        output: nums[1],
        cache_read: nums.get(2).copied().unwrap_or(0),
        cache_write: nums.get(3).copied().unwrap_or(0),
    };
    let unpriced = || {
        println!("unpriced");
        3
    };
    let Some(book) = crate::model_price::price_book(&crate::model_price::state_dir()) else {
        return unpriced();
    };
    let Some(rates) = book.rates(positional[0], route) else {
        return unpriced();
    };
    match crate::model_price::cost(tokens, &rates) {
        Some(dollars) => {
            println!("{dollars:.4}");
            0
        }
        None => unpriced(),
    }
}

fn run_effective_window(args: &[String]) -> i32 {
    let mut model = None;
    let mut configured = None;
    let mut cap = None;
    let mut percent = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(value) = rest.next() else { return 2 };
        match arg.as_str() {
            "--model" => model = Some(value.as_str()),
            "--configured" => configured = value.parse::<u64>().ok(),
            "--cap" => cap = value.parse::<u64>().ok(),
            "--percent" => percent = value.parse::<u64>().ok(),
            _ => return 2,
        }
    }
    let Some(model) = model else { return 2 };
    let receipt = crate::context_window::ContextWindowReceipt {
        model: model.to_string(),
        context_window: configured,
        max_context_window: cap,
        effective_context_window_percent: percent,
    };
    let effective = match crate::context_window::effective_window(&receipt) {
        Ok(effective) => effective,
        Err(_) => return 3,
    };
    println!(
        "{}",
        json!({
            "model": model,
            "configured": configured,
            "max_context_window": cap,
            "percent": percent.unwrap_or(100),
            "effective": effective,
        })
    );
    0
}

struct ProbeArgs {
    transcript: Option<String>,
    session: String,
    json_output: bool,
    summary: bool,
}

fn parse_probe_args(args: &[String]) -> Result<ProbeArgs, i32> {
    let mut parsed = ProbeArgs {
        transcript: None,
        session: std::env::var("CODEX_THREAD_ID")
            .or_else(|_| std::env::var("FNO_HARNESS_SESSION_ID"))
            .unwrap_or_default(),
        json_output: false,
        summary: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if crate::json_output::is_flag(arg) {
            parsed.json_output = true;
            continue;
        }
        match arg.as_str() {
            "--transcript" => parsed.transcript = rest.next().cloned(),
            "--summary" => parsed.summary = true,
            "--session" => parsed.session = rest.next().cloned().unwrap_or_default(),
            other => {
                eprintln!("context-run --probe: unknown argument `{other}`");
                return Err(2);
            }
        }
    }
    Ok(parsed)
}

fn run_context_probe(args: &[String]) -> i32 {
    let probe = match parse_probe_args(args) {
        Ok(probe) => probe,
        Err(code) => return code,
    };
    let ProbeArgs {
        transcript,
        session,
        json_output,
        summary,
    } = probe;
    let transcript = match transcript {
        Some(t) => t,
        None => {
            // The deleted leg self-resolved the caller's transcript when the
            // flag was omitted (self_stamp's resolve_own_transcript): the
            // bare `fno context` form answers from the live session.
            let harness =
                crate::spawn_context::resolve_session_harness_ambient().unwrap_or_default();
            match session_transcript(&session, harness) {
                Some(path) => path.to_string_lossy().into_owned(),
                None => {
                    eprintln!(
                        "context-run --probe: --transcript is required (no own transcript resolved)"
                    );
                    return 2;
                }
            }
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let payload = match transcript_reading(
        Path::new(transcript.as_str()),
        &session,
        &cwd,
        crate::context_window::env_max_context_tokens(),
    ) {
        Ok(payload) => payload,
        Err(error) => {
            if error.starts_with("effective context window unreadable:") {
                eprintln!("context-run --probe: {error}");
            }
            return 3;
        }
    };
    let provenance = match payload["window_source"].as_str() {
        Some("measured") => format!(
            " [measured {}]",
            payload["window_measured_at"].as_str().unwrap_or("")
        ),
        Some("harness") => " [harness window]".to_string(),
        Some("env") => format!(" [env {}]", crate::context_window::ENV_MAX_CONTEXT_TOKENS),
        _ => " [unmeasured default]".to_string(),
    };
    if summary {
        // The retired `fno context` / `fno whoami context` shapes: exactly
        // the four keys, no provenance suffix, comma-grouped numbers.
        if json_output {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "used_tokens": payload["used_tokens"],
                    "window_tokens": payload["window_tokens"],
                    "used_pct": payload["used_pct"],
                    "model": payload["model"],
                }))
                .unwrap_or_else(|_| "{}".to_string())
            );
        } else {
            let used = payload["used_tokens"].as_u64().unwrap_or(0);
            let window = payload["window_tokens"].as_u64().unwrap_or(0);
            println!(
                "{}% used ({} of {} tokens), model {}",
                payload["used_pct"],
                crate::whoami::with_commas(used),
                crate::whoami::with_commas(window),
                payload["model"]
            );
        }
        return 0;
    }
    if json_output {
        println!("{payload}");
    } else {
        println!(
            "{}% used ({} of {} tokens), model {}{}",
            payload["used_pct"],
            payload["used_tokens"],
            payload["window_tokens"],
            payload["model"],
            provenance
        );
    }
    0
}

pub(crate) fn transcript_reading(
    transcript: &Path,
    session: &str,
    cwd: &Path,
    max_context_env: Option<String>,
) -> Result<Value, String> {
    let session = crate::context_window::rollout_session_id(transcript)
        .unwrap_or_else(|| session.to_string());
    let usage = crate::context_window::read_last_usage(transcript)
        .map_err(|error| format!("usage unreadable: {error:?}"))?
        .ok_or_else(|| "no usage record".to_string())?;
    let used_tokens = usage
        .used_tokens()
        .ok_or_else(|| "usage token count overflow".to_string())?;
    let (window_tokens, window_source, window_measured_at, window_evidence) =
        if crate::context_window::is_astra_model(&usage.model) {
            match crate::context_window::effective_window_for_model(&usage.model, &session) {
                Ok(window) => (window, "harness", None, None),
                Err(error) => {
                    return Err(format!("effective context window unreadable: {error:?}"))
                }
            }
        } else {
            let reading = crate::context_window::session_window_reading(
                &usage.model,
                cwd,
                max_context_env.as_deref(),
            );
            let env_supplied = reading.evidence.as_deref().is_some_and(|evidence| {
                evidence.starts_with(crate::context_window::ENV_MAX_CONTEXT_TOKENS)
            });
            let source = if reading.measured_at.is_some() {
                "measured"
            } else if env_supplied {
                "env"
            } else {
                "unmeasured"
            };
            (
                reading.tokens,
                source,
                reading.measured_at,
                reading.evidence,
            )
        };
    let used_pct = crate::context_window::used_percent(used_tokens, window_tokens)
        .ok_or_else(|| "context window is zero or percentage overflowed".to_string())?;
    let band = crate::context_window::compaction_band(&usage.model, used_tokens, window_tokens);
    Ok(json!({
        "used_tokens": used_tokens,
        "window_tokens": window_tokens,
        "used_pct": used_pct,
        "model": usage.model,
        "compaction_band": format!("{band:?}").to_ascii_lowercase(),
        "window_source": window_source,
        "window_measured_at": window_measured_at,
        "window_evidence": window_evidence,
    }))
}

pub(crate) fn session_transcript(sid: &str, harness: &str) -> Option<PathBuf> {
    SessionTranscripts::default().find(sid, harness)
}

#[derive(Default)]
pub(crate) struct SessionTranscripts {
    codex: std::cell::OnceCell<Option<std::collections::BTreeMap<String, Vec<PathBuf>>>>,
}

impl SessionTranscripts {
    pub(crate) fn find(&self, sid: &str, harness: &str) -> Option<PathBuf> {
        match harness.as_harness() {
            Harness::Claude => crate::claude_drive::find_transcript_any_root(sid),
            Harness::Codex => self
                .codex
                .get_or_init(|| crate::gc_inventory::codex_store_sessions().ok())
                .as_ref()?
                .get(&sid.to_ascii_lowercase())
                .and_then(|paths| paths.first().cloned()),
            _ => None,
        }
    }
}

fn native_bound() -> Duration {
    let secs = std::env::var("FNO_CONTEXT_OBSERVER_TIMEOUT_SECONDS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| *s > 0.0 && s.is_finite())
        .unwrap_or(DEFAULT_NATIVE_BOUND_SECONDS);
    Duration::from_secs_f64(secs)
}

fn load_declaration(plugin_root: &Path) -> Result<Map<String, Value>, String> {
    let path = plugin_root.join("hooks").join("context-hooks.json");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    data.get("groups")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| format!("{}: no `groups` object", path.display()))
}

fn parse_group(name: &str, value: &Value, file: &str) -> Result<Group, String> {
    let fail = |msg: String| format!("{file}: group `{name}`: {msg}");
    let harness = value
        .get("harness")
        .and_then(Value::as_str)
        .ok_or_else(|| fail("missing `harness`".into()))?;
    let event = value
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(|| fail("missing `event`".into()))?;
    let mut producers = Vec::new();
    for (index, item) in value
        .get("producers")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("missing `producers` array".into()))?
        .iter()
        .enumerate()
    {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| fail(format!("producer {index}: missing `id`")))?;
        let argv: Vec<String> = item
            .get("argv")
            .and_then(Value::as_array)
            .ok_or_else(|| fail(format!("producer `{id}`: missing `argv`")))?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if argv.is_empty() {
            return Err(fail(format!("producer `{id}`: empty `argv`")));
        }
        let sources = item.get("sources").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        });
        let audience = item.get("audience").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        });
        producers.push(Producer {
            id: id.to_string(),
            argv,
            deliver: item.get("deliver").and_then(Value::as_bool) != Some(false),
            sources,
            audience,
            warning: item.get("warning").and_then(Value::as_bool) == Some(true),
        });
    }
    Ok(Group {
        harness: harness.to_string(),
        event: event.to_string(),
        entry: value
            .get("entry")
            .and_then(Value::as_str)
            .map(str::to_string),
        producers,
    })
}

/// The audience check the run_core filter takes: a producer with no
/// `audience` runs for every role; one with an audience list runs only for
/// the roles it names.
fn audience_includes_role(p: &Producer, role: crate::owner_ladder::Role) -> bool {
    match &p.audience {
        None => true,
        Some(list) => list
            .iter()
            .any(|a| crate::owner_ladder::Role::parse(a) == role),
    }
}

fn entry_state_for(group_entry: Option<&str>, payload_source: Option<&str>) -> String {
    let raw = group_entry
        .map(str::to_string)
        .or_else(|| payload_source.map(str::to_string))
        .unwrap_or_else(|| "startup".to_string());
    let state = raw.to_lowercase().replace('-', "_");
    let state = match state.as_str() {
        "compact" | "postcompact" => "post_compact".to_string(),
        other => other.to_string(),
    };
    if ENTRY_STATES.contains(&state.as_str()) {
        state
    } else {
        "startup".to_string()
    }
}

fn run_core(input: &CoreInput) -> CoreOutput {
    let file = input.plugin_root.join("hooks").join("context-hooks.json");
    let groups = match load_declaration(input.plugin_root) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("context-run: {e}");
            return CoreOutput {
                stdout: String::new(),
                snapshot: None,
            };
        }
    };
    let Some(group_value) = groups.get(input.group_name) else {
        eprintln!(
            "context-run: {}: unknown group `{}`",
            file.display(),
            input.group_name
        );
        return CoreOutput {
            stdout: String::new(),
            snapshot: None,
        };
    };
    let group = match parse_group(input.group_name, group_value, &file.display().to_string()) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("context-run: {e}");
            return CoreOutput {
                stdout: String::new(),
                snapshot: None,
            };
        }
    };

    let payload: Value = serde_json::from_slice(&input.payload).unwrap_or(Value::Null);
    let payload_source = payload.get("source").and_then(Value::as_str);
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let entry_state = entry_state_for(group.entry.as_deref(), payload_source);

    // A producer whose audience omits the session's role does not run.
    let role = input.role;
    let selected: Vec<&Producer> = group
        .producers
        .iter()
        .filter(|p| match &p.sources {
            None => true,
            Some(sources) => payload_source
                .map(|src| sources.iter().any(|s| s == src))
                .unwrap_or(false),
        })
        .filter(|p| audience_includes_role(p, role))
        .collect();

    // Start every producer and the native census at the same moment; one
    // slow producer must never delay the others.
    let slots: Vec<Arc<std::sync::Mutex<Option<ProducerOut>>>> = (0..selected.len())
        .map(|_| Arc::new(std::sync::Mutex::new(None)))
        .collect();
    let mut handles = Vec::new();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    for (index, producer) in selected.iter().enumerate() {
        let payload_bytes = input.payload.clone();
        let bound = input.producer_bound;
        let producer: Producer = (*producer).clone();
        let plugin_root = input.plugin_root.to_path_buf();
        let slot = Arc::clone(&slots[index]);
        let role_word = role.word().to_string();
        let done_tx = done_tx.clone();
        handles.push(std::thread::spawn(move || {
            let out = run_producer(&producer, &payload_bytes, bound, &plugin_root, &role_word);
            *slot.lock().expect("producer result lock") = Some(out);
            done_tx.send(()).ok();
        }));
    }
    drop(done_tx);
    // Started before `fetch_native_manifest` so that call's own time counts
    // against `deadline` too - otherwise a slow native-manifest read would
    // add its own time on top of the bounded wait below, past the caller's
    // real budget.
    let started = Instant::now();
    let native = fetch_native_manifest(input, &group.harness, &entry_state);
    match input.group_deadline {
        None => {
            for handle in handles {
                let _ = handle.join();
            }
        }
        Some(deadline) => {
            // Wait for every producer, but no longer than `deadline` in
            // total: a straggler's slot stays `None` below and its thread
            // is not awaited here - it is still bound by its own
            // `producer_bound` inside `run_producer`/`wait_bounded`, which
            // kills it on its own schedule; this loop just stops reading
            // for it once the group's own budget runs out.
            for _ in 0..handles.len() {
                let left = deadline.saturating_sub(started.elapsed());
                if done_rx.recv_timeout(left).is_err() {
                    break;
                }
            }
        }
    }

    let mut manifest: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    match native {
        Ok((rows, mut native_errors)) => {
            manifest.extend(rows.iter().cloned());
            errors.append(&mut native_errors);
        }
        Err(reason) => errors.push(format!("native-manifest: {reason}")),
    }

    let mut context_texts: Vec<String> = Vec::new();
    let mut message_texts: Vec<String> = Vec::new();
    for (index, producer) in selected.iter().enumerate() {
        let out = slots[index]
            .lock()
            .expect("producer result lock")
            .take()
            .unwrap_or_else(|| ProducerOut {
                status: "unreadable".to_string(),
                error: Some(if input.group_deadline.is_some() {
                    "still running past the group's bounded wait".to_string()
                } else {
                    "runner lost the producer result".to_string()
                }),
                context: String::new(),
                message: String::new(),
                timed_out: false,
            });
        let text_len = out.context.len() + out.message.len();
        // A timed-out producer still reports its timeout in `status`/`error`
        // below, but whatever it had already printed is delivered the same
        // as an observed producer's text would be: the kill only cuts off
        // whatever ran after the print, never the print itself.
        let delivered = out.status == "observed" || (out.timed_out && text_len > 0);
        let (status, error) = if out.status == "observed" {
            ("observed", None)
        } else {
            let error = out.error.unwrap_or_else(|| "unobserved".to_string());
            ("unreadable", Some(error))
        };
        if status != "observed" {
            errors.push(format!(
                "{}: {}",
                producer.id,
                error.clone().unwrap_or_else(|| "unobserved".to_string())
            ));
        }
        let (bytes, content_hash) = if delivered {
            let mut hasher = Sha256::new();
            hasher.update(out.context.as_bytes());
            hasher.update(out.message.as_bytes());
            (text_len, Some(format!("{:x}", hasher.finalize())))
        } else {
            (0usize, None)
        };
        manifest.push(json!({
            "source_id": producer.id,
            "carrier": producer.argv.join(" "),
            "status": status,
            "error": error,
            "bytes": bytes,
            "estimated_tokens": (bytes + 3) / 4,
            "content_hash": content_hash,
        }));
        if delivered {
            if producer.deliver && !out.context.is_empty() {
                context_texts.push(out.context);
            }
            if !out.message.is_empty() {
                message_texts.push(out.message);
            }
        }
    }

    let stdout = build_hook_output(&group.event, &context_texts, &message_texts);
    let snapshot = build_snapshot(
        &session_id,
        &group.harness,
        &entry_state,
        &manifest,
        &errors,
    );
    CoreOutput { stdout, snapshot }
}

struct ProducerOut {
    status: String,
    error: Option<String>,
    context: String,
    message: String,
    /// Set only when a timeout killed the producer after it had already
    /// printed something parseable: the manifest row still names the
    /// timeout, but `context`/`message` carry what was printed, so a
    /// producer that prints then does slower work (a mail drain that marks
    /// mail read before running mail-teach) does not lose the printed text
    /// to a sibling step that overran.
    timed_out: bool,
}

fn run_producer(
    producer: &Producer,
    payload: &[u8],
    bound: Duration,
    plugin_root: &Path,
    role_word: &str,
) -> ProducerOut {
    // The role word rides per-child env, so a hook outside context-run can
    // gate its own output; set per child, never the process env, because
    // producers spawn concurrently.
    let role_env = ("FNO_SESSION_ROLE", role_word);
    // Own process group so a hung producer's grandchildren die with it.
    // Not `spawn_bounded`: producers take the payload on stdin and keep
    // stderr inherited (today's wrapper passes both through).
    let argv: Vec<String> = producer
        .argv
        .iter()
        .map(|a| a.replace("${PLUGIN_ROOT}", &plugin_root.display().to_string()))
        .collect();
    let spawned = Command::new(&argv[0])
        .args(&argv[1..])
        .env(role_env.0, role_env.1)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            return ProducerOut {
                status: "unreadable".to_string(),
                error: Some(format!("spawn failed: {e}")),
                context: String::new(),
                message: String::new(),
                timed_out: false,
            };
        }
    };
    let outcome = wait_bounded(&mut child, Some(payload.to_vec()), bound);
    if outcome.timed_out {
        let error = Some(format!("timed out after {}s", bound.as_secs()));
        // The kill lands after whatever the producer already printed, so
        // `outcome.stdout` can still hold a complete directive (or plain
        // text) from before the slow step that ran it past its bound.
        // split_directive on a truncated kill mid-write (rare: a partial
        // multi-byte UTF-8 sequence) returns Err, which falls through to
        // the empty-text branch below unchanged.
        let (context, message) = match split_directive(&outcome.stdout) {
            Ok(parsed) => parsed,
            Err(_) => (String::new(), String::new()),
        };
        return ProducerOut {
            status: "unreadable".to_string(),
            error,
            context,
            message,
            timed_out: true,
        };
    }
    let rc = outcome.rc.unwrap_or(1);
    if rc != 0 {
        return ProducerOut {
            status: "unreadable".to_string(),
            error: Some(format!("hook exited {rc}")),
            context: String::new(),
            message: String::new(),
            timed_out: false,
        };
    }
    match split_directive(&outcome.stdout) {
        Ok((context, message)) => ProducerOut {
            status: "observed".to_string(),
            error: None,
            context,
            message,
            timed_out: false,
        },
        Err(e) => ProducerOut {
            status: "unreadable".to_string(),
            error: Some(e),
            context: String::new(),
            message: String::new(),
            timed_out: false,
        },
    }
}

struct BoundedOutcome {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    rc: Option<i32>,
    timed_out: bool,
}

/// Wait on `child` up to `bound`, draining stdout/stderr while it runs so a
/// chatty child cannot deadlock on a full pipe. Past the bound the whole
/// process group is SIGKILLed and `timed_out` is set.
fn wait_bounded(
    child: &mut std::process::Child,
    stdin_bytes: Option<Vec<u8>>,
    bound: Duration,
) -> BoundedOutcome {
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stdin_writer = stdin_bytes.map(|bytes| {
        let mut stdin_pipe = child.stdin.take();
        std::thread::spawn(move || {
            if let Some(p) = stdin_pipe.as_mut() {
                let _ = p.write_all(&bytes);
            }
        })
    });
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed() >= bound => {
                timed_out = true;
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => {
                timed_out = true;
                break None;
            }
        }
    };
    if timed_out {
        kill_process_group(child);
    }
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if let Some(writer) = stdin_writer {
        let _ = writer.join();
    }
    let rc = status.map(|st| {
        st.code()
            .or_else(|| st.signal().map(|sig| 128 + sig))
            .unwrap_or(1)
    });
    BoundedOutcome {
        stdout,
        stderr,
        rc,
        timed_out,
    }
}

/// Split one producer's stdout into (context, message). JSON-object output
/// gives `hookSpecificOutput.additionalContext` (else top-level
/// `additionalContext`/`additional_context`) plus `systemMessage`; anything
/// else is raw context text with trailing whitespace trimmed.
fn split_directive(stdout: &[u8]) -> Result<(String, String), String> {
    let text = std::str::from_utf8(stdout).map_err(|e| format!("Utf8Error: {e}"))?;
    let parsed: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Ok((text.trim_end().to_string(), String::new())),
    };
    let Some(obj) = parsed.as_object() else {
        return Ok((text.trim_end().to_string(), String::new()));
    };
    let mut context = String::new();
    if let Some(nested) = obj.get("hookSpecificOutput").and_then(Value::as_object) {
        if let Some(ctx) = nested.get("additionalContext").and_then(Value::as_str) {
            context = ctx.to_string();
        }
    }
    if context.is_empty() {
        for key in ["additionalContext", "additional_context"] {
            if let Some(ctx) = obj.get(key).and_then(Value::as_str) {
                context = ctx.to_string();
                break;
            }
        }
    }
    let message = obj
        .get("systemMessage")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok((context, message))
}

fn build_hook_output(event: &str, contexts: &[String], messages: &[String]) -> String {
    if contexts.is_empty() && messages.is_empty() {
        return String::new();
    }
    let mut out = Map::new();
    if !contexts.is_empty() {
        out.insert(
            "hookSpecificOutput".to_string(),
            json!({
                "hookEventName": event,
                "additionalContext": contexts.join("\n\n"),
            }),
        );
    }
    if !messages.is_empty() {
        out.insert("systemMessage".to_string(), json!(messages.join("\n\n")));
    }
    Value::Object(out).to_string()
}

/// Native rows come from the audit op: one owner for host-source
/// measurement, called in-process (the spawn of `fno doctor
/// --context-audit` is gone; its wheel arm is deleted too).
fn fetch_native_manifest(
    input: &CoreInput,
    harness: &str,
    entry_state: &str,
) -> Result<(Vec<Value>, Vec<String>), String> {
    let Some(cmd) = &input.native_cmd else {
        // In-process: the audit runs in this process; the shared cell
        // extractor pulls the rows the runner reads.
        let report = crate::context_audit::build_context_report(
            &input.host_dir,
            &input.plugin_root,
            &[harness],
            &[entry_state],
            crate::context_audit::DEFAULT_PACKET_BUDGET_BYTES,
            1,
        )?;
        return extract_cell_rows(&report, harness, entry_state);
    };
    let child = spawn_bounded(
        OsStr::new(&cmd[0]),
        &cmd[1..].iter().map(String::as_str).collect::<Vec<_>>(),
        input.host_dir,
    )
    .map_err(|e| format!("spawn failed: {e}"))?;
    let mut child = child;
    let outcome = wait_bounded(&mut child, None, input.native_bound);
    if outcome.timed_out {
        return Err(format!(
            "timed out after {}s",
            input.native_bound.as_secs_f64()
        ));
    }
    let rc = outcome.rc.unwrap_or(1);
    if rc != 0 {
        let tail = String::from_utf8_lossy(&outcome.stderr);
        let tail = tail.lines().last().unwrap_or("").to_string();
        return Err(format!(
            "exited {rc}{}",
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        ));
    }
    let data: Value =
        serde_json::from_slice(&outcome.stdout).map_err(|e| format!("unparseable json: {e}"))?;
    extract_cell_rows(&data, harness, entry_state)
}

/// The cell + row filter `fetch_native_manifest` shares with the in-process
/// read: pick this run's (harness, entry_state) cell, keep only observed
/// harness-native directive rows, surface the rest as errors.
fn extract_cell_rows(
    data: &Value,
    harness: &str,
    entry_state: &str,
) -> Result<(Vec<Value>, Vec<String>), String> {
    let cells = data
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| "no `cells` array".to_string())?;
    let cell = cells
        .iter()
        .find(|c| {
            c.get("harness").and_then(Value::as_str) == Some(harness)
                && c.get("entry_state").and_then(Value::as_str) == Some(entry_state)
        })
        .or_else(|| cells.first())
        .ok_or_else(|| "empty `cells` array".to_string())?;
    let rows = cell
        .get("compiled")
        .and_then(|c| c.get("source_manifest"))
        .and_then(Value::as_array)
        .ok_or_else(|| "no `compiled.source_manifest`".to_string())?;
    let mut public_rows = Vec::new();
    let mut errors = Vec::new();
    for row in rows {
        let lifecycle = row.get("lifecycle").and_then(Value::as_str).unwrap_or("");
        let measurement = row.get("measurement").and_then(Value::as_str).unwrap_or("");
        let packet_eligible = row.get("packet_eligible").and_then(Value::as_bool) == Some(true);
        if lifecycle != "harness_native" || measurement != "directive_bytes" || !packet_eligible {
            continue;
        }
        let source_id = row
            .get("source_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status = row
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status = if status == "reachable" {
            "observed".to_string()
        } else {
            status
        };
        if status != "observed" {
            let error = row
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unobserved")
                .to_string();
            errors.push(format!("{source_id}: {error}"));
        } else if row.get("bytes").and_then(Value::as_u64).is_none() {
            // The context sum reads only u64 bytes; an observed row without
            // one would silently drop out of context_bytes. Flag it instead.
            errors.push(format!("{source_id}: observed row has non-integer bytes"));
        }
        public_rows.push(json!({
            "source_id": source_id,
            "carrier": row.get("carrier"),
            "status": status,
            "error": row.get("error"),
            "bytes": row.get("bytes"),
            "estimated_tokens": row.get("estimated_tokens"),
            "content_hash": row.get("content_hash"),
        }));
    }
    Ok((public_rows, errors))
}

pub(crate) fn build_snapshot(
    session_id: &str,
    harness: &str,
    entry_state: &str,
    manifest: &[Value],
    errors: &[String],
) -> Option<Value> {
    if session_id.is_empty() {
        return None;
    }
    let source_hashes: Vec<&str> = manifest
        .iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("observed"))
        .filter_map(|row| row.get("content_hash").and_then(Value::as_str))
        .collect();
    let context_bytes: usize = manifest
        .iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("observed"))
        .filter_map(|row| row.get("bytes").and_then(Value::as_u64))
        .map(|b| b as usize)
        .sum();
    let context_hash = if source_hashes.is_empty() {
        None
    } else {
        let mut hasher = Sha256::new();
        hasher.update(source_hashes.join("\n").as_bytes());
        Some(format!("{:x}", hasher.finalize()))
    };
    Some(json!({
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        "type": "context_snapshot",
        "source": "hook",
        "data": {
            "session_id": session_id,
            "harness": harness,
            "entry_state": entry_state,
            "context_bytes": context_bytes,
            "estimated_tokens": (context_bytes + 3) / 4,
            "context_hash": context_hash,
            "source_hashes": source_hashes,
            "source_manifest": manifest,
            "measurement_complete": errors.is_empty(),
            // Structured count of the timeout errors, so a reader never has
            // to parse this producer's error wording to spot a measured
            // partial snapshot.
            "measurement_timeouts": errors
                .iter()
                .filter(|e| e.contains("timed out after"))
                .count(),
            "measurement_errors": errors,
        },
    }))
}

#[cfg(test)]
#[path = "context_run_tests.rs"]
mod tests;
