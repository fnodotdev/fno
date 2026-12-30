//! Where the rules decide() reads come from: the shipped default table, the
//! project rule files (a tracked `.fno-rules/` dot-dir, the codex `rules/`
//! precedent), and the live laws with their imported triggers. An unreadable
//! store is `Err` naming the path; every other source degrades to an
//! `unread` entry and the rest still ship, so a caller renders `Unread:`
//! lines, never zero-rule silence.

use crate::decision_index;
use crate::rules::{parse_file, Rule};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::decisions_cache::StoreKey;

/// The shipped default table, beside `event_rules.toml`. Project-neutral
/// rows every install gets; the shape follows how codex and opencode define
/// rules (ruling d-6fb65dbc): structural pattern in, one decision word out.
/// `event_rules.<id>` config flips any row, the Stop table's namespace.
pub(crate) const SHIPPED: &str = include_str!("../rules-defaults.toml");

/// The assembled rule set decide() reads. `version` folds the law count and
/// the trigger count, so a future resident host can cache on it.
pub struct RuleSet {
    pub rules: Vec<Rule>,
    /// The live law rows the set was built from, newest first: the stage
    /// block renders a law fire from its row.
    pub laws: decision_index::Index,
    /// Per-source reasons a source answered nothing; callers render `Unread:`.
    pub unread: Vec<String>,
    pub version: String,
}

/// The rules decide() reads, as a hook or door fire gets them: from the
/// daemon's cache when one answers, else built in process. Building costs
/// a read of the whole store (~210 ms measured 2026-11-13, every tool call),
/// so the daemon builds once per store change and serves the rest. A set
/// that cannot build serves no rules and names the reason in `unread`.
pub fn rule_set_fast(cwd: &Path) -> ServedRules {
    let graph = crate::graph_get::default_graph_path();
    if RESIDENT.load(std::sync::atomic::Ordering::Relaxed) {
        return ServedRules::clone(&cached_rules(&graph, cwd));
    }
    if let Some(served) = ask_daemon(&graph, cwd) {
        return served;
    }
    // Named once per hook fire; a door (merge, spawn, send) stays quiet.
    if std::env::var_os("FNO_HOOK_CONTEXT").is_some() {
        eprintln!("rules: no daemon answered agent.rule-set; built the rule set in process");
    }
    ServedRules::of(rule_set_in(&graph, cwd))
}

/// The part of a [`RuleSet`] decide() reads, the shape the daemon serves.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ServedRules {
    pub rules: Vec<Rule>,
    pub unread: Vec<String>,
}

impl ServedRules {
    fn of(built: Result<RuleSet, String>) -> Self {
        match built {
            Ok(set) => ServedRules {
                rules: set.rules,
                unread: set.unread,
            },
            Err(reason) => ServedRules {
                rules: Vec::new(),
                unread: vec![format!("the rule set ({reason})")],
            },
        }
    }
}

/// `agent.rule-set` params: the caller's cwd and its own graph path, so a
/// session pinned to another store reads that store's laws.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct RuleSetParams {
    cwd: String,
    graph: String,
}

/// Set in the daemon by its first `agent.rule-set` answer: from then on its
/// own fires read the cache directly instead of calling their own socket.
static RESIDENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A daemon answer is a cache read; a round trip this slow means it is
/// wedged, and the caller builds in process instead.
const ASK_BUDGET: std::time::Duration = std::time::Duration::from_millis(300);

fn ask_daemon(graph: &Path, cwd: &Path) -> Option<ServedRules> {
    let sock = crate::client::client_sock(&crate::paths::AgentsHome::from_env());
    let result = crate::protocol::blocking_call(
        &sock,
        "agent.rule-set",
        json!({ "cwd": cwd.to_string_lossy(), "graph": graph.to_string_lossy() }),
        ASK_BUDGET,
    )?;
    serde_json::from_value(result).ok()
}

