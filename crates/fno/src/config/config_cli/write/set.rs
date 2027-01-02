//! `fno config set`: one key (`<key> <value>`) or an atomic batch
//! (`a=1 b=2`), coerced, validated and written in one locked pass. After the
//! write it warns when a higher-precedence file overrides the value, and it
//! couples `pr_watch.enabled` and an armed dispatch grant to the pr-watch
//! agent (loud on failure, never reverting the config).

use super::{
    deep_set, default_at, final_value, is_merge_gating, locked_update, optout_release_command,
    parse_argv, prepare_leases, refuse_bad_lanes, resolve_parent_block, storage_parts, target_path,
    validate_block, warn_retired_root, Lease, LeaseBook, Parsed, Refusal, Res,
};
use crate::config_cli::model::{self, py_repr, py_str};
use crate::trusted_config::{project_launch_drops, project_launch_refusal, TrustedKey};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The `--help` page typer printed, captured with the goldens.
const HELP: &str = include_str!("../../../../tests/golden/config_set/set_help.out");

/// One written key, as the command reports it.
pub struct SetResult {
    pub key: String,
    pub value: Value,
    pub path: PathBuf,
    pub scope: String,
    pub lease: Option<Lease>,
}

/// `set_config_values`: all-or-nothing. A key repeated in one batch uses its
/// last value; every key resolves before the lock, every value coerces and
/// every touched block validates under it, and nothing is written unless
/// all of them pass. `budget` bounds the lock wait (`None` blocks).
pub fn set_values(
    items: &[(String, String)],
    scope: &str,
    budget: Option<Duration>,
) -> Res<Vec<SetResult>> {
    if items.is_empty() {
        return Err(Refusal::new("no key=value pairs given", 2));
    }
    let mut order: Vec<String> = Vec::new();
    let mut values: HashMap<String, String> = HashMap::new();
    for (key, value) in items {
        if !values.contains_key(key) {
            order.push(key.clone());
        }
        values.insert(key.clone(), value.clone());
    }
    let mut resolved = Vec::new();
    for key in &order {
        warn_retired_root(key);
        let Some((owner, field)) = resolve_parent_block(key) else {
            return Err(Refusal::new(
                format!(
                    "unknown config key {}",
                    py_repr(&Value::String(key.clone()))
                ),
                1,
            ));
        };
        resolved.push((key.clone(), owner, field));
    }
    // Before the target resolves: that step converts a legacy project file.
    if scope == "project" {
        refuse_project_grant(&order)?;
        refuse_project_launch(&order, &values)?;
    }
    let target = target_path(scope)?;
    let touched = order.iter().any(|key| is_merge_gating(key));
    let mut finals: Vec<(String, Value)> = Vec::new();
    let mut book = LeaseBook::default();
    let mutate = |existing: Value| -> Res<Value> {
        let mut data = existing.clone();
        let mut blocks: Vec<(Vec<String>, String)> = Vec::new();
        for (key, owner, field) in &resolved {
            let (value, block) = final_value(key, &values[key], owner, field)?;
            deep_set(&mut data, &storage_parts(key), value.clone());
            refuse_bad_lanes(&data, key)?;
            finals.push((key.clone(), value));
            if let Some((parts, owner)) = block {
                match blocks.iter_mut().find(|(seen, _)| *seen == parts) {
                    Some(slot) => slot.1 = owner,
                    None => blocks.push((parts, owner)),
                }
            }
        }
        refuse_over_default(&existing, &data, &target)?;
        super::caller::refuse_agent_lineage(&existing, &data, scope)?;
        for (parts, owner) in &blocks {
            validate_block(&data, parts, owner)?;
        }
        if touched {
            prepare_leases(&order, &existing, &data, &target, scope, &mut book)?;
        }
        Ok(data)
    };
    let written = match locked_update(&target, scope, budget, mutate) {
        Ok(written) => written,
        Err(refusal) => {
            book.rollback();
            return Err(refusal);
        }
    };
    book.finalize()?;
    Ok(order
        .iter()
        .map(|key| SetResult {
            key: key.clone(),
            value: finals
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null),
            path: written.path.clone(),
            scope: scope.to_string(),
            lease: book.lease(key).cloned(),
        })
        .collect())
}

