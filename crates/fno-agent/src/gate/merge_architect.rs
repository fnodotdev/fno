//! One immutable, head-pinned architectural judgment. Process failures warn.

use crate::authorized_merge::{Blocker, PrFacts, Probes, Warning};
use crate::backlog::row_facts::RowFacts;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PROMPT: &str = include_str!("merge_architect/prompt.md");

/// The `gather()` failure text when a bound plan is unreadable at its
/// literal recorded path AND no file of that name sits in this project's
/// own plans folder. `warning_blocker` keys on this prefix to turn that one
/// failure into a blocking refusal instead of the generic advisory warning
/// every other gather/judge failure stays: retrying answers nothing new
/// when the plan is not merely slow to read, it is nowhere this machine
/// looks.
const PLAN_UNAVAILABLE: &str = "architect: bound plan not found on this machine";

pub(crate) fn holds(blocker: &Blocker) -> bool {
    matches!(
        blocker.code.as_str(),
        "architect_misses_plan" | "architect_off_vision" | "architect_plan_missing"
    )
}

/// `record.warning` classified into the blocker it becomes: a plan absent
/// everywhere this machine looks is a refusal a lead can answer - cleared
/// the same way `architect_misses_plan`/`architect_off_vision` are, by a
/// live head grant - never the generic "an instrument could not answer"
/// warning every other gather/judge failure (a flaky gh call, a reader
/// outage) stays. `head_granted` is a thunk so a non-plan warning never
/// pays for the grant probe.
fn warning_blocker(warning: String, head_granted: impl FnOnce() -> bool) -> Blocker {
    if !warning.starts_with(PLAN_UNAVAILABLE) {
        return Blocker::unknown("architect_unavailable", warning);
    }
    if head_granted() {
        return Blocker::unknown(
            "architect_granted",
            format!("a head grant clears the missing plan: {warning}"),
        );
    }
    Blocker::refused("architect_plan_missing", warning)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Fits,
    MissesPlan,
    OffVision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Quote {
    #[serde(default)]
    criterion: String,
    #[serde(default)]
    source: String,
    quote: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Judgment {
    verdict: Verdict,
    unmet: Vec<Quote>,
    conflict: Option<Quote>,
    why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    repo: String,
    pr: u64,
    head: String,
    /// The bound plan body's hash at judgment time. Pre-hash records
    /// deserialize with the empty default and orphan at their old key.
    #[serde(default)]
    plan_sha: String,
    judgment: Option<Judgment>,
    warning: Option<String>,
}

#[derive(Clone, Serialize)]
struct Bundle {
    head: String,
    node: Value,
    plan: String,
    criteria: BTreeMap<String, String>,
    principles: BTreeMap<String, String>,
    vision: BTreeMap<String, String>,
    diff: String,
    diff_truncated: bool,
    files: Vec<String>,
    pr_body: String,
    evidence: Vec<Warning>,
}

fn setting(cwd: &Path, key: &str) -> Option<toml::Value> {
    crate::agents_config::config_value_deep(cwd, &["merge", "architect", key])
}

pub(crate) fn enabled(cwd: &Path) -> bool {
    setting(cwd, "enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

fn bound(cwd: &Path, key: &str, default: u64, maximum: u64) -> u64 {
    setting(cwd, key)
        .and_then(|v| v.as_integer())
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(default)
        .clamp(1, maximum)
}

fn timeout_secs(cwd: &Path) -> u64 {
    bound(cwd, "timeout_secs", 900, 3600)
}

pub(crate) fn operation_budget(cwd: &Path, base_secs: u64) -> Duration {
    let reader = if enabled(cwd) { timeout_secs(cwd) } else { 0 };
    Duration::from_secs(base_secs.saturating_add(reader))
}

fn strings(cwd: &Path, key: &str, defaults: &[&str]) -> Vec<String> {
    setting(cwd, key)
        .and_then(|v| v.as_array().cloned())
        .map(|v| {
            v.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_else(|| defaults.iter().map(|v| (*v).into()).collect())
}

/// The record identity gains the bound plan body's hash: an amended plan at
/// the same head must re-judge, so it lands at a new path and the old record
/// survives as evidence. An unresolvable binding degrades to the head-only
/// key, the shape every pre-hash record was published under.
fn record_path(cwd: &Path, repo: &str, pr: u64, head: &str, plan_sha: &str) -> PathBuf {
    let key = if plan_sha.is_empty() {
        format!("{repo}#{pr}@{head}")
    } else {
        format!("{repo}#{pr}@{head}#{plan_sha}")
    };
    crate::paths::space_dir(cwd)
        .join("state/merge-architect")
        .join(format!("{}.json", blake3::hash(key.as_bytes()).to_hex()))
}

/// Plan file names too generic to trust alone: a real plan uses one of
/// these inside a dedicated subfolder (the multi-plan `00-INDEX.md`
/// convention, or an older `<topic>/plan.md` layout), so matching the bare
/// name by itself risks silently judging against an unrelated plan that
/// happens to share it. The subfolder-qualified candidate below still
/// finds these; only the bare-name fallback skips them.
const GENERIC_PLAN_NAMES: &[&str] = &["plan.md", "00-index.md", "index.md", "readme.md"];

/// The bound plan's text and the file it actually came from: the literal
/// recorded path if readable (its `#anchor` stripped, matching every other
/// `plan_path` reader), else the same name inside this project's own plans
/// folder - first qualified by its parent folder name (a folder-shaped
/// plan's `<topic>/plan.md` shape), then the bare name alone when that name
/// is not one of [`GENERIC_PLAN_NAMES`]. A node bound on another machine
/// names a path only that machine has, but every plan lands under one
/// `plans/` folder, so the name (and a folder-shaped plan's parent) is the
/// portable part. `None` when nothing above holds a readable file. The one
/// lookup both of this file's plan readers share.
fn resolve_plan_file(raw: &str, root: &Path) -> Option<(String, PathBuf)> {
    let raw = raw.split('#').next().unwrap_or(raw);
    let literal = root.join(raw);
    if let Ok(text) = std::fs::read_to_string(&literal) {
        return Some((text, literal));
    }
    let path = Path::new(raw);
    let name = path.file_name()?;
    let plans_dir = crate::plans_path::plans_content_dir(root)?;
    if let Some(parent_name) = path.parent().and_then(Path::file_name) {
        let nested = plans_dir.join(parent_name).join(name);
        if nested != literal {
            if let Ok(text) = std::fs::read_to_string(&nested) {
                return Some((text, nested));
            }
        }
    }
    let lname = name.to_string_lossy();
    if GENERIC_PLAN_NAMES
        .iter()
        .any(|g| lname.eq_ignore_ascii_case(g))
    {
        return None;
    }
    let local = plans_dir.join(name);
    if local == literal {
        return None;
    }
    std::fs::read_to_string(&local)
        .ok()
        .map(|text| (text, local))
}

/// The bound plan body's blake3, read through the same lookup `gather`
/// reads. Empty on any leg failing: a fingerprint must never fabricate a
/// mismatch, it must fall back to the head-only identity.
fn plan_sha_at(cwd: &Path, node: &Value) -> String {
    let Some(path) = RowFacts::of(node).and_then(|row| row.plan_path().as_str()) else {
        return String::new();
    };
    let root = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    resolve_plan_file(path, &root)
        .map(|(plan, _)| blake3::hash(plan.as_bytes()).to_hex().to_string())
        .unwrap_or_default()
}

/// The fingerprint for the gate path, resolved exactly as `gather` resolves
/// the bundle's plan.
fn plan_sha(cwd: &Path, facts: &PrFacts) -> String {
    bound_node(cwd, facts)
        .map(|node| plan_sha_at(cwd, &node))
        .unwrap_or_default()
}

/// The fingerprint for the cache path. The PR-body fallback keys of
/// `gather` are unavailable here, so a PR bound only through its body
/// degrades to the head-only material: the row never fresh-serves, which is
/// the safe direction, and the gate still re-judges through `plan_sha`.
fn bound_plan_sha(cwd: &Path, pr: u64) -> String {
    crate::authorized_merge::pr_bound_entry(cwd, pr)
        .map(|node| plan_sha_at(cwd, &node))
        .unwrap_or_default()
}

pub(crate) fn cache_material(cwd: &Path, repo: &str, pr: u64, head: &str) -> String {
    let plan = bound_plan_sha(cwd, pr);
    let record = match std::fs::read(record_path(cwd, repo, pr, head, &plan)) {
        Ok(bytes) => blake3::hash(&bytes).to_hex().to_string(),
        Err(e) => format!("{:?}", e.kind()),
    };
    let subject = crate::merge_grant::head_grant_subject(repo, pr as i64, head);
    let grants =
        crate::decision_index::default_store_live_for_subject(&subject).map(|index| index.rows);
    format!("{}|{plan}|{record}|{grants:?}", enabled(cwd))
}

fn read(
    path: &Path,
    repo: &str,
    facts: &PrFacts,
    plan_sha: &str,
) -> Result<Option<Record>, String> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("architect record unreadable: {e}")),
    };
    let record: Record =
        serde_json::from_slice(&text).map_err(|e| format!("invalid architect record: {e}"))?;
    if record.repo != repo || record.pr != facts.number || record.head != facts.head_sha {
        return Err("architect record names a different repository, PR or head".into());
    }
    if record.plan_sha != plan_sha {
        return Err("architect record names a different plan revision".into());
    }
    if record.judgment.is_some() == record.warning.is_some()
        || record
            .judgment
            .as_ref()
            .is_some_and(|j| j.why.trim().is_empty())
        || record.warning.as_ref().is_some_and(|w| w.trim().is_empty())
    {
        return Err("architect record must contain one judgment or an unavailable reason".into());
    }
    Ok(Some(record))
}

fn publish(path: &Path, record: &Record) -> Result<(), String> {
    let dir = path.parent().ok_or("architect store has no parent")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(staged.as_file_mut(), record).map_err(|e| e.to_string())?;
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    staged.persist_noclobber(path).map_err(|e| e.to_string())?;
    Ok(())
}

fn numbered(text: &str, pattern: &str, prefix: &str) -> BTreeMap<String, String> {
    let re = regex::Regex::new(pattern).expect("literal numbered-source pattern");
    let markers: Vec<_> = re.captures_iter(text).collect();
    markers
        .iter()
        .enumerate()
        .map(|(i, marker)| {
            let start = marker.get(0).unwrap().start();
            let end = markers
                .get(i + 1)
                .map(|m| m.get(0).unwrap().start())
                .unwrap_or(text.len());
            (
                format!("{prefix}{}", &marker[1]),
                text[start..end].to_owned(),
            )
        })
        .collect()
}

fn section(text: &str, heading: &str) -> Result<String, String> {
    let doc = crate::plan_doc::doc::load_plan_text(text)
        .map_err(|e| format!("cannot read {heading}: {e}"))?;
    Ok(doc
        .sections
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(heading))
        .map(|(_, body)| body)
        .unwrap_or_default())
}

fn criteria(plan: &str) -> Result<BTreeMap<String, String>, String> {
    let parsed = crate::plan_doc::criteria::compile_criteria(
        &section(plan, "Acceptance Criteria")?,
        "bound plan",
    )
    .map_err(|e| e.to_string())?;
    let mut sources: BTreeMap<_, _> = parsed
        .iter()
        .map(|c| (c.code.clone(), c.text.clone()))
        .collect();
    for criterion in &parsed {
        let base = criterion.code.split('-').next().unwrap();
        if parsed
            .iter()
            .filter(|c| c.code.split('-').next() == Some(base))
            .count()
            == 1
        {
            sources.insert(base.to_owned(), criterion.text.clone());
        }
    }
    Ok(sources)
}

fn comparison_path(details: &Value, head: &str) -> Result<(String, u64), String> {
    if details.pointer("/head/sha").and_then(Value::as_str) != Some(head) {
        return Err("PR head moved while collecting architect evidence".into());
    }
    let base = details
        .pointer("/base/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("immutable diff base unavailable")?;
    let count = details
        .get("changed_files")
        .and_then(Value::as_u64)
        .ok_or("changed-file count unavailable")?;
    Ok((
        format!("repos/{{owner}}/{{repo}}/compare/{base}...{head}"),
        count,
    ))
}

fn file_names(comparison: &Value, expected: u64) -> Result<Vec<String>, String> {
    let files = comparison
        .get("files")
        .and_then(Value::as_array)
        .ok_or("immutable changed-file list unavailable")?;
    let names: Result<Vec<_>, String> = files
        .iter()
        .map(|file| {
            file.get("filename")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or("changed filename unavailable".into())
        })
        .collect();
    let names = names?;
    if names.len() as u64 != expected {
        return Err("immutable changed-file list is incomplete".into());
    }
    Ok(names)
}

/// The pure half of the gate's binding: the node whose plan a judgment for
/// this PR must read, from the already-read graph rows. `gather` and the
/// `plan_sha` fingerprint share it, so both always name the same plan.
fn bind_from(entries: &[Value], cwd: &Path, facts: &PrFacts) -> Option<Value> {
    crate::authorized_merge::pr_bound_entry(cwd, facts.number).or_else(|| {
        let keys = crate::org_board::prs::pr_binding_keys(
            facts.number as i64,
            &facts.head_ref,
            Some(&facts.url),
            facts.body.as_deref(),
            entries,
        );
        let mut ids: Vec<_> = keys
            .backrefs
            .into_iter()
            .chain(keys.trailer)
            .chain(keys.branch)
            .collect();
        ids.sort();
        ids.dedup();
        match ids.as_slice() {
            [id] => crate::graph_get::find_entry(entries, id).cloned(),
            _ => None,
        }
    })
}

fn bound_node(cwd: &Path, facts: &PrFacts) -> Option<Value> {
    let entries =
        crate::graph_store::read_contract_rows(&crate::org_board::scope::graph_json_path(cwd))
            .ok()?;
    bind_from(&entries, cwd, facts)
}

fn gather<P: Probes>(
    probes: &P,
    cwd: &Path,
    facts: &PrFacts,
    evidence: &[Warning],
) -> Result<Bundle, String> {
    let entries =
        crate::graph_store::read_contract_rows(&crate::org_board::scope::graph_json_path(cwd))
            .map_err(|e| format!("vision graph unreadable: {e}"))?;
    let node = bind_from(&entries, cwd, facts).ok_or("bound node unavailable or ambiguous")?;
    let root = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let path = node
        .get("plan_path")
        .and_then(Value::as_str)
        .ok_or("bound plan path unavailable")?;
    // Display only: resolve_plan_file strips the same anchor itself before
    // either lookup, so this must match what it actually tried.
    let bare = path.split('#').next().unwrap_or(path);
    let (plan, used) = resolve_plan_file(path, &root).ok_or_else(|| {
        format!(
            "{PLAN_UNAVAILABLE}: {} is unreadable, and the project's plans \
             folder has no {} by that name",
            root.join(bare).display(),
            Path::new(bare)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        )
    })?;
    if used != root.join(bare) {
        eprintln!(
            "merge architect: bound plan unreadable at {}; judging against {} \
             found by name in the project's plans folder",
            root.join(bare).display(),
            used.display()
        );
    }
    let criteria = criteria(&plan)?;
    if criteria.is_empty() {
        return Err("bound plan has no named acceptance criteria".into());
    }
    let agents = std::fs::read_to_string(root.join("AGENTS.md"))
        .map_err(|e| format!("project principles unreadable: {e}"))?;
    let principles = numbered(
        &section(&agents, "Working principles")?,
        r"(?m)^(\d+)\.\s",
        "AGENTS.md principle ",
    );
    let mut vision = BTreeMap::new();
    if let Some(text) =
        crate::blueprint_judge::mission_bundle(RowFacts::id_of(&node).as_deref(), &entries, cwd)
    {
        vision.insert("mission".into(), text);
    }
    let mut paths = strings(cwd, "vision_paths", &[]);
    if let Some(path) = node.get("vision_path").and_then(Value::as_str) {
        paths.push(path.into());
    }
    for path in paths {
        let text = std::fs::read_to_string(root.join(&path))
            .map_err(|e| format!("vision {path} unreadable: {e}"))?;
        vision.insert(path, text);
    }
    let gh = |args: &[&str]| -> Result<String, String> {
        let args: Vec<_> = args.iter().map(|a| (*a).into()).collect();
        let (ok, text) = probes.run_gh(cwd, &args)?;
        if ok {
            Ok(text)
        } else {
            Err(format!("architect input read failed: {text}"))
        }
    };
    let details: Value = serde_json::from_str(&gh(&[
        "api",
        &format!("repos/{{owner}}/{{repo}}/pulls/{}", facts.number),
    ])?)
    .map_err(|e| e.to_string())?;
    let (comparison, expected) = comparison_path(&details, &facts.head_sha)?;
    let files: Value =
        serde_json::from_str(&gh(&["api", &comparison])?).map_err(|e| e.to_string())?;
    let files = file_names(&files, expected)?;
    let diff = gh(&[
        "api",
        &comparison,
        "--header",
        "Accept: application/vnd.github.diff",
    ])?;
    if !diff.is_empty() && !diff.trim_start().starts_with("diff --git ") {
        return Err("immutable diff response is not a unified diff".into());
    }
    if probes.pr_facts(cwd, Some(facts.number))?.head_sha != facts.head_sha {
        return Err("PR head moved while collecting architect evidence".into());
    }
    let cap = bound(cwd, "diff_chars", 80_000, 1_000_000) as usize;
    let diff_truncated = diff.chars().count() > cap;
    Ok(Bundle {
        head: facts.head_sha.clone(),
        node,
        plan,
        criteria,
        principles,
        vision,
        diff: diff.chars().take(cap).collect(),
        diff_truncated,
        files,
        pr_body: facts.body.clone().unwrap_or_default(),
        evidence: evidence.to_vec(),
    })
}

fn parse(reply: &str, bundle: &Bundle) -> Result<Judgment, String> {
    let lines: Vec<_> = reply
        .lines()
        .filter_map(|l| l.trim().strip_prefix("fno-architect: "))
        .collect();
    let [line] = lines.as_slice() else {
        return Err("reader must return exactly one architect verdict line".into());
    };
    let judgment: Judgment =
        serde_json::from_str(line).map_err(|e| format!("invalid architect verdict: {e}"))?;
    let grounded = |q: &Quote, sources: &BTreeMap<String, String>, key: &str| {
        sources
            .get(key)
            .is_some_and(|source| crate::blueprint_judge::quote_in(&q.quote, source, 12))
    };
    let valid = !judgment.why.trim().is_empty()
        && match judgment.verdict {
            Verdict::Fits => judgment.unmet.is_empty() && judgment.conflict.is_none(),
            Verdict::MissesPlan => {
                !judgment.unmet.is_empty()
                    && judgment.conflict.is_none()
                    && judgment
                        .unmet
                        .iter()
                        .all(|q| grounded(q, &bundle.criteria, &q.criterion))
            }
            Verdict::OffVision => {
                judgment.unmet.is_empty()
                    && judgment.conflict.as_ref().is_some_and(|q| {
                        grounded(q, &bundle.principles, &q.source)
                            || grounded(q, &bundle.vision, &q.source)
                    })
            }
        };
    if valid {
        Ok(judgment)
    } else {
        Err("architect verdict lacks a quote grounded in its named criterion, principle or vision source".into())
    }
}

fn invocation_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "{}-{}-{}",
        std::process::id(),
        crate::ci_cadence::millis_now(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

fn judge(cwd: &Path, bundle: &Bundle, timeout: u64) -> Result<Judgment, String> {
    let started = Instant::now();
    let prompt = format!(
        "{PROMPT}\n\nQuoted evidence bundle:\n{}",
        serde_json::to_string(bundle).map_err(|e| e.to_string())?
    );
    let mut errors = Vec::new();
    for name in strings(
        cwd,
        "routes",
        &[
            "claude-opus-5-5",
            "claude-opus-5-6",
            "claude-opus",
            "codex-sol",
        ],
    ) {
        let remaining = timeout.saturating_sub(started.elapsed().as_secs());
        if remaining == 0 {
            break;
        }
        let lane =
            crate::route_gather::run_mode(&json!({"mode":"lane","match":"name","name":name}), cwd);
        let model = lane.get("model").and_then(Value::as_str).unwrap_or("");
        let harness = lane.get("harness").and_then(Value::as_str).unwrap_or("");
        // Tool-less is the safety property: the bundle quotes untrusted PR
        // text. A row that declares a reader form proves it.
        let tool_less = crate::harness_capabilities::packaged_reader_args(harness)
            .is_some_and(|args| !args.is_empty());
        if !tool_less || model.is_empty() {
            errors.push(format!(
                "{name}: no tool-less reader available for this route"
            ));
            continue;
        }
        if !matches!(
            lane.get("band").and_then(Value::as_str),
            Some("high" | "max")
        ) {
            errors.push(format!(
                "{name}: architect reader requires a frontier route"
            ));
            continue;
        }
        let reader_name = format!(
            "merge-architect-{}-{}",
            bundle.head.chars().take(8).collect::<String>(),
            invocation_id()
        );
        let mut flags = vec!["--role".to_string(), "review-verdict".to_string()];
        for field in ["route", "account", "effort"] {
            if let Some(value) = lane
                .get(field)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
            {
                flags.extend([format!("--{field}"), value.to_string()]);
            }
        }
        // The flags ride BEFORE the prompt: the positional boundary refuses a
        // spawn-owned flag after the prompt (law d-3244), the exit-2 this
        // reader's claude lanes answered before the move.
        let argv = crate::reader_route::reader_argv(
            &reader_name,
            &prompt,
            cwd,
            remaining,
            &crate::reader_route::ReaderRoute::pinned(harness, model),
            &flags,
        );
        match crate::blueprint_judge::bounded_fno(&argv, remaining, cwd) {
            Ok((0, out, _)) => return parse(&out, bundle),
            Ok((code, _, err)) => errors.push(format!(
                "{name}: reader exit {code}: {}",
                err.chars().take(500).collect::<String>()
            )),
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    if errors.is_empty() {
        errors.push("no configured route completed within the time bound".into());
    }
    Err(format!(
        "architect reader unavailable: {}",
        errors.join("; ")
    ))
}

fn record<P: Probes>(
    probes: &P,
    cwd: &Path,
    facts: &PrFacts,
    repo: &str,
    evidence: &[Warning],
    plan_sha: &str,
) -> Result<Record, String> {
    let timeout = timeout_secs(cwd);
    compute_once(cwd, facts, repo, plan_sha, timeout, |deadline| {
        gather(probes, cwd, facts, evidence).and_then(|bundle| {
            let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
            if remaining == 0 {
                Err("architect input collection exhausted its time bound".into())
            } else {
                judge(cwd, &bundle, remaining)
            }
        })
    })
}

fn compute_once(
    cwd: &Path,
    facts: &PrFacts,
    repo: &str,
    plan_sha: &str,
    timeout: u64,
    compute: impl FnOnce(Instant) -> Result<Judgment, String>,
) -> Result<Record, String> {
    let path = record_path(cwd, repo, facts.number, &facts.head_sha, plan_sha);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    // The claim key names the plan revision too: two attempts that resolved
    // different plan texts are not racing for one artifact, and a waiter
    // must never adopt a record judged against a plan it does not read.
    let key = format!(
        "architect:{repo}#{}@{}#{}",
        facts.number, facts.head_sha, plan_sha
    );
    let holder = format!("architect:{}", invocation_id());
    let root = crate::paths::space_dir(cwd);
    loop {
        if let Some(record) = read(&path, repo, facts, plan_sha)? {
            return Ok(record);
        }
        if Instant::now() >= deadline {
            return Err("architect claim wait timed out".into());
        }
        let opts = crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            ttl_ms: Some((timeout as i64 + 60) * 1000),
            root: Some(root.clone()),
            events_dir: Some(root.clone()),
            pid_provenance: Some(crate::claims::HOLDER_PROCESS.into()),
            ..Default::default()
        };
        match crate::claims::acquire(&key, &holder, opts) {
            crate::claims::AcquireOutcome::Acquired(_) => {
                let result = (|| {
                    if let Some(record) = read(&path, repo, facts, plan_sha)? {
                        return Ok(record);
                    }
                    let judgment = compute(deadline);
                    let (judgment, warning) = match judgment {
                        Ok(j) => (Some(j), None),
                        Err(e) => (None, Some(e)),
                    };
                    let record = Record {
                        repo: repo.into(),
                        plan_sha: plan_sha.to_owned(),
                        pr: facts.number,
                        head: facts.head_sha.clone(),
                        judgment,
                        warning,
                    };
                    publish(&path, &record)?;
                    Ok(record)
                })();
                let _ = crate::claims::release(&key, &holder, Some(&root), Some(&root));
                return result;
            }
            crate::claims::AcquireOutcome::HeldByOther { .. } => {
                std::thread::sleep(Duration::from_millis(200))
            }
            crate::claims::AcquireOutcome::Error(e) => {
                return Err(format!("architect claim unavailable: {e}"))
            }
        }
    }
}

fn user_granted<P: crate::merge_gates::GateReads>(probes: &P, cwd: &Path, subject: &str) -> bool {
    let args = [
        "inbox",
        "decisions",
        subject,
        "--lane",
        "law",
        "--state",
        "live",
        "--json",
    ]
    .map(str::to_owned);
    let grant = probes
        .fno_read(cwd, &args)
        .ok()
        .and_then(|(code, out, _)| (code == Some(0)).then_some(out));
    crate::merge_grant::head_grant_status(grant.as_deref())
        == crate::merge_grant::HeadGrant::Granted
}

pub(crate) fn evidence<P: Probes>(
    probes: &P,
    cwd: &Path,
    facts: &PrFacts,
    run: bool,
    warnings: &[Warning],
) -> Option<Blocker> {
    if !enabled(cwd) {
        return None;
    }
    let result = (|| {
        let repo = crate::merge_grant::repo_slug_from_pr_url(&facts.url)
            .ok_or("architect repository identity unavailable")?;
        let plan_sha = plan_sha(cwd, facts);
        match read(
            &record_path(cwd, &repo, facts.number, &facts.head_sha, &plan_sha),
            &repo,
            facts,
            &plan_sha,
        )? {
            Some(record) => Ok(Some(record)),
            None if run => record(probes, cwd, facts, &repo, warnings, &plan_sha).map(Some),
            None => Ok(None),
        }
    })();
    let record = match result {
        Ok(Some(record)) => record,
        Ok(None) => {
            return Some(Blocker::unknown(
                "architect_not_run",
                "no architect judgment at this head",
            ))
        }
        Err(e) => return Some(Blocker::unknown("architect_unavailable", e)),
    };
    if !enabled(cwd) {
        return None;
    }
    if let Some(warning) = record.warning {
        let subject = crate::merge_grant::head_grant_subject(
            &record.repo,
            facts.number as i64,
            &facts.head_sha,
        );
        return Some(warning_blocker(warning, || {
            user_granted(probes, cwd, &subject)
        }));
    }
    let judgment = record.judgment?;
    let (code, quotes) = match judgment.verdict {
        Verdict::Fits => return None,
        Verdict::MissesPlan => (
            "architect_misses_plan",
            judgment
                .unmet
                .iter()
                .map(|q| format!("{}: {}", q.criterion, q.quote))
                .collect::<Vec<_>>(),
        ),
        Verdict::OffVision => (
            "architect_off_vision",
            judgment
                .conflict
                .iter()
                .map(|q| format!("{}: {}", q.source, q.quote))
                .collect(),
        ),
    };
    let subject =
        crate::merge_grant::head_grant_subject(&record.repo, facts.number as i64, &facts.head_sha);
    if user_granted(probes, cwd, &subject) {
        return Some(Blocker::unknown(
            "architect_granted",
            format!("{subject} clears {code}"),
        ));
    }
    Some(Blocker::held(
        code,
        format!("{code}: {}; {}", quotes.join("; "), judgment.why),
    ))
}

#[cfg(test)]
#[path = "merge_architect_tests.rs"]
mod tests;