/// The daemon handler: one cached set per graph and cwd.
pub(crate) fn rule_set_rpc<C>(
    _ctx: &C,
    req: &crate::protocol::Request,
) -> crate::protocol::Response {
    RESIDENT.store(true, std::sync::atomic::Ordering::Relaxed);
    let params: RuleSetParams = serde_json::from_value(req.params.clone()).unwrap_or_default();
    if params.cwd.is_empty() {
        return crate::protocol::Response::err(
            req.id,
            crate::protocol::ErrorCode::InvalidParams,
            "agent.rule-set needs params.cwd",
        );
    }
    let graph = Some(params.graph)
        .filter(|g| !g.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(crate::graph_get::default_graph_path);
    let served = cached_rules(&graph, Path::new(&params.cwd));
    match serde_json::to_value(&*served) {
        Ok(v) => crate::protocol::Response::ok(req.id, v),
        Err(e) => crate::protocol::Response::err(
            req.id,
            crate::protocol::ErrorCode::Internal,
            e.to_string(),
        ),
    }
}

/// How long an assembled set serves over one law read: config flips and
/// project rule files carry no stamp in the key.
const CACHE_MAX_AGE: Duration = Duration::from_secs(5);
const CACHE_CWDS: usize = 64;

struct Cached {
    dir: Option<(u64, std::time::SystemTime)>,
    laws: Arc<Laws>,
    built: Instant,
    rules: Arc<ServedRules>,
}

type CacheKey = (PathBuf, PathBuf);

static CACHE: OnceLock<Mutex<BTreeMap<CacheKey, Cached>>> = OnceLock::new();

fn file_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The graph half of a set: the live laws, their imported triggers, and the
/// sources that answered nothing. Reading them costs a whole decision-store
/// read, and it is the same for every cwd, so one build per decision written
/// serves them all.
struct Laws {
    rows: Vec<Value>,
    damaged: usize,
    triggers: BTreeMap<String, Value>,
    unread: Vec<String>,
}

/// Why a set could not be built: the reason an `unread` line names.
struct LawsUnread(String);

struct CachedLaws {
    /// None when the store's version could not be read: such an entry serves
    /// its floor and is then rebuilt.
    key: Option<StoreKey>,
    built: Instant,
    /// When `key` last matched the store.
    checked: Instant,
    laws: Arc<Laws>,
}

static LAWS: OnceLock<Mutex<BTreeMap<PathBuf, CachedLaws>>> = OnceLock::new();

/// How long a law read serves with no look at the store. The look reads the
/// decision rows' version, and a fleet's hook fires come many times a second.
/// A law ruled now binds within this window.
const LAW_FLOOR: Duration = Duration::from_secs(10);

/// How long a law read serves over unchanged decisions. A dated law expires
/// by the clock and a node-bound law by its node's close: neither writes a
/// decision, so this bounds how long such a law outlives its expiry.
const LAW_MAX_AGE: Duration = Duration::from_secs(60);

/// One law build at a time. Under load a build takes seconds, and every hook
/// RPC that found the cache stale used to start its own: a herd that kept the
/// law read on top of the daemon profile with any floor.
static LAW_BUILD: Mutex<()> = Mutex::new(());

/// How old an answer may be when another thread is already rebuilding it.
const LAW_STALE_MAX: Duration = Duration::from_secs(60);

/// The cached laws for `graph` when the entry passes `fresh`.
fn law_hit(graph: &Path, fresh: impl Fn(&CachedLaws) -> bool) -> Option<Arc<Laws>> {
    let map = LAWS.get_or_init(Default::default).lock().ok()?;
    map.get(graph)
        .filter(|hit| fresh(*hit))
        .map(|hit| Arc::clone(&hit.laws))
}

fn cached_laws(graph: &Path) -> Result<Arc<Laws>, LawsUnread> {
    let current =
        |hit: &CachedLaws| hit.checked.elapsed() < LAW_FLOOR && hit.built.elapsed() < LAW_MAX_AGE;
    if let Some(laws) = law_hit(graph, current) {
        return Ok(laws);
    }
    // Another thread is building: serve its predecessor instead of joining
    // the herd. With no answer to serve, wait for the build and take it.
    let _build = match LAW_BUILD.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            if let Some(laws) = law_hit(graph, |hit| hit.built.elapsed() < LAW_STALE_MAX) {
                return Ok(laws);
            }
            LAW_BUILD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    };
    if let Some(laws) = law_hit(graph, current) {
        return Ok(laws);
    }
    // Taken before the read: a ruling landing mid-read leaves an old key.
    let checked = Instant::now();
    let key = super::decisions_cache::store_key(graph, &decision_index::graph_journal(graph));
    if let Ok(mut map) = LAWS.get_or_init(Default::default).lock() {
        if let Some(hit) = map.get_mut(graph) {
            if key.is_some() && hit.key == key && hit.built.elapsed() < LAW_MAX_AGE {
                hit.checked = checked;
                return Ok(Arc::clone(&hit.laws));
            }
        }
    }
    let laws = Arc::new(read_laws(graph)?);
    if let Ok(mut map) = LAWS.get_or_init(Default::default).lock() {
        if map.len() >= CACHE_CWDS {
            map.clear();
        }
        map.insert(
            graph.to_path_buf(),
            CachedLaws {
                key,
                built: checked,
                checked,
                laws: Arc::clone(&laws),
            },
        );
    }
    Ok(laws)
}