/// A project file never sets a machine-only key, so it takes no write of one
/// or of a table that holds one. An unset stays open: it only removes rows.
fn refuse_project_grant(keys: &[String]) -> Res<()> {
    let Some(key) = keys
        .iter()
        .find_map(|key| TrustedKey::covering(&storage_parts(key)))
    else {
        return Ok(());
    };
    Err(Refusal::new(key.project_write_refusal(), 1))
}

/// A project file never changes how an agent starts, so it takes no write its
/// readers would leave out. The refusal names the first such key.
fn refuse_project_launch(keys: &[String], values: &HashMap<String, String>) -> Res<()> {
    for key in keys {
        let raw = values.get(key).map(String::as_str).unwrap_or_default();
        let mut doc = serde_yaml_ng::from_str(raw)
            .map(crate::config_cli::yaml_to_json)
            .unwrap_or_else(|_| Value::String(raw.to_string()));
        for part in storage_parts(key).into_iter().rev() {
            doc = Value::Object([(part, doc)].into_iter().collect());
        }
        if let Some(path) = project_launch_drops(&doc).first() {
            return Err(Refusal::new(project_launch_refusal(path), 1));
        }
    }
    Ok(())
}

/// Limits where a higher value raises spend. `config set` takes each one up
/// to its default, so an agent can only lower it. The loader reads the file
/// with no cap, so a person raises one by editing the file.
const CAPPED_AT_DEFAULT: [&str; 2] = [
    "evals.drafter.max_per_day",
    "evals.labels.max_sessions_per_day",
];

/// Read on the whole file after the batch lands, so a write of the parent
/// block (`evals.drafter '{..}'`) meets the same cap. A value already in the
/// file passes untouched: only a change above the default refuses.
fn refuse_over_default(before: &Value, after: &Value, target: &Path) -> Res<()> {
    let at = |doc: &Value, dotted: &str| {
        dotted
            .split('.')
            .try_fold(doc, |node, part| node.get(part))
            .and_then(Value::as_i64)
    };
    let Some((dotted, got, cap)) = CAPPED_AT_DEFAULT.iter().find_map(|dotted| {
        let got = at(after, dotted)?;
        let cap = default_at(dotted).0.as_i64()?;
        (got > cap && at(before, dotted) != Some(got)).then_some((dotted, got, cap))
    }) else {
        return Ok(());
    };
    Err(Refusal::new(
        format!(
            "{dotted} = {got} is above its default {cap}, and a higher value raises spend, so config set refuses it. Nothing was written. A person raises it by editing {}",
            target.display()
        ),
        1,
    ))
}