fn cached_rules(graph: &Path, cwd: &Path) -> Arc<ServedRules> {
    let laws = match cached_laws(graph) {
        Ok(laws) => laws,
        // Served, never cached: the next fire retries.
        Err(LawsUnread(reason)) => return Arc::new(ServedRules::of(Err(reason))),
    };
    let dir = project_rules_dir(cwd).and_then(|dir| file_stamp(&dir));
    let key: CacheKey = (graph.to_path_buf(), cwd.to_path_buf());
    let cache = CACHE.get_or_init(Default::default);
    if let Ok(map) = cache.lock() {
        if let Some(hit) = map.get(&key) {
            if Arc::ptr_eq(&hit.laws, &laws)
                && hit.dir == dir
                && hit.built.elapsed() < CACHE_MAX_AGE
            {
                return Arc::clone(&hit.rules);
            }
        }
    }
    let built = assemble_laws(cwd, &laws).map_err(|LawsUnread(reason)| reason);
    let failed = built.is_err();
    let rules = Arc::new(ServedRules::of(built));
    // A failed build is served, never cached: the next fire retries.
    if failed {
        return rules;
    }
    if let Ok(mut map) = cache.lock() {
        // An entry past its age never serves again, yet it would pin its
        // rule set and the law read it was built from.
        map.retain(|_, held| held.built.elapsed() < CACHE_MAX_AGE);
        // A bound, not an LRU: past it the next builds refill the map.
        if map.len() >= CACHE_CWDS {
            map.clear();
        }
        map.insert(
            key,
            Cached {
                dir,
                laws,
                built: Instant::now(),
                rules: Arc::clone(&rules),
            },
        );
    }
    rules
}

fn assemble_laws(cwd: &Path, laws: &Laws) -> Result<RuleSet, LawsUnread> {
    let index = decision_index::Index {
        rows: laws.rows.clone(),
        damaged: laws.damaged,
    };
    assemble(cwd, index, &laws.triggers, laws.unread.clone()).map_err(LawsUnread)
}

pub fn rule_set(cwd: &Path) -> Result<RuleSet, String> {
    rule_set_in(&crate::graph_get::default_graph_path(), cwd)
}

/// The set for one named graph, so a keeper serving a non-default graph
/// assembles against the store it owns, not the layout default. The journal
/// derives from the graph path: the home journal would name another store's
/// laws, and a bad graph path would answer ok with them missing.
pub fn rule_set_in(graph: &Path, cwd: &Path) -> Result<RuleSet, String> {
    read_laws(graph)
        .and_then(|laws| assemble_laws(cwd, &laws))
        .map_err(|LawsUnread(reason)| reason)
}

/// The live laws and their imported triggers, read from one graph's store.
fn read_laws(graph: &Path) -> Result<Laws, LawsUnread> {
    let jsonl = decision_index::graph_journal(graph);
    let (rows, damaged) = decision_index::read_store_rows(graph, &jsonl).map_err(LawsUnread)?;
    let mut live = decision_index::derive_rows(rows, damaged);
    decision_index::drop_expired(&mut live, graph);
    let laws = decision_index::laws_of(live);
    let (triggers, unread) = match decision_index::read_law_triggers(&jsonl) {
        Ok(t) => (t, Vec::new()),
        Err(reason) => (
            BTreeMap::new(),
            vec![format!("the law_trigger journal ({reason})")],
        ),
    };
    Ok(Laws {
        rows: laws.rows,
        damaged: laws.damaged,
        triggers,
        unread,
    })
}

/// The set from an already-read law index and its triggers: the shipped
/// table, the project files, then one rule per live law.
pub fn assemble(
    cwd: &Path,
    laws: decision_index::Index,
    triggers: &BTreeMap<String, Value>,
    mut unread: Vec<String>,
) -> Result<RuleSet, String> {
    let mut rules = Vec::new();

    // (a) The shipped table, with `event_rules.<id>` config flips.
    let shipped = parse_file(SHIPPED).map_err(|e| format!("the shipped rule table: {e}"))?;
    let flips = event_rule_flips(cwd);
    for rule in shipped.rule {
        if flips.get(&rule.id).copied().unwrap_or(rule.default) {
            rules.push(rule);
        }
    }

    // (b) The project's own rule files.
    if let Some(dir) = project_rules_dir(cwd).filter(|d| d.is_dir()) {
        let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|x| x == "toml").unwrap_or(false))
                .collect(),
            Err(reason) => {
                unread.push(format!("the project rule dir ({reason})"));
                Vec::new()
            }
        };
        files.sort();
        for file in files {
            match std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| crate::rules::parse_table(&text))
            {
                Ok(mut r) => rules.append(&mut r),
                Err(e) => unread.push(format!("{} ({e})", file.display())),
            }
        }
    }

    // (c) The live laws: an imported trigger wins, a `paths` row becomes a
    // pre-tool path rule, and a law with neither is the implicit tier-1
    // inform rule (the STAGES keyword fallback's replacement).
    let here =
        crate::law_match::resolve_project(Some(cwd), &crate::law_match::settings_sources()).ok();
    let beaten = conflict_losers(&laws.rows, here.as_deref());
    for row in &laws.rows {
        let Some(id) = row.get("decision_id").and_then(Value::as_str) else {
            continue;
        };
        if beaten.contains(id) {
            continue;
        }
        // A machine or person scope is judged here, at build, because no
        // event carries an identity and `rules.rs` refuses those scopes.
        let scope = decision_index::row_scope(row);
        let identity = decision_index::binds_here(scope);
        if identity == Some(false) || !crate::law_when::row_active(row, false) {
            continue;
        }
        let subject = row.get("subject").and_then(Value::as_str).unwrap_or("");
        if let Some(tr) = triggers.get(id) {
            match tr.get("trigger_kind").and_then(Value::as_str) {
                // grant, retire and superseded-pair are record-keeping; the
                // live-laws read already applied the retirement. A native
                // family yields no rule: the door's own probes read those rows.
                Some("disposition") => {}
                Some("rule") => match imported_rule(tr) {
                    Some(mut r) => {
                        cap_law_deny(&mut r);
                        rules.push(r);
                    }
                    None => unread.push(format!(
                        "decision {id}: its imported rule row does not parse"
                    )),
                },
                _ => unread.push(format!("decision {id}: unknown trigger_kind")),
            }
            continue;
        }
        let paths = law_paths(row);
        let action = law_strength(row);
        let mut scope_line = if scope == "global" || identity.is_some() {
            String::new()
        } else {
            format!("\nscope = \"{}\"", toml_escape(scope))
        };
        if let Some(until) = row.get("until").and_then(Value::as_str) {
            scope_line.push_str(&format!("\nexpires = \"{}\"", toml_escape(until)));
        }
        let selector = Selector::of(row);
        let at_skill = selector
            .at_skill
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // A decision that names its skill fires there every time (tier 0),
        // never by ranked chance.
        let body = if let Some(skill) = at_skill {
            format!(
                "id = \"law-{id}\"\nlaw = \"{id}\"{scope_line}\naction = \"{action}\"\ntext = \"{}\"\n[rule.when]\nevents = [\"prompt\", \"skill\"]\nskills = [\"{}\"]",
                toml_escape(&law_decision(row)),
                toml_escape(skill.trim_start_matches(['/', '$'])),
            )
        } else if paths.is_empty() {
            format!(
                "id = \"law-{id}\"\nlaw = \"{id}\"{scope_line}\naction = \"{action}\"\n[rule.when]\nretrieval = \"{}\"\nevents = [\"prompt\", \"skill\"]",
                toml_escape(&format!(
                    "{subject} {}",
                    law_decision(row)
                )),
            )
        } else {
            let globs = paths
                .iter()
                .map(|p| format!("\"{}\"", toml_escape(p)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "id = \"law-{id}\"\nlaw = \"{id}\"{scope_line}\naction = \"{action}\"\n[rule.when]\nevents = [\"pre-tool\"]\ntools = [\"Edit\", \"Write\"]\npaths = [{globs}]",
            )
        };
        match toml_rule(&body) {
            Some(mut r) => {
                r.filters = row_filters(row);
                rules.push(r);
            }
            None => unread.push(format!(
                "decision {id}: its implicit rule row does not parse"
            )),
        }
        // A law about an action also fires at the action (tier 0), beside
        // the prompt rule above; `drop_seen` keys on rule id, so the two
        // never dedupe each other.
        for (suffix, when) in crate::law_at::LawAt::of(row).when_lines(toml_escape) {
            let body = format!(
                "id = \"law-{id}{suffix}\"\nlaw = \"{id}\"{scope_line}\naction = \"{action}\"\ntext = \"{}\"\n[rule.when]\n{when}",
                toml_escape(&law_decision(row)),
            );
            match toml_rule(&body) {
                Some(mut r) => {
                    r.filters = row_filters(row);
                    rules.push(r);
                }
                None => unread.push(format!("decision {id}: its action rule row does not parse")),
            }
        }
    }

    // `until <node> closes` resolves at build: a closed node drops its rule.
    rules.retain(|r| !until_node_closed(r));

    let version = format!("laws={};triggers={}", laws.rows.len(), triggers.len());
    Ok(RuleSet {
        rules,
        laws,
        unread,
        version,
    })
}

/// One decision as a door or hook sees it: the answer, plus the sources
/// that could not be read. Rules never fail a door closed: an unreadable
/// rule set answers allow, and the reason rides `unread`.
pub struct Ruling {
    pub decision: crate::rules::Decision,
    pub unread: Vec<String>,
}

/// Build the set, decide one event, and log every fire as a `rule`
/// decision span. The one call every decision point makes.
pub fn rule(cwd: &Path, ev: &crate::rules::Event) -> Ruling {
    let today = chrono::Local::now().date_naive();
    let mut set = rule_set_fast(cwd);
    // Filters read this session's facts, so they are judged here, in the
    // caller's process, never at build in the daemon that serves the set.
    set.rules
        .retain(|r| filters_hold(r, &mut crate::law_filters::session_fact));
    let (decision, unread) = (crate::rules::decide(&set.rules, ev, today), set.unread);
    log_fires(cwd, ev, &decision);
    Ruling { decision, unread }
}