pub fn run(args: &[OsString]) -> i32 {
    let (tokens, local) = match parse_argv("set", "TOKENS...", HELP, args) {
        Parsed::Exit(code) => return code,
        Parsed::Args { positionals, local } => (positionals, local),
    };
    let scope = if local { "project" } else { "global" };
    // Exactly two tokens whose first carries no '=' is the single
    // `<key> <value>` form, so a value may itself contain '='.
    let items: Vec<(String, String)> = if tokens.len() == 2 && !tokens[0].contains('=') {
        vec![(tokens[0].clone(), tokens[1].clone())]
    } else {
        let mut items = Vec::new();
        for token in &tokens {
            let Some((key, value)) = token.split_once('=') else {
                eprintln!(
                    "error: expected key=value, got {}. Use `fno config set <key> <value>` for a single key.",
                    py_repr(&Value::String(token.clone()))
                );
                return 2;
            };
            items.push((key.to_string(), value.to_string()));
        }
        items
    };
    // A dangling accounts.active bricks every loader call, so the pointer is
    // checked against declared record ids before the write. A global pointer
    // must name a globally declared record; a project one may name any.
    for (key, value) in &items {
        let bare = key.strip_prefix("config.").unwrap_or(key);
        if matches!(bare, "accounts.active" | "providers.active") {
            let ids = account_ids(scope);
            if !ids.contains(value) {
                let known = if ids.is_empty() {
                    "(no records configured)".to_string()
                } else {
                    ids.iter().cloned().collect::<Vec<_>>().join(", ")
                };
                eprintln!(
                    "error: account {} is not a configured record id (known: {known}); add the record first",
                    py_repr(&Value::String(value.clone()))
                );
                return 1;
            }
        }
    }
    // A caller with its own deadline (the a2a first-use persist) bounds the
    // lock wait through FNO_CONFIG_LOCK_TIMEOUT, in seconds; unset blocks.
    let budget = std::env::var("FNO_CONFIG_LOCK_TIMEOUT")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(Duration::from_secs_f64);
    let results = match set_values(&items, scope, budget) {
        Ok(results) => results,
        Err(refusal) => {
            eprintln!("error: {}", refusal.message);
            return refusal.code;
        }
    };
    if let [only] = results.as_slice() {
        println!(
            "set {} = {} ({}: {})",
            only.key,
            py_str(&only.value),
            only.scope,
            only.path.display()
        );
    } else {
        for result in &results {
            println!("set {} = {}", result.key, py_str(&result.value));
        }
        println!("({}: {})", results[0].scope, results[0].path.display());
    }
    for result in &results {
        if let Some(lease) = &result.lease {
            let flag = if result.scope == "project" {
                " --local"
            } else {
                ""
            };
            println!(
                "lease: {} held by {}, expires at {}; release: {}",
                result.key,
                lease.holder,
                py_str(&lease.expires_at),
                optout_release_command(&result.key, flag)
            );
        }
    }
    let settings = check_overridden(&results);
    if let Some(result) = results.iter().find(|r| r.key.ends_with("pr_watch.enabled")) {
        couple_pr_watch(truthy(&result.value), settings.as_ref());
    }
    if results
        .iter()
        .any(|r| r.key.ends_with("auto_merge.enabled") || r.key.ends_with("auto_merge.grant"))
    {
        couple_grant_observer();
    }
    0
}

/// The record ids an `accounts.active` pointer may name: the global file's
/// own records for a global write, every layer's for a project one.
fn account_ids(scope: &str) -> BTreeSet<String> {
    let layers: Vec<Value> = if scope == "global" {
        let dir = super::global_dir();
        let toml = std::env::var_os("FNO_CONFIG")
            .map(PathBuf::from)
            .filter(|pin| pin.extension().and_then(|e| e.to_str()) == Some("toml"))
            .unwrap_or_else(|| dir.join("config.toml"));
        let path = if toml.is_file() {
            toml
        } else {
            dir.join("settings.yaml")
        };
        crate::config_cli::parse_config_file(&path)
            .map(|mut raw| {
                crate::config_cli::alias_legacy_keys(&mut raw);
                crate::config_cli::unwrap_config_dict(&raw)
            })
            .into_iter()
            .collect()
    } else {
        crate::config_cli::aliased_layers(&crate::config_cli::repo_root())
            .into_iter()
            .map(|(_, layer)| layer)
            .collect()
    };
    layers
        .iter()
        .filter_map(|layer| layer.get("accounts")?.get("records")?.as_array())
        .flatten()
        .filter_map(|record| record.get("id")?.as_str().map(str::to_string))
        .collect()
}

/// Python truthiness of a written value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// The validated value at a dotted key, spelled the way the writer reads it.
fn effective_at(settings: &Value, key: &str) -> Value {
    let mut node = settings;
    for part in storage_parts(key) {
        match node.get(&part) {
            Some(next) => node = next,
            None => return Value::Null,
        }
    }
    node.clone()
}