/// The block verdict's refusal sentence for a door caller, or `None` when
/// the door proceeds. A fire never fails a door on its own error: an unread
/// source answers `None` and rides `advisory_lines`.
pub fn block_sentence(ruling: &Ruling) -> Option<String> {
    (ruling.decision.verdict == "block")
        .then(|| format!("Refused by rule: {}", ruling.decision.reasons.join("; ")))
}

/// The lines a door prints so a fire is never silent: every warn and
/// inject fire, plus the sources that could not be read. A block never
/// reaches here; the door refused on `block_sentence` first.
pub fn advisory_lines(ruling: &Ruling) -> Vec<String> {
    let mut out: Vec<String> = ruling
        .decision
        .fires
        .iter()
        .map(|f| format!("rule {}: {}: {}", f.action, f.rule, f.text))
        .collect();
    out.extend(ruling.unread.iter().map(|r| format!("Unread: {r}")));
    out
}

/// The first node-id-shaped token in free text (a `Fixes <node>`), the
/// node a door event names when its caller carries one only as prose.
pub fn node_in_text(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|t| {
            t.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_lowercase()
        })
        .find(|t| crate::law_match::matches_node_id_shape(t))
}

/// The event kinds with a wired decide() site: the four hook points and
/// the four doors. A rule whose events name only anything else reports
/// under `unwired` in the rules report.
pub(crate) const WIRED_EVENTS: &[&str] = &[
    "prompt",
    "skill",
    "pre-tool",
    "door:merge",
    "door:send",
    "door:spawn",
    "plan-start",
];

/// The `rules-import` door: validate the file through the rules-check
/// validator, demand the operator floor through the law door's resolver,
/// then append one `law_trigger` event per rule that carries `law`. The
/// raw `[[rule]]` block rides verbatim as the row's `rule_toml`; the read
/// side parses it back with the same parser. Exit 0 imported, 2 unreadable
/// input, 3 refused, 1 store failure.
pub fn run_rules_import(file: &str) -> i32 {
    match rules_import_inner(file) {
        Ok(imported) => {
            println!("rules-import: {imported} decision trigger(s) imported");
            0
        }
        Err((code, message)) => {
            eprintln!("rules-import: {message}");
            code
        }
    }
}

fn rules_import_inner(file: &str) -> Result<usize, (i32, String)> {
    let text = std::fs::read_to_string(file).map_err(|e| (2, format!("{file}: {e}")))?;
    // The authority floor answers before any store read or validation, so
    // an agent caller learns only the refusal, never the file's contents.
    let caller = crate::law_match::resolve_caller().map_err(|m| (3, m))?;
    if caller.authority != "operator" {
        return Err((3, format!(
            "writing law_trigger rows demands the operator floor; this caller resolves {}. Run the import from the user's terminal.",
            caller.authority
        )));
    }
    let index = match decision_index::default_store_live() {
        Ok(rows) => decision_index::laws_of(rows),
        Err(e) => return Err((1, format!("the decision index: {e}"))),
    };
    let check = crate::rules_check::check_answer(&text, &index.rows);
    if check.get("ok") != Some(&json!(true)) {
        let msg = check
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the rule file does not validate");
        return Err((3, msg.to_string()));
    }
    let rules = crate::rules::parse_table(&text).map_err(|e| (3, format!("{e}")))?;
    let bodies = rule_bodies(&text);
    let path = decision_index::default_state_path("decisions.jsonl");
    let mut imported = 0;
    for (rule, body) in rules.iter().zip(bodies.iter()) {
        let Some(law_id) = rule.law.as_deref() else {
            continue;
        };
        let envelope = json!({
            "ts": chrono::Utc::now().to_rfc3339(),
            "type": "law_trigger",
            "source": "backlog",
            "data": {"decision_id": law_id, "trigger_kind": "rule", "rule_toml": body},
        });
        crate::event_store::append_envelope(&path, &envelope.to_string(), None)
            .map_err(|e| (1, e.to_string()))?;
        imported += 1;
    }
    Ok(imported)
}

/// The raw `[[rule]]` block bodies in file order: the text between one
/// `[[rule]]` header and the next, so the import stores the caller's own
/// TOML instead of re-serializing the parsed rule.
fn rule_bodies(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        if line.trim() == "[[rule]]" {
            if let Some(body) = cur.take() {
                if !body.trim().is_empty() {
                    out.push(body.trim_end().to_string());
                }
            }
            cur = Some(String::new());
        } else if let Some(body) = cur.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some(body) = cur {
        if !body.trim().is_empty() {
            out.push(body.trim_end().to_string());
        }
    }
    out
}

/// The `rules-report` mode: per-rule counts over the `rule` decision spans
/// the hook and door sites write, plus `never_fired`, `unwired` and
/// `unevaluated` over the live set. A report with an unreadable journal or
/// live set still answers, with the reason on the answer.
pub fn rules_report(since: Option<&str>) -> Value {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    rules_report_in(&cwd, since)
}

/// The report over the fire log `cwd` resolves: the same store `rule()`
/// writes for a caller in that directory.
fn rules_report_in(cwd: &Path, since: Option<&str>) -> Value {
    let window = since.unwrap_or("7d");
    let cutoff = report_cutoff(window);
    let mut fired: BTreeMap<String, Value> = BTreeMap::new();
    let journal = crate::paths::project_journal(cwd);
    let mut unread: Vec<String> = Vec::new();
    let query = crate::event_store::EventQuery {
        since_ms: Some(cutoff * 1000),
        ..crate::event_store::EventQuery::of_types(&["decision_span"])
    };
    match crate::law_match::project_rows_in(cwd, &query) {
        Ok(rows) => {
            for row in rows {
                let Ok(row) = serde_json::from_str::<Value>(&row.line) else {
                    continue;
                };
                let data = row.get("data").cloned().unwrap_or(Value::Null);
                if data.get("span_kind").and_then(Value::as_str) != Some("rule") {
                    continue;
                }
                let Some(id) = data.get("rule").and_then(Value::as_str).map(str::to_owned) else {
                    continue;
                };
                let ts = row.get("ts").and_then(Value::as_str).unwrap_or("");
                let entry = fired.entry(id).or_insert_with(
                    || json!({"fires": 0, "blocks": 0, "warns": 0, "last_fired": ""}),
                );
                let obj = entry.as_object_mut().expect("shaped above");
                let mut bump = |key: &str| {
                    let n = obj.get(key).and_then(Value::as_i64).unwrap_or(0);
                    obj.insert(key.to_string(), json!(n + 1));
                };
                bump("fires");
                match data.get("verdict").and_then(Value::as_str) {
                    Some("block") => bump("blocks"),
                    Some("warn") => bump("warns"),
                    _ => {}
                }
                let last = obj.get("last_fired").and_then(Value::as_str).unwrap_or("");
                if ts > last {
                    obj.insert("last_fired".to_string(), json!(ts));
                }
            }
        }
        Err(reason) => unread.push(format!("the fire log at {} ({reason})", journal.display())),
    }
    let mut answer = json!({"ok": true, "since": window, "rules": fired});
    match rule_set(cwd) {
        Ok(set) => {
            let (never, unwired, unevaluated) = classify_live(&set.rules, &fired);
            answer["never_fired"] = json!(never);
            answer["unwired"] = json!(unwired);
            answer["unevaluated"] = json!(unevaluated);
        }
        Err(reason) => {
            answer["never_fired"] = json!([]);
            answer["unwired"] = json!([]);
            answer["unevaluated"] = json!([]);
            unread.push(format!("the rule set ({reason})"));
        }
    }
    if !unread.is_empty() {
        answer["unread"] = json!(unread);
    }
    answer
}

/// The `rules-explain` mode: every live rule read against one event, with the
/// status and the clause that held or failed. An event that names no project
/// takes the cwd's, as the hook does. Rules a caller cannot read ride
/// `unread`, so a short list is never mistaken for a short rule set.
pub fn rules_explain(mut ev: crate::rules::Event) -> Value {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if ev.project.is_none() {
        ev.project =
            crate::law_match::resolve_project(Some(&cwd), &crate::law_match::settings_sources())
                .ok();
    }
    let today = chrono::Local::now().date_naive();
    match rule_set(&cwd) {
        Ok(set) => {
            let rows = crate::rules::explain(&set.rules, &ev, today);
            let applies = rows.iter().filter(|r| r.status == "applies").count();
            let mut answer = json!({"ok": true, "event": ev.kind, "project": ev.project, "applies": applies, "rules": rows});
            if !set.unread.is_empty() {
                answer["unread"] = json!(set.unread);
            }
            answer
        }
        Err(reason) => json!({"ok": false, "error": format!("the rule set ({reason})")}),
    }
}

/// `never_fired`, `unwired`, `unevaluated` over the live rules against the
/// window's fire counts. Pure, so the report's lists have a hermetic shape.
fn classify_live(
    rules: &[Rule],
    fired: &BTreeMap<String, Value>,
) -> (Vec<String>, Vec<Value>, Vec<String>) {
    let mut never = Vec::new();
    let mut unwired = Vec::new();
    let mut unevaluated = Vec::new();
    for r in rules {
        if r.tier() == 2 {
            unevaluated.push(r.id.clone());
            continue;
        }
        let off_wire = !r.when.events.is_empty()
            && r.when
                .events
                .iter()
                .all(|e| !WIRED_EVENTS.contains(&e.as_str()));
        if off_wire {
            unwired.push(json!({"rule": r.id, "events": r.when.events}));
            continue;
        }
        if !fired.contains_key(&r.id) {
            never.push(r.id.clone());
        }
    }
    (never, unwired, unevaluated)
}