/// Warn when a write landed on disk but a higher-precedence file overrides
/// it: the write is inert in this project, and a silent success hid that.
/// Returns the settings it loaded, for the couplings below.
fn check_overridden(results: &[SetResult]) -> Option<Value> {
    let root = crate::config_cli::repo_root();
    let settings = match model::load_validated(&root) {
        Ok(settings) => settings,
        Err(refusal) => {
            eprintln!("Error: {refusal}");
            return None;
        }
    };
    for result in results {
        let Some((decider, _)) = crate::config_cli::resolve_source(&result.key, &root) else {
            continue;
        };
        let same_file = crate::config_cli::resolve_path(&decider)
            == crate::config_cli::resolve_path(&result.path);
        if same_file {
            continue;
        }
        let effective = effective_at(&settings, &result.key);
        if effective != result.value {
            let stored = storage_parts(&result.key).join(".");
            let refused = TrustedKey::ALL
                .into_iter()
                .find(|key| key.refuses_project_write() && key.dotted() == stored);
            if let Some(key) = refused {
                // The merged view shows the project rows, and no reader of
                // this key takes a grant from them.
                eprintln!(
                    "warn: {} in {} grants nothing: only the global file does. Remove it there with `fno config unset {} --local`.",
                    key.dotted(),
                    decider.display(),
                    key.dotted()
                );
                continue;
            }
            let flag = if result.scope == "global" {
                "--local"
            } else {
                "--global"
            };
            eprintln!(
                "warn: {} set in {}, but {} overrides it (value in effect: {}). Target the winning file with {flag}.",
                result.key,
                result.path.display(),
                decider.display(),
                py_str(&effective)
            );
        }
    }
    Some(settings)
}

/// The last stdout word of an `fno-agent` door, bounded at 60 s; a word
/// outside `known`, a timeout or no binary reads as `fallback`.
fn door_word(args: &[String], known: &[&str], fallback: &str) -> String {
    let Some(binary) = crate::digest_overlay::fno_agent_bin_auto() else {
        return fallback.to_string();
    };
    let Ok(mut child) = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return fallback.to_string();
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return fallback.to_string();
            }
        }
    }
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stdout);
    }
    let word = stdout.trim();
    if known.contains(&word) {
        word.to_string()
    } else {
        fallback.to_string()
    }
}

/// Install and load the pr-watch agent if absent; never prompts.
fn ensure_watcher(settings: Option<&Value>) -> String {
    let loaded;
    let settings = match settings {
        Some(settings) => settings,
        None => match model::load_validated(&crate::config_cli::repo_root()) {
            Ok(value) => {
                loaded = value;
                &loaded
            }
            Err(_) => return "load-failed".to_string(),
        },
    };
    let interval = settings["pr_watch"]["interval_seconds"]
        .as_i64()
        .unwrap_or(600);
    let fno = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "fno".to_string());
    let interval = interval.to_string();
    let args = [
        "pr-watch",
        "install",
        "--ensure",
        "--fno-binary",
        fno.as_str(),
        "--interval",
        interval.as_str(),
    ]
    .map(str::to_string);
    door_word(
        &args,
        &[
            "already-running",
            "activated",
            "write-failed",
            "load-failed",
        ],
        "load-failed",
    )
}

fn couple_pr_watch(enabled: bool, settings: Option<&Value>) {
    if enabled {
        match ensure_watcher(settings).as_str() {
            "activated" => println!("pr-watch: agent installed and loaded."),
            "already-running" => println!("pr-watch: agent already running."),
            outcome => eprintln!(
                "pr-watch: WARNING enabled but activation failed ({outcome}); config stays enabled. Run `fno do pr watch install` or check `fno doctor`."
            ),
        }
        return;
    }
    let args = ["pr-watch", "uninstall", "--unload-only"].map(str::to_string);
    let outcome = door_word(
        &args,
        &[
            "not-installed",
            "already-unloaded",
            "unloaded",
            "unload-failed",
        ],
        "unload-failed",
    );
    if outcome == "unload-failed" {
        // Config says disabled but the agent may keep ticking; doctor's
        // liveness line stays silent once enabled=false, so this is the only
        // signal that the watcher did not stop.
        eprintln!(
            "pr-watch: WARNING disable set but launchctl unload failed; the agent may still be running. Check whether it is (`launchctl list | grep {}`), then retry the unload: `launchctl unload ~/Library/LaunchAgents/sh.fno.pr-watcher.plist` (or re-run this config set, which re-fires the unload). `fno do pr watch uninstall` removes the watcher entirely - nothing measured is lost (the watermark store survives; `fno do pr watch install` restores it) - but run it only when removal is the intent, not to silence this warning.",
            crate::setup_services::pr_watcher_label()
        );
    } else {
        println!("pr-watch: agent {outcome} (disabled).");
    }
}