/// The cutoff instant for a `7d`-shaped window: one integer, one unit letter
/// (d, h or m). Anything unparseable is the 7-day default.
fn report_cutoff(window: &str) -> i64 {
    let now = chrono::Utc::now().timestamp();
    let digits: String = window.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit = window.trim_start_matches(|c: char| c.is_ascii_digit());
    let n: i64 = digits.parse().unwrap_or(0);
    if n <= 0 {
        return now - 7 * 24 * 3600;
    }
    match unit {
        "h" => now - n * 3600,
        "m" => now - n * 60,
        _ => now - n * 24 * 3600,
    }
}

/// One `decision_span` per fire, `span_kind = "rule"`: the rows the
/// rules report reads. Best-effort; a lost row never changes the answer.
/// A door event dedupes its spans per rule, event and subject set in the
/// doors bucket of the rules-seen cursor: a polled merge preview
/// (`fno do pr status`) re-decides the same door ask on every read, and
/// the span belongs to the ask, not to the poll.
fn log_fires(cwd: &Path, ev: &crate::rules::Event, decision: &crate::rules::Decision) {
    if decision.fires.is_empty() {
        return;
    }
    // The caller's directory names the store, never `FNO_REPO_ROOT`: the
    // hook pins that to the plugin root, and the spans then landed where
    // no reader looks.
    let journal = crate::paths::project_journal(cwd);
    let is_door = ev.kind.starts_with("door:") || ev.kind == "plan-start";
    let trace_id = crate::decision_trace::new_span_id();
    if !is_door {
        for fire in &decision.fires {
            emit_fire_span(&journal, ev, fire, &trace_id);
        }
        return;
    }
    let root = crate::decision_index::default_state_path("rules-seen")
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    // Every prompt and tool call takes this lock, so the rows land after it.
    let mut fresh = Vec::new();
    crate::announce::update_cursor(&root, "rules-seen", "doors", |seen| {
        for fire in &decision.fires {
            let key = format!("span:{}:{}:{}", fire.rule, ev.kind, ev.subjects.join(","));
            if seen.insert(key) {
                fresh.push(fire);
            }
        }
        !fresh.is_empty()
    });
    for fire in fresh {
        emit_fire_span(&journal, ev, fire, &trace_id);
    }
}

/// One `decision_span` per fire, `span_kind = "rule"`: the rows the rules
/// report reads. Best-effort; a lost row never changes the answer.
fn emit_fire_span(
    journal: &Path,
    ev: &crate::rules::Event,
    fire: &crate::rules::Fire,
    trace_id: &str,
) {
    let trace = crate::decision_trace::Trace {
        trace_id: trace_id.to_string(),
        span_id: crate::decision_trace::new_span_id(),
        parent_span_id: None,
        actor_session: ev.session.clone(),
        actor_kind: "worker",
        comms: "chat",
        recipient_session: None,
        recipient_kind: None,
    };
    let mut attrs = serde_json::Map::new();
    attrs.insert("rule".into(), Value::from(fire.rule.clone()));
    attrs.insert(
        "law".into(),
        fire.law.clone().map(Value::from).unwrap_or(Value::Null),
    );
    attrs.insert("event".into(), Value::from(ev.kind.clone()));
    attrs.insert("verdict".into(), Value::from(fire.action.clone()));
    attrs.insert(
        "tool".into(),
        ev.tool.clone().map(Value::from).unwrap_or(Value::Null),
    );
    crate::decision_trace::emit_span_to(journal, "rule", &trace, &attrs).ok();
}

/// One config read per assembly: the whole `event_rules` table, the same
/// namespace `event_rules.rs` reads for the Stop rows.
fn event_rule_flips(cwd: &Path) -> std::collections::HashMap<String, bool> {
    let mut out = std::collections::HashMap::new();
    if let Some(table) =
        crate::agents_config::authority(cwd, crate::trusted_config::TrustedKey::EventRules, None)
    {
        if let Some(map) = table.as_table() {
            for (key, value) in map {
                if let Some(flag) = value.as_bool() {
                    out.insert(key.clone(), flag);
                }
            }
        }
    }
    out
}

/// The rule row an imported `law_trigger` event carries, parsed and popped.
fn imported_rule(trigger: &Value) -> Option<Rule> {
    let text = trigger.get("rule_toml").and_then(Value::as_str)?;
    let mut file = parse_file(&format!("[[rule]]\n{text}")).ok()?;
    file.rule.pop()
}

/// Law-sourced deny rules are capped at warn until their family is made to
/// bind, so the engine ships without changing what binds today. The class
/// clears too, so it derives from the warn action.
fn cap_law_deny(rule: &mut Rule) {
    if rule.law.is_some() && matches!(rule.action.as_str(), "block" | "require-ack") {
        rule.action = "warn".to_string();
        rule.class = None;
    }
}

fn law_paths(row: &Value) -> Vec<String> {
    row.get("paths")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The strength a law was recorded with; a law that names none informs.
fn law_strength(row: &Value) -> &str {
    row.get("strength")
        .and_then(Value::as_str)
        .filter(|s| crate::rules::STRENGTHS.contains(s))
        .unwrap_or("inform")
}

/// How narrow a law's filter is: a person or machine beats a project, a
/// project beats global, and a path list narrows any of them.
fn narrowness(row: &Value) -> u8 {
    let scope = match decision_index::row_scope(row) {
        "global" => 0,
        s if s.starts_with("project:") => 2,
        _ => 4,
    };
    scope + u8::from(!law_paths(row).is_empty())
}

/// The ids that lose a conflict. Two live laws on one subject conflict when
/// both bind here: the narrower filter wins, then the newer row, and the
/// loser drops from the set. A loser never fires and never blocks. A law
/// scoped to another project, or to a project this session cannot name,
/// takes no part: it could not apply here, so it must not beat one that does.
fn conflict_losers(rows: &[Value], project: Option<&str>) -> BTreeSet<String> {
    let mut best: BTreeMap<String, (u8, String, String)> = BTreeMap::new();
    let mut losers = BTreeSet::new();
    for row in rows {
        let Some(id) = row.get("decision_id").and_then(Value::as_str) else {
            continue;
        };
        let subject = row.get("subject").and_then(Value::as_str).unwrap_or("");
        let scope = decision_index::row_scope(row);
        let other_project = scope
            .strip_prefix("project:")
            .is_some_and(|p| Some(p) != project);
        if subject.is_empty() || other_project || decision_index::binds_here(scope) == Some(false) {
            continue;
        }
        let ts = row
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mine = (narrowness(row), ts, id.to_string());
        match best.get(subject) {
            Some(held) if *held >= mine => {
                losers.insert(id.to_string());
            }
            Some(held) => {
                losers.insert(held.2.clone());
                best.insert(subject.to_string(), mine);
            }
            None => {
                best.insert(subject.to_string(), mine);
            }
        }
    }
    losers
}

/// A decision row's string filters, carried onto its rule.
fn row_filters(row: &Value) -> BTreeMap<String, String> {
    Selector::of(row)
        .filters
        .into_iter()
        .filter_map(|(k, v)| Some((k, v.as_str()?.to_string())))
        .collect()
}

/// Where and for whom a decision row fires, read once from the row.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Selector {
    at_skill: Option<String>,
    filters: BTreeMap<String, Value>,
}

impl Selector {
    fn of(row: &Value) -> Self {
        serde::Deserialize::deserialize(row).unwrap_or_default()
    }
}

/// Whether a rule's filters hold for the calling session.
fn filters_hold(rule: &Rule, fact: &mut dyn FnMut(&str) -> Option<Vec<String>>) -> bool {
    if rule.filters.is_empty() {
        return true;
    }
    let row = serde_json::json!({ "filters": rule.filters });
    crate::law_filters::filters_match_with(&row, fact)
}

fn law_decision(row: &Value) -> &str {
    row.get("decision").and_then(Value::as_str).unwrap_or("")
}

fn toml_rule(text: &str) -> Option<Rule> {
    let mut file = parse_file(&format!("[[rule]]\n{text}")).ok()?;
    file.rule.pop()
}

/// A TOML basic-string body: a backslash, a quote, or a control character
/// (an older law row can carry a newline) is escaped.
fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// `until <node> closes` resolves at build time: a node close is a store
/// write, so a closed node drops its rule until the ruling is renewed. An
/// unreadable graph keeps the rule (the ruling source is explicit).
fn until_node_closed(rule: &Rule) -> bool {
    let Some(expires) = &rule.expires else {
        return false;
    };
    let Some(node) = expires
        .strip_prefix("until ")
        .and_then(|rest| rest.strip_suffix(" closes"))
        .map(str::trim)
    else {
        return false;
    };
    crate::backlog::api::node(
        &crate::backlog::api::Store::new(&crate::graph_get::default_graph_path()),
        node,
    )
    .ok()
    .flatten()
    .map(|n| n.completed_at.is_some())
    .unwrap_or(false)
}

/// Where a project's own rules live: a tracked dot-dir (`.fno/` is
/// gitignored, so it cannot hold them), read by every harness through decide.
pub fn project_rules_dir(cwd: &Path) -> Option<PathBuf> {
    let mut dir = cwd.to_path_buf();
    loop {
        if dir.join(".git").exists() {
            return Some(dir.join(".fno-rules"));
        }
        if !dir.pop() {
            return None;
        }
    }
}

#[cfg(test)]
#[path = "rules_source_tests.rs"]
mod tests;