/// A write that leaves the standing dispatch grant armed implies a live
/// watcher. One-way on purpose: revoking the grant never unloads, since
/// pr_watch.enabled owns that switch. The autonomy panic switch outranks it.
fn couple_grant_observer() {
    let settings = match model::load_validated(&crate::config_cli::repo_root()) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("pr-watch grant coupling unavailable: {e}");
            return;
        }
    };
    let grant = settings["auto_merge"]["grant"].as_str().unwrap_or("none");
    let armed = settings["auto_merge"]["enabled"] == Value::Bool(true) && grant == "dispatch";
    if !armed || settings["autonomy"]["enabled"] != Value::Bool(true) {
        return;
    }
    match ensure_watcher(Some(&settings)).as_str() {
        "activated" => println!("pr-watch: activated to serve the standing dispatch grant."),
        "already-running" => {}
        outcome => eprintln!(
            "pr-watch: WARNING dispatch grant armed but activation failed ({outcome}); config stays. Run `fno do pr watch install` or check `fno doctor`."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The GitHub App token path (crates/fno-agent/src/gate/github_app.rs) reads
    /// github.app_id, github.app_installation_id and github.app_key_path from
    /// the global config; one `config set -g` batch must accept all three and
    /// land them as strings.
    #[test]
    fn set_accepts_the_github_app_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pin = dir.path().join("config.toml");
        // The pin routes the global write at a temp file so no real home is
        // touched; the env lock serializes against the other FNO_CONFIG pins.
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", &pin);
        let items = vec![
            ("github.app_id".to_string(), "1".to_string()),
            ("github.app_installation_id".to_string(), "42".to_string()),
            (
                "github.app_key_path".to_string(),
                "~/.fno/secrets/github-app.pem".to_string(),
            ),
        ];
        let results = set_values(&items, "global", None).expect("set accepts the github keys");
        assert_eq!(results.len(), 3);
        let written = std::fs::read_to_string(&pin).expect("config written");
        assert!(written.contains("app_installation_id = \"42\""));
        setup_rewrites_the_rows_the_writer_replaces(&pin);
        a_project_write_of_a_grant_changes_no_file(dir.path());
        std::env::remove_var("FNO_CONFIG");
    }

    /// A project write of a key only the machine config sets refuses and
    /// writes nothing; a key a project may narrow still lands there.
    #[test]
    fn authority_write_refusal_table() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", dir.path().join("config.toml"));
        let project = dir.path().join("checkout");
        std::fs::create_dir_all(project.join(".fno")).expect("project dir");
        let saved = std::env::var_os("FNO_REPO_ROOT");
        std::env::set_var("FNO_REPO_ROOT", &project);
        let set = |key: &str, value: &str| {
            set_values(&[(key.to_string(), value.to_string())], "project", None)
        };
        for (key, value, names_command) in [
            ("dispatch.command", "/target", true),
            ("review.bot_identity", "someone", true),
            (
                "model_routing.providers.demo.base_url",
                "http://127.0.0.1:1",
                true,
            ),
            ("accounts.records", "[]", false),
            ("agents.defaults.model", "m", true),
            ("agents.defaults", "{\"model\": \"m\"}", true),
            ("auto_merge.grant", "dispatch", true),
            ("dispatch.auto_merge", "true", true),
        ] {
            let Err(refusal) = set(key, value) else {
                panic!("{key} landed in a project file");
            };
            assert!(
                refusal.message.contains("Nothing was written"),
                "{key}: {}",
                refusal.message
            );
            assert_eq!(
                refusal.message.contains("fno config set"),
                names_command,
                "{key}"
            );
        }
        // The account writers refuse a project scope the same way.
        let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        for (command, code) in [
            (
                "combos add",
                fno_agent::accounts::combos::run(&argv(&["add", "pair", "--scope", "project"])),
            ),
            (
                "combos update",
                fno_agent::accounts::combos::run(&argv(&["update", "pair", "--scope", "project"])),
            ),
            (
                "combos remove",
                fno_agent::accounts::combos::run(&argv(&["remove", "pair", "--scope", "project"])),
            ),
            (
                "add",
                fno_agent::accounts::add::run(&argv(&["acct", "--scope", "project"])),
            ),
        ] {
            assert_ne!(code, 0, "{command} --scope project wrote");
        }
        assert!(!project.join(".fno/config.toml").exists());
        let narrowed = set("guards.preset", "strict");
        let allowed = set("agents.defaults.effort", "high");
        // Its other readers still take a per-project state root.
        let state_dir = set("state_dir", "/elsewhere");
        match saved {
            Some(value) => std::env::set_var("FNO_REPO_ROOT", value),
            None => std::env::remove_var("FNO_REPO_ROOT"),
        }
        std::env::remove_var("FNO_CONFIG");
        narrowed.expect("a project file may narrow guards.preset");
        allowed.expect("a project file may set the default effort");
        state_dir.expect("a project file may still set state_dir");
    }

    /// The rustc wrapper reads `build.sccache` straight from the TOML.
    /// `fno config set` takes the same key, and a miss still refuses.
    #[test]
    fn set_takes_the_sccache_key_and_a_miss_still_refuses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pin = dir.path().join("config.toml");
        // Same pin and env lock as the GitHub App keys above.
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", &pin);
        let results = set_values(
            &[("build.sccache".to_string(), "true".to_string())],
            "global",
            None,
        )
        .expect("set takes build.sccache");
        let [first] = results.as_slice() else {
            panic!("set returned {} results, expected 1", results.len());
        };
        assert_eq!(first.value, Value::Bool(true));
        let written = std::fs::read_to_string(&pin).expect("config written");
        assert!(written.contains("sccache = true"), "{written}");
        let missed = set_values(
            &[("build.sccache_no_such".to_string(), "true".to_string())],
            "global",
            None,
        );
        let Err(refusal) = missed else {
            panic!("a miss must refuse");
        };
        assert_eq!(
            refusal.message,
            "unknown config key 'build.sccache_no_such'"
        );
        assert_eq!(refusal.code, 1);
        std::env::remove_var("FNO_CONFIG");
    }

    /// `fno agent spawn` refuses an inline lane field outside its closed
    /// vocabulary. The door refuses the same lane with the same line, and a
    /// refused batch writes nothing.
    #[test]
    fn set_refuses_the_lane_fields_spawn_refuses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pin = dir.path().join("config.toml");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", &pin);
        let set = |value: &str| {
            set_values(
                &[(
                    "agents.profiles.target.lanes".to_string(),
                    value.to_string(),
                )],
                "global",
                None,
            )
        };
        for (value, line) in [
            (
                r#"[{"name":"x","provider":"claude"}]"#,
                "slot=config agents.profiles.target.lanes[0] has unknown field 'name'",
            ),
            (
                r#"["claude-sonnet-5-5", {"provider":"claude","args":[]}]"#,
                "slot=config agents.profiles.target.lanes[1] .args must be a non-empty list of strings; got []",
            ),
            (
                r#"[{"utc_hours":"5-5"}]"#,
                "slot=config agents.profiles.target.lanes[0] .utc_hours must be H-H with 0 <= H <= 23 and start != end; got \"5-5\"",
            ),
        ] {
            let Err(refusal) = set(value) else {
                panic!("{value} was accepted");
            };
            assert_eq!(refusal.message, line);
            assert!(
                std::fs::read_to_string(&pin).map_or(true, |text| !text.contains("lanes")),
                "a refused set wrote {value}"
            );
        }
        set(r#"[{"provider":"claude","route":"studio64/qwen4"}, "claude-sonnet-5-5"]"#)
            .expect("lanes spawn accepts");
        std::env::remove_var("FNO_CONFIG");
    }

    /// A dict-shaped write carries lanes too: `agents.profiles` whole, or a
    /// profile's `by_difficulty`. The walk reaches them, and a lane list
    /// outside `profiles` (the consult name list) stays out of scope.
    #[test]
    fn the_lane_check_walks_a_written_subtree() {
        let data = serde_json::json!({"agents": {"profiles": {"target": {
            "by_difficulty": {"low": {"lanes": [{"band": "b"}]}}
        }}, "consult": {"lanes": [{"band": "b"}]}}});
        let line = |key: &str| refuse_bad_lanes(&data, key).err().map(|r| r.message);
        let want = "slot=config agents.profiles.target.by_difficulty.low.lanes[0] \
                    has unknown field 'band'";
        assert_eq!(line("agents.profiles").as_deref(), Some(want));
        assert_eq!(
            line("agents.profiles.target.by_difficulty").as_deref(),
            Some(want)
        );
        assert_eq!(line("agents.consult"), None);
    }

    /// Setup reads what the global write replaces, so a pinned row survives
    /// an added one and no row of the default global file is copied in.
    fn setup_rewrites_the_rows_the_writer_replaces(pin: &std::path::Path) {
        use crate::trusted_config::TrustedFile;
        std::fs::write(
            pin,
            "[[web.invites]]\nemail = \"kept@example.com\"\nrole = \"viewer\"\n",
        )
        .expect("pin seeded");
        let file = TrustedFile::from_env();
        let target = target_path("global").expect("global target");
        assert_eq!(file.path(), Some(target.as_path()));
        let mut rows = crate::setup_messaging::rows_to_rewrite(&file, TrustedKey::WebInvites)
            .expect("the pinned rows read");
        assert_eq!(rows.len(), 1, "no default-global row is copied in");
        rows.push(serde_json::json!({"email": "added@example.com", "role": "owner"}));
        let value = Value::Array(rows).to_string();
        set_values(&[("web.invites".to_string(), value)], "global", None).expect("invites set");
        let written = std::fs::read_to_string(pin).expect("config written");
        assert!(written.contains("kept@example.com") && written.contains("added@example.com"));
    }

    /// The refusal comes before the target resolves, which would convert a
    /// project's legacy yaml into a live config.toml.
    fn a_project_write_of_a_grant_changes_no_file(dir: &std::path::Path) {
        let project = dir.join("checkout");
        let legacy = project.join(".fno/settings.yaml");
        std::fs::create_dir_all(project.join(".fno")).expect("project dir");
        std::fs::write(&legacy, "web: {}\n").expect("legacy seeded");
        let saved = std::env::var_os("FNO_REPO_ROOT");
        std::env::set_var("FNO_REPO_ROOT", &project);
        for (key, value, trusted) in [
            ("web.invites", "[]", "web.invites"),
            ("config.web.invites", "[]", "web.invites"),
            ("attention.sinks", "[]", "attention.sinks"),
            ("web", "{}", "web.invites"),
            ("attention", "{}", "attention.sinks"),
        ] {
            let Err(refusal) = set_values(&[(key.to_string(), value.to_string())], "project", None)
            else {
                panic!("a project write of {key} landed");
            };
            assert_ne!(refusal.code, 0);
            assert!(
                refusal
                    .message
                    .contains(&format!("fno config set {trusted}")),
                "{key}: {}",
                refusal.message
            );
            assert!(
                legacy.is_file() && !project.join(".fno/config.toml").exists(),
                "{key}"
            );
        }
        match saved {
            Some(value) => std::env::set_var("FNO_REPO_ROOT", value),
            None => std::env::remove_var("FNO_REPO_ROOT"),
        }
    }

    /// Keys a runtime reader consumes are settable. A spend limit takes 0 up
    /// to its default and refuses more, and a permission key stays unknown.
    #[test]
    fn set_takes_reader_keys_and_caps_a_spend_limit_at_its_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pin = dir.path().join("config.toml");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", &pin);
        let set = |key: &str, value: &str| {
            set_values(&[(key.to_string(), value.to_string())], "global", None)
        };
        set("fleet.name", "box1").expect("fleet.name set");
        set("evals.drafter.max_per_day", "0").expect("the drafter turns off");
        set("evals.labels.max_sessions_per_day", "40").expect("the default itself is taken");
        for (key, value) in [
            ("evals.drafter.max_per_day", "6"),
            ("evals.drafter", r#"{"max_per_day": 6}"#),
        ] {
            let Err(over) = set(key, value) else {
                panic!("{key} = {value} raised a limit past its default");
            };
            assert_eq!(over.code, 1);
            assert!(
                over.message.contains(&pin.display().to_string()),
                "{}",
                over.message
            );
        }
        let Err(grant) = set("merge_queue.enabled", "true") else {
            panic!("a permission key was taken");
        };
        assert_eq!(grant.message, "unknown config key 'merge_queue.enabled'");
        let written = std::fs::read_to_string(&pin).expect("config written");
        assert!(written.contains("name = \"box1\""), "{written}");
        assert!(written.contains("max_per_day = 0"), "{written}");
        std::env::remove_var("FNO_CONFIG");
    }

    /// Three blocks shipped without model specs in the fields.json models
    /// table (TelemetryUsageEventsBlock and the two registry descriptors) and
    /// refused every write under them with "unknown config key" while `get`
    /// read the same keys. The leaf round-trip is the contract: set accepts,
    /// the bytes land, and a required-only field set validates.
    #[test]
    fn set_accepts_keys_whose_blocks_shipped_late_model_specs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pin = dir.path().join("config.toml");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", &pin);
        set_values(
            &[(
                "telemetry.usage_events.enabled".to_string(),
                "true".to_string(),
            )],
            "global",
            None,
        )
        .expect("usage_events leaf set");
        set_values(
            &[(
                "dispatch.command_registry.check.invocation".to_string(),
                "$fno:review".to_string(),
            )],
            "global",
            None,
        )
        .expect("command_registry entry set");
        let reviewer = vec![
            (
                "review.reviewer_registry.sigma.kind".to_string(),
                "external-cli".to_string(),
            ),
            (
                "review.reviewer_registry.sigma.requires".to_string(),
                "none".to_string(),
            ),
            (
                "review.reviewer_registry.sigma.invocation".to_string(),
                "sigma review".to_string(),
            ),
            (
                "review.reviewer_registry.sigma.asserts".to_string(),
                "invocation".to_string(),
            ),
        ];
        set_values(&reviewer, "global", None).expect("reviewer_registry entry set");
        let written = std::fs::read_to_string(&pin).expect("config written");
        assert!(written.contains("[telemetry.usage_events]"));
        assert!(written.contains("enabled = true"));
        assert!(written.contains("[dispatch.command_registry.check]"));
        assert!(written.contains("[review.reviewer_registry.sigma]"));
        std::env::remove_var("FNO_CONFIG");
    }

    /// `mods.switches.<target>` is the one free-form bool table the doors
    /// address entry by entry: a project file sets a component off, flips
    /// it, and removes the entry so the machine switch decides again.
    /// Every other map-key leaf stays refused.
    #[test]
    fn a_project_switch_entry_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", dir.path().join("config.toml"));
        let project = dir.path().join("checkout");
        std::fs::create_dir_all(project.join(".fno")).expect("project dir");
        std::env::set_var("FNO_REPO_ROOT", &project);
        let set = |key: &str, value: &str| {
            set_values(&[(key.to_string(), value.to_string())], "project", None)
        };
        let file = || std::fs::read_to_string(project.join(".fno/config.toml"));

        set("mods.switches.demo/clock", "false").expect("switch set off");
        assert!(file()
            .expect("config written")
            .contains("\"demo/clock\" = false"));
        set("mods.switches.demo/clock", "true").expect("switch set on");
        assert!(file()
            .expect("config written")
            .contains("\"demo/clock\" = true"));

        let done = super::super::unset::unset_value("mods.switches.demo/clock", "project")
            .expect("switch unset");
        assert!(done.present, "the entry was there");
        assert!(!file().expect("config written").contains("demo/clock"));
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_REPO_ROOT");
    }

    /// A target holding a dot splits the storage key, so neither door
    /// addresses it; the app shows the hand-edit line for such an id and
    /// writes nothing.
    #[test]
    fn a_dotted_switch_target_refuses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = crate::model_catalog::state_env_lock();
        std::env::set_var("FNO_CONFIG", dir.path().join("config.toml"));
        let project = dir.path().join("checkout");
        std::fs::create_dir_all(project.join(".fno")).expect("project dir");
        std::env::set_var("FNO_REPO_ROOT", &project);
        let set = set_values(
            &[("mods.switches.pack.mod".to_string(), "true".to_string())],
            "project",
            None,
        );
        let Err(refusal) = set else {
            panic!("a dotted target landed in the project file");
        };
        assert!(
            refusal.message.contains("unknown config key"),
            "{}",
            refusal.message
        );
        let unset = super::super::unset::unset_value("mods.switches.pack.mod", "project");
        assert!(unset.is_err(), "a dotted target unset");
        assert!(
            !project.join(".fno/config.toml").exists(),
            "a refused write must not create the file"
        );
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_REPO_ROOT");
    }
}
