//! `fno config setup cli-hooks` and `cli-hooks-codex`: wire footnote's hooks
//! into the user-level CLI config the plugin manifest cannot reach.
//!
//! - Gemini: `~/.gemini/settings.json` -> `hooks.SessionStart` (JSON).
//! - Codex: `~/.codex/config.toml` -> `[[hooks.SessionStart]]` (TOML).
//! - Claude: `~/.claude/settings.json` -> `hooks.WorktreeRemove` (JSON).
//!
//! Claude's SessionStart hook arrives through the plugin manifest. Its
//! WorktreeRemove hook cannot, because `claude rm` runs with no agent session
//! and so never loads plugin hooks. The settings file is the only place that
//! reaches it.
//!
//! Every writer is idempotent, backs the file up to `<name>.fno-bak` first,
//! writes through a temp file and a rename, and merges into what is there.
//! Codex treats a user-config hook as untrusted until the user approves it,
//! so a Codex write ends with that instruction.
//!
//! `hooks/session-start.sh` runs `cli-hooks --no-codex --no-gemini --claude
//! --repair-only` when the plugin root moves, so that path must stay quiet.

use crate::process_admission::{OutputBounded, LOCAL_SECS};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use jsonc_parser::ParseOptions;
use serde_json::{json, Map, Value};

/// Footnote's SessionStart entry script, relative to the plugin root.
const SESSION_START_SCRIPT: &str = "hooks/session-start.sh";
/// The per-harness session-report adapters this door installs. Each harness
/// reads its own config surface, so each carries its own thin sender (see
/// hooks/cursor-session-report.sh and hooks/grok-session-report.sh).
const CURSOR_SCRIPT: &str = "hooks/cursor-session-report.sh";
const CURSOR_STOP_SCRIPT: &str = "hooks/cursor-session-state-stop.sh";
const GROK_SCRIPT: &str = "hooks/grok-session-report.sh";
/// The script Claude's WorktreeRemove hook runs, relative to the plugin root.
pub(crate) const WORKTREE_REMOVE_SCRIPT: &str = "hooks/worktree-remove.sh";
const GEMINI_HOOK_NAME: &str = "fno-session-start";
const FOOTNOTE_STATE_WRITES_RULE: &str = "Footnote State Writes: Allow only fno commands whose complete effect stays within ~/.fno state, such as fno inbox decisions set, fno doctor event emit, and local backlog updates. Exclude backlog advance or dispatch, PR operations, Claude Code settings, credentials, OS or GitHub permissions, and sandbox controls. Permit fno agent spawn only to start a local Footnote worker; this does not approve commands later run by that worker or remote hosts.";
const FOOTNOTE_ROLE_GRANTS_RULE: &str = "Footnote Role Grants: Allow fno agent hq promote, fno agent hq grant, and fno agent hq promote only for Footnote role changes stored under ~/.fno. This does not grant OS, GitHub, or Claude Code permissions, edit credentials or settings, or disable sandbox controls.";

const FOOTNOTE_REVIEW_ATTESTATION_RULE: &str = "Footnote Review Attestation: Allow bash skills/review/scripts/emit-attestation.sh when this session has itself just run /fno:review or /code-review on the current HEAD and passes the verdict that review reached. The script only appends a head-pinned review_attestation row to ~/.fno state; it merges nothing and approves nothing on GitHub. This does not clear emitting a pass over unresolved findings, emitting with no review run, or any other PR, merge, credential, or settings change.";
const AUTO_MODE_RULES: [(&str, &str); 3] = [
    ("Footnote State Writes:", FOOTNOTE_STATE_WRITES_RULE),
    ("Footnote Role Grants:", FOOTNOTE_ROLE_GRANTS_RULE),
    (
        "Footnote Review Attestation:",
        FOOTNOTE_REVIEW_ATTESTATION_RULE,
    ),
];

const CLI_HOOKS_USAGE: &str = "usage: fno config setup cli-hooks [--codex/--no-codex] \
[--gemini/--no-gemini] [--claude/--no-claude] [--cursor/--no-cursor] \
[--grok/--no-grok] [--codex-config PATH] [--gemini-settings PATH] \
[--claude-settings PATH] [--cursor-hooks-json PATH] [--grok-hooks-dir PATH] \
[--repair-only]";
const CODEX_USAGE: &str = "usage: fno config setup cli-hooks-codex [--codex-config PATH] \
[--codex-hooks-json PATH] [--migrate-legacy-hooks-json]";

/// One installer's outcome. `note` is advice or a refusal; `error` marks
/// the refusals, which fail the command.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct InstallResult {
    pub path: PathBuf,
    pub changed: bool,
    pub already_present: bool,
    pub backup: Option<PathBuf>,
    pub needs_trust: bool,
    pub note: Option<String>,
    pub legacy_backup: Option<PathBuf>,
    pub error: Option<String>,
}

impl InstallResult {
    fn at(path: &Path) -> InstallResult {
        InstallResult {
            path: path.to_path_buf(),
            ..InstallResult::default()
        }
    }

    fn refused(path: &Path, message: &str) -> InstallResult {
        InstallResult {
            note: Some(message.to_string()),
            error: Some(message.to_string()),
            ..InstallResult::at(path)
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin root
// ---------------------------------------------------------------------------

fn expand_tilde(p: &Path) -> PathBuf {
    let Some(text) = p.to_str() else {
        return p.to_path_buf();
    };
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return p.to_path_buf();
    };
    if text == "~" {
        return PathBuf::from(home);
    }
    match text.strip_prefix("~/") {
        Some(rest) => PathBuf::from(home).join(rest),
        None => p.to_path_buf(),
    }
}

pub(crate) fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(|v| expand_tilde(Path::new(&v)))
}

fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let out = fno_proto::git::git_in(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output_bounded(LOCAL_SECS)
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// Map a linked-worktree plugin root onto its canonical checkout. A worktree
/// path persisted into user settings dies when the worktree is archived. A
/// non-git root (a release tarball) and any git failure return it unchanged.
fn canonical_plugin_root(root: &Path) -> PathBuf {
    if let Some(common) = crate::git_paths::common_dir(root) {
        if common.is_absolute() && common.file_name().is_some_and(|n| n == ".git") {
            if let Some(canon) = common.parent() {
                if canon.join(".claude-plugin/plugin.json").is_file() {
                    return canon.to_path_buf();
                }
            }
        }
    }
    root.to_path_buf()
}

fn repo_root() -> PathBuf {
    if let Some(pin) = env_path("FNO_REPO_ROOT") {
        return pin;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    git_line(&cwd, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .unwrap_or(cwd)
}

/// A script that ships with the plugin. The env hints are authoritative:
/// when one is set the script is expected there, with no fall-through.
/// Without a hint, the install candidates the agent program contributes
/// carry a fresh install: the pointer legs, then the plugin root Claude's
/// registry records, then the codex cache. Only a root carrying `rel`
/// answers.
pub fn plugin_script(rel: &str) -> PathBuf {
    for key in ["CLAUDE_PLUGIN_ROOT", "CODEX_PLUGIN_ROOT", "FNO_REPO_ROOT"] {
        if let Some(root) = env_path(key) {
            return root.join(rel);
        }
    }
    let home = env_path("FNO_HOME")
        .or_else(|| env_path("HOME").map(|home| home.join(".fno")))
        .unwrap_or_else(|| PathBuf::from("."));
    for root in fno_agent::plugin_root::plugin_root_candidates(&home) {
        if root.join(rel).exists() {
            return root.join(rel);
        }
    }
    repo_root().join(rel)
}

/// [`plugin_script`] on the canonical checkout, for a path that gets written
/// into a file outside the session.
pub fn plugin_script_durable(rel: &str) -> PathBuf {
    let resolved = plugin_script(rel);
    let mut root = resolved.as_path();
    for _ in Path::new(rel).components() {
        root = root.parent().unwrap_or(root);
    }
    canonical_plugin_root(root).join(rel)
}

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

fn backup(path: &Path) -> std::io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".fno-bak");
    let bak = path.with_file_name(name);
    // The first copy is the user's original; a rerun must not replace it
    // with a file this installer already edited.
    if !bak.exists() {
        std::fs::copy(path, &bak)?;
    }
    Ok(Some(bak))
}

/// Temp file plus rename, keeping the old file's mode: a fresh temp file is
/// 0600, which would tighten a 0644 user config.
pub(crate) fn atomic_write(path: &Path, text: &str) -> std::io::Result<()> {
    // A symlinked config is written through to its target: renaming over the
    // link would replace the link with a regular file.
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = resolved.as_path();
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(path).ok().map(|m| m.permissions());
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    if let Some(mode) = mode {
        std::fs::set_permissions(tmp.path(), mode)?;
    }
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// The JSON dialect a harness settings file may hold: no comments and no
/// loose syntax, so a CST edit and a serde parse always agree.
pub(crate) fn strict_json() -> ParseOptions {
    ParseOptions {
        allow_comments: false,
        allow_loose_object_property_names: false,
        allow_trailing_commas: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
    }
}

fn to_input(v: &Value) -> CstInputValue {
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(to_input).collect()),
        Value::Object(o) => {
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), to_input(v))).collect())
        }
    }
}

/// Make the CST object read as `new`, touching only what differs from `old`:
/// equal values stay byte for byte, a grown array gets its tail appended, a
/// nested object recurses, anything else is replaced where it stands.
fn sync_object(obj: &CstObject, old: &Map<String, Value>, new: &Map<String, Value>) {
    for key in old.keys().filter(|k| !new.contains_key(*k)) {
        if let Some(prop) = obj.get(key) {
            prop.remove();
        }
    }
    for (key, nv) in new {
        let Some(prop) = obj.get(key) else {
            obj.append(key, to_input(nv));
            continue;
        };
        match (old.get(key), nv) {
            (Some(ov), nv) if ov == nv => {}
            (Some(Value::Object(oo)), Value::Object(no)) => match prop.object_value() {
                Some(child) => sync_object(&child, oo, no),
                None => prop.set_value(to_input(nv)),
            },
            (Some(Value::Array(oa)), Value::Array(na))
                if na.len() > oa.len() && na.starts_with(oa) =>
            {
                match prop.array_value() {
                    Some(arr) => {
                        for item in na.iter().skip(oa.len()) {
                            arr.append(to_input(item));
                        }
                    }
                    None => prop.set_value(to_input(nv)),
                }
            }
            // A cut tail goes element by element, so an append then a
            // remove restores the user's bytes.
            (Some(Value::Array(oa)), Value::Array(na))
                if na.len() < oa.len() && oa.starts_with(na) =>
            {
                match prop.array_value() {
                    Some(arr) => {
                        for element in arr.elements().into_iter().skip(na.len()) {
                            element.remove();
                        }
                    }
                    None => prop.set_value(to_input(nv)),
                }
            }
            _ => prop.set_value(to_input(nv)),
        }
    }
}

/// `existing` edited so it reads as `data`, with every untouched byte kept
/// (indentation, key order, spacing). `None` when the text is not a strict
/// JSON object or the edit does not re-parse to `data`; the caller then
/// writes `data` pretty-printed.
fn sync_json_text(existing: &str, data: &Value) -> Option<String> {
    let old: Value = serde_json::from_str(existing).ok()?;
    let (Value::Object(old), Value::Object(new)) = (&old, data) else {
        return None;
    };
    let root = CstRootNode::parse(existing, &strict_json()).ok()?;
    sync_object(&root.value()?.as_object()?, old, new);
    let out = root.to_string();
    (serde_json::from_str::<Value>(&out).ok().as_ref() == Some(data)).then_some(out)
}

/// The text to write for `data` over whatever `path` holds now. A missing or
/// blank file gets a fresh pretty-printed document. A file with content the
/// CST edit cannot reproduce is refused, never reformatted.
fn render_json(path: &Path, data: &Value) -> std::io::Result<String> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if existing.trim().is_empty() {
        let text = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
        return Ok(text + "\n");
    }
    sync_json_text(&existing, data).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} cannot be edited without reformatting it",
                path.display()
            ),
        )
    })
}

/// Back up once, then write `data` into the file, keeping its layout. A file
/// that already parses to `data` is left alone: no backup, no rewrite.
pub(crate) fn write_json(path: &Path, data: &Value) -> std::io::Result<Option<PathBuf>> {
    if holds(path, data) {
        return Ok(None);
    }
    let bak = backup(path)?;
    atomic_write(path, &render_json(path, data)?)?;
    Ok(bak)
}

/// `write_json` with no backup: in a user's project the copy would be an
/// untracked file in their git tree.
pub(crate) fn write_json_in_project(path: &Path, data: &Value) -> std::io::Result<()> {
    if holds(path, data) {
        return Ok(());
    }
    atomic_write(path, &render_json(path, data)?)
}

fn holds(path: &Path, data: &Value) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|existing| &existing == data)
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// The settings object to merge into, or the reason not to. An absent file
/// merges into an empty object. A file that exists but is not a readable
/// JSON object must never be overwritten as if it were empty.
pub(crate) fn load_settings(path: &Path) -> Result<Map<String, Value>, String> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("settings.json could not be read ({e}); left unchanged"))?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(other) => Err(format!(
            "settings.json root is {}, not an object; left unchanged",
            kind(&other)
        )),
        Err(e) => Err(format!("settings.json is malformed ({e}); left unchanged")),
    }
}

/// The child array at `obj[key]`, created when absent. `None` when the key
/// holds something else, so the caller refuses rather than overwrite it.
fn child_array<'a>(obj: &'a mut Map<String, Value>, key: &str) -> Option<&'a mut Vec<Value>> {
    obj.entry(key).or_insert_with(|| json!([])).as_array_mut()
}

/// Python's `shlex.quote`: unchanged when every character is safe, else one
/// single-quoted word.
fn sh_quote(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c);
    if !s.is_empty() && s.chars().all(safe) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// `FNO_PLATFORM` tells the shared entry script which CLI is calling: Codex
/// and Gemini set no plugin-root variable for a user-config hook.
fn wrapped_command(command: &str, cli: &str) -> String {
    format!("env FNO_PLATFORM={cli} {command}")
}

// ---------------------------------------------------------------------------
// Hook readers (the shared TOML/JSON hook shape)
// ---------------------------------------------------------------------------

fn hooks_table<'a>(
    data: &'a Value,
    source: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    let Value::Object(root) = data else {
        return Err(format!("{source} root is not an object"));
    };
    match root.get("hooks") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(hooks)) => Ok(Some(hooks)),
        Some(_) => Err(format!("{source} `hooks` is not an object")),
    }
}

/// The commands in one event's groups. `Null` reads as empty.
fn event_commands(
    groups: &Value,
    source: &str,
    event: &str,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let groups = match groups {
        Value::Null => return Ok(()),
        Value::Array(g) => g,
        _ => return Err(format!("{source} `hooks.{event}` is not an array")),
    };
    for group in groups {
        let Value::Object(group) = group else {
            return Err(format!("{source} {event} group is not an object"));
        };
        let entries = match group.get("hooks") {
            None | Some(Value::Null) => continue,
            Some(Value::Array(e)) => e,
            Some(_) => return Err(format!("{source} {event} `hooks` is not an array")),
        };
        for hook in entries {
            let Value::Object(hook) = hook else {
                return Err(format!("{source} {event} hook is not an object"));
            };
            match hook.get("command") {
                None | Some(Value::Null) => {}
                Some(Value::String(c)) if c.is_empty() => {}
                Some(Value::String(c)) => out.push(c.clone()),
                Some(_) => return Err(format!("{source} {event} command is not a string")),
            }
        }
    }
    Ok(())
}

/// Every hook command, all events, trust state excluded.
fn all_commands(data: &Value, source: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    if let Some(hooks) = hooks_table(data, source)? {
        for (event, groups) in hooks {
            if event != "state" {
                event_commands(groups, source, event, &mut out)?;
            }
        }
    }
    Ok(out)
}

fn session_start_commands(data: &Value, source: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    if let Some(groups) = hooks_table(data, source)?.and_then(|h| h.get("SessionStart")) {
        event_commands(groups, source, "SessionStart", &mut out)?;
    }
    Ok(out)
}

/// Only footnote's own Codex SessionStart commands.
fn is_footnote_codex_command(command: &str) -> bool {
    command.contains(SESSION_START_SCRIPT)
        && (command.contains("FNO_PLATFORM=codex")
            || command.contains("/footnote/hooks/session-start.sh"))
}

/// Codex keeps hook trust under `hooks.state`, a table. Any other shape is
/// malformed, and the doctor's reader says so, so the installer refuses it too.
fn codex_trust_state(data: &Value, source: &str) -> Result<(), String> {
    match hooks_table(data, source)?.and_then(|h| h.get("state")) {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(()),
        Some(_) => Err(format!("{source} `hooks.state` is not an object")),
    }
}

fn parse_toml(text: &str) -> Result<Value, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    serde_json::to_value(table).map_err(|e| e.to_string())
}

/// The two Codex hook layers, read without writing either.
#[derive(Debug, Default)]
struct CodexLayers {
    config_path: PathBuf,
    hooks_json_path: PathBuf,
    state: &'static str,
    json_foreign: Vec<String>,
    errors: Vec<String>,
}

fn inspect_codex(config_path: &Path, hooks_json_path: &Path) -> CodexLayers {
    let mut errors = Vec::new();
    let mut toml_all = Vec::new();
    let mut json_all = Vec::new();
    let mut json_footnote = Vec::new();
    if config_path.exists() {
        let read = std::fs::read_to_string(config_path)
            .map_err(|e| e.to_string())
            .and_then(|t| parse_toml(&t))
            .and_then(|v| {
                session_start_commands(&v, "config.toml")?;
                codex_trust_state(&v, "config.toml")?;
                all_commands(&v, "config.toml")
            });
        match read {
            Ok(all) => toml_all = all,
            Err(e) => errors.push(format!("{}: {e}", config_path.display())),
        }
    }
    if hooks_json_path.exists() {
        let read = std::fs::read_to_string(hooks_json_path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
            .and_then(|v| match v {
                Value::Object(_) => Ok(v),
                _ => Err("expected a JSON object".to_string()),
            })
            .and_then(|v| {
                let session = session_start_commands(&v, "hooks.json")?;
                Ok((session, all_commands(&v, "hooks.json")?))
            });
        match read {
            Ok((session, all)) => {
                json_footnote = session
                    .into_iter()
                    .filter(|c| is_footnote_codex_command(c))
                    .collect();
                json_all = all;
            }
            Err(e) => errors.push(format!("{}: {e}", hooks_json_path.display())),
        }
    }
    let state = match (errors.is_empty(), toml_all.is_empty(), json_all.is_empty()) {
        (false, _, _) => "malformed",
        (true, false, false) => "both",
        (true, false, true) => "toml-only",
        (true, true, false) => "json-only",
        (true, true, true) => "neither",
    };
    let json_foreign = json_all
        .into_iter()
        .filter(|c| !json_footnote.contains(c))
        .collect();
    CodexLayers {
        config_path: config_path.to_path_buf(),
        hooks_json_path: hooks_json_path.to_path_buf(),
        state,
        json_foreign,
        errors,
    }
}

fn codex_note(layers: &CodexLayers, migrated: bool, foreign_remains: bool) -> Option<String> {
    let (config, legacy) = (
        layers.config_path.display(),
        layers.hooks_json_path.display(),
    );
    if !layers.errors.is_empty() {
        return Some(format!(
            "malformed Codex hook config; left malformed input unchanged: {}",
            layers.errors.join("; ")
        ));
    }
    if foreign_remains {
        return Some(format!(
            "legacy hooks remain in {legacy}; foreign hooks were preserved and need manual \
             consolidation into {config} (TOML is preferred)"
        ));
    }
    if layers.state == "both" {
        let action = if migrated {
            "footnote-owned legacy JSON hooks were migrated; "
        } else {
            ""
        };
        if !layers.json_foreign.is_empty() {
            return Some(format!(
                "{action}both Codex hook layers contain hooks: {config} and {legacy}; TOML is \
                 preferred. Legacy JSON contains foreign hooks and needs manual consolidation; \
                 it was left unchanged"
            ));
        }
        return Some(format!(
            "{action}both Codex hook layers contain SessionStart hooks: {config} and {legacy}; \
             TOML is preferred. Re-run with --migrate-legacy-hooks-json to remove only \
             footnote-owned legacy JSON hooks"
        ));
    }
    migrated.then(|| format!("migrated footnote-owned legacy SessionStart hooks from {legacy}"))
}

// ---------------------------------------------------------------------------
// Installers
// ---------------------------------------------------------------------------

/// Merge footnote's SessionStart group into a Gemini settings.json.
pub fn install_gemini(command: &str, settings: &Path) -> InstallResult {
    let mut data = match load_settings(settings) {
        Ok(d) => d,
        Err(note) => return InstallResult::refused(settings, &note),
    };
    let Some(hooks) = data
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return InstallResult::refused(settings, "`hooks` is not an object; left unchanged");
    };
    let Some(session_start) = child_array(hooks, "SessionStart") else {
        return InstallResult::refused(
            settings,
            "`hooks.SessionStart` is not an array; left unchanged",
        );
    };
    let present = session_start
        .iter()
        .filter_map(|g| g.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_object)
        .any(|h| {
            h.get("name").and_then(Value::as_str) == Some(GEMINI_HOOK_NAME)
                || h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.ends_with(SESSION_START_SCRIPT))
        });
    if present {
        return InstallResult {
            already_present: true,
            ..InstallResult::at(settings)
        };
    }
    // No matcher: Gemini matchers are exact strings, so `startup` would miss
    // the resume and clear sources.
    session_start.push(json!({"hooks": [{
        "name": GEMINI_HOOK_NAME,
        "type": "command",
        "command": wrapped_command(command, "gemini"),
        "timeout": 10000,
    }]}));
    match write_json(settings, &Value::Object(data)) {
        Ok(backup) => InstallResult {
            changed: true,
            backup,
            ..InstallResult::at(settings)
        },
        Err(e) => InstallResult::refused(settings, &format!("write failed ({e}); left unchanged")),
    }
}

/// One cursor hook definition, typed for the dedupe read (R1: deserialize at
/// the boundary instead of string-keying the tree). Unknown fields ride
/// through untouched because only the write side rebuilds the tree.
#[derive(serde::Deserialize)]
struct CursorHookEntry {
    #[serde(default)]
    command: Option<String>,
}

/// Merge footnote's cursor hooks into a cursor hooks.json: sessionStart (the
/// presence report) and stop (the turn-end session-state push).
///
/// cursor's schema (cursor.com/docs/hooks): a `hooks` object keyed by
/// lowercase event names, each mapping to an array of definitions that carry
/// `command` directly - no nested `hooks` array, no matcher needed for a
/// session-level event. Merge-with-backup, idempotent per event on the script
/// token.
pub fn install_cursor(start_command: &str, stop_command: &str, hooks_json: &Path) -> InstallResult {
    let mut data = match load_settings(hooks_json) {
        Ok(d) => d,
        Err(note) => return InstallResult::refused(hooks_json, &note),
    };
    let Some(hooks) = data
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return InstallResult::refused(hooks_json, "`hooks` is not an object; left unchanged");
    };
    let mut added = false;
    for (event, command, script) in [
        ("sessionStart", start_command, CURSOR_SCRIPT),
        ("stop", stop_command, CURSOR_STOP_SCRIPT),
    ] {
        let Some(entries) = child_array(hooks, event) else {
            return InstallResult::refused(
                hooks_json,
                &format!("`hooks.{event}` is not an array; left unchanged"),
            );
        };
        let parsed: Vec<CursorHookEntry> =
            serde_json::from_value(Value::Array(entries.clone())).unwrap_or_default();
        if !parsed
            .iter()
            .any(|e| e.command.as_deref().is_some_and(|c| c.ends_with(script)))
        {
            entries.push(json!({
                "command": wrapped_command(command, "cursor"),
            }));
            added = true;
        }
    }
    if !added {
        return InstallResult {
            already_present: true,
            ..InstallResult::at(hooks_json)
        };
    }
    match write_json(hooks_json, &Value::Object(data)) {
        Ok(backup) => InstallResult {
            changed: true,
            backup,
            ..InstallResult::at(hooks_json)
        },
        Err(e) => {
            InstallResult::refused(hooks_json, &format!("write failed ({e}); left unchanged"))
        }
    }
}

/// Write footnote's SessionStart config into grok's per-file hooks directory.
///
/// grok reads every `*.json` under `~/.grok/hooks/` with the claude-compatible
/// nested schema (xai-org/grok-build custom-hooks.md), and each file is one
/// standalone config - so this writes its own `fno-session.json` instead of
/// merging a user file. Idempotent: the file is footnote's own output.
pub fn install_grok(command: &str, hooks_dir: &Path) -> InstallResult {
    let path = hooks_dir.join("fno-session.json");
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return InstallResult::refused(&path, &format!("mkdir failed ({e}); left unchanged"));
        }
    }
    let data = json!({
        "hooks": {
            "SessionStart": [
                {
                    "hooks": [
                        {
                            "type": "command",
                            "command": wrapped_command(command, "grok"),
                        }
                    ]
                }
            ]
        }
    });
    if std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|existing| existing == data)
    {
        return InstallResult {
            already_present: true,
            ..InstallResult::at(&path)
        };
    }
    match write_json(&path, &data) {
        Ok(_) => InstallResult {
            changed: true,
            ..InstallResult::at(&path)
        },
        Err(e) => InstallResult::refused(&path, &format!("write failed ({e}); left unchanged")),
    }
}

/// The worktree-remove script a WorktreeRemove command runs, by token, so a
/// quoted path or a trailing argument still matches.
pub(crate) fn worktree_script(command: &str) -> Option<String> {
    shlex::split(command)?
        .into_iter()
        .find(|t| t.ends_with(WORKTREE_REMOVE_SCRIPT))
}

/// Merge footnote's WorktreeRemove hook into a Claude settings.json.
///
/// `repair_only` re-points an entry whose script is gone (a plugin upgrade
/// moves the versioned install dir) and never adds one. A live entry that is
/// not the resolved path is re-pointed only by an explicit install: the
/// automatic repair would otherwise flip global settings between two live
/// roots on every session.
pub fn install_claude_worktree_remove(
    command: &str,
    settings: &Path,
    repair_only: bool,
) -> InstallResult {
    let mut data = match load_settings(settings) {
        Ok(d) => d,
        Err(note) => return InstallResult::refused(settings, &note),
    };
    let Some(hooks) = data
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return InstallResult::refused(settings, "`hooks` is not an object; left unchanged");
    };
    let Some(groups) = child_array(hooks, "WorktreeRemove") else {
        return InstallResult::refused(
            settings,
            "`hooks.WorktreeRemove` is not an array; left unchanged",
        );
    };
    let new_command = format!("bash {}", sh_quote(command));
    let wired = groups.iter_mut().find_map(|group| {
        group
            .get_mut("hooks")?
            .as_array_mut()?
            .iter_mut()
            .filter_map(Value::as_object_mut)
            .find_map(|h| {
                let script =
                    worktree_script(h.get("command").and_then(Value::as_str).unwrap_or(""))?;
                Some((h, script))
            })
    });
    if let Some((hook, script)) = wired {
        let live = Path::new(&script).is_file();
        if live && (repair_only || Path::new(&script) == Path::new(command)) {
            return InstallResult {
                already_present: true,
                ..InstallResult::at(settings)
            };
        }
        hook.insert("command".into(), Value::String(new_command));
        return match write_json(settings, &Value::Object(data)) {
            Ok(backup) => InstallResult {
                changed: true,
                backup,
                note: Some(format!("re-pointed from {script}")),
                ..InstallResult::at(settings)
            },
            Err(e) => {
                InstallResult::refused(settings, &format!("write failed ({e}); left unchanged"))
            }
        };
    }
    if repair_only {
        return InstallResult {
            note: Some("not wired; repair-only, nothing to repair".into()),
            ..InstallResult::at(settings)
        };
    }
    groups.push(json!({"hooks": [{"type": "command", "command": new_command}]}));
    match write_json(settings, &Value::Object(data)) {
        Ok(backup) => InstallResult {
            changed: true,
            backup,
            ..InstallResult::at(settings)
        },
        Err(e) => InstallResult::refused(settings, &format!("write failed ({e}); left unchanged")),
    }
}

fn claude_settings_path(home: &Path, config_dir: Option<&Path>) -> PathBuf {
    config_dir
        .map(|path| path.join("settings.json"))
        .unwrap_or_else(|| home.join(".claude/settings.json"))
}

pub(crate) fn user_claude_settings_path() -> PathBuf {
    let home = home();
    let config_dir = env_path("CLAUDE_CONFIG_DIR");
    claude_settings_path(&home, config_dir.as_deref())
}

pub(crate) fn claude_auto_mode_allow_status(settings: &Path) -> Result<bool, String> {
    let data = load_settings(settings)?;
    let Some(auto_mode) = data.get("autoMode") else {
        return Ok(false);
    };
    let Some(auto_mode) = auto_mode.as_object() else {
        return Err("`autoMode` is not an object; left unchanged".into());
    };
    let Some(allow) = auto_mode.get("allow") else {
        return Ok(false);
    };
    let Some(allow) = allow.as_array() else {
        return Err("`autoMode.allow` is not an array; left unchanged".into());
    };
    Ok(allow.iter().any(|v| v.as_str() == Some("$defaults"))
        && AUTO_MODE_RULES
            .iter()
            .all(|(_, rule)| allow.iter().any(|v| v.as_str() == Some(rule))))
}

pub(crate) fn install_claude_auto_mode_allow(settings: &Path) -> InstallResult {
    let mut data = match load_settings(settings) {
        Ok(data) => data,
        Err(note) => return InstallResult::refused(settings, &note),
    };
    if data.get("autoMode").is_some_and(|value| !value.is_object()) {
        return InstallResult::refused(settings, "`autoMode` is not an object; left unchanged");
    }
    let auto_mode = data
        .entry("autoMode")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("autoMode type checked above");
    if auto_mode
        .get("allow")
        .is_some_and(|value| !value.is_array())
    {
        return InstallResult::refused(
            settings,
            "`autoMode.allow` is not an array; left unchanged",
        );
    }
    let allow = auto_mode
        .entry("allow")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .expect("autoMode.allow type checked above");
    let mut merged = Vec::with_capacity(allow.len() + AUTO_MODE_RULES.len());
    let mut seen: Vec<&str> = Vec::new();
    for value in allow.iter() {
        let owned = value.as_str().unwrap_or("");
        match AUTO_MODE_RULES
            .iter()
            .find(|(prefix, _)| owned.starts_with(prefix))
        {
            Some((prefix, rule)) => {
                if !seen.contains(prefix) {
                    merged.push(json!(rule));
                    seen.push(prefix);
                }
            }
            None => merged.push(value.clone()),
        }
    }
    if !merged.iter().any(|v| v.as_str() == Some("$defaults")) {
        merged.insert(0, json!("$defaults"));
    }
    for (prefix, rule) in AUTO_MODE_RULES {
        if !seen.contains(&prefix) {
            merged.push(json!(rule));
        }
    }
    if *allow == merged {
        return InstallResult {
            already_present: true,
            ..InstallResult::at(settings)
        };
    }
    *allow = merged;
    match write_json(settings, &Value::Object(data)) {
        Ok(backup) => InstallResult {
            changed: true,
            backup,
            ..InstallResult::at(settings)
        },
        Err(e) => InstallResult::refused(settings, &format!("write failed ({e}); left unchanged")),
    }
}

pub(crate) fn telemetry_claude_otel_enabled() -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::digest_overlay::section_bool(&cwd, "telemetry", "claude_otel", true)
}

pub(crate) fn otel_port_file() -> PathBuf {
    crate::agents_view::runtime_home().join("otel").join("port")
}

const ENV_BLOCK: &str = "env";

/// Why the settings telemetry env could not be judged or written.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SettingsError(pub String);

impl From<String> for SettingsError {
    fn from(note: String) -> Self {
        SettingsError(note)
    }
}

impl From<crate::claude_otel_env::PortRecordError> for SettingsError {
    fn from(error: crate::claude_otel_env::PortRecordError) -> Self {
        SettingsError(error.0)
    }
}

/// The telemetry env pairs Claude settings still owe, or `None` when nothing
/// is owed: no published receiver port (4318 may be another collector), or
/// an env block that already points telemetry somewhere else.
fn claude_otel_env_owed(
    data: &Map<String, Value>,
    port_file: &Path,
) -> Result<Option<Vec<(String, String)>>, SettingsError> {
    let Some(port) = crate::claude_otel_env::published_port(port_file)? else {
        return Ok(None);
    };
    let empty = Map::new();
    let env = match data.get(ENV_BLOCK) {
        None => &empty,
        Some(Value::Object(env)) => env,
        Some(_) => {
            return Err(SettingsError(
                "`env` is not an object; left unchanged".into(),
            ))
        }
    };
    let ours = env
        .get(crate::claude_otel_env::LOGS_ENDPOINT)
        .and_then(Value::as_str)
        .is_some_and(|url| url.starts_with("http://127.0.0.1:") && url.ends_with("/v1/logs"));
    let operator_owned = [
        "CLAUDE_CODE_ENABLE_TELEMETRY",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
    ]
    .iter()
    .any(|key| env.contains_key(*key));
    if operator_owned && !ours {
        return Ok(None);
    }
    let desired = crate::claude_otel_env::receiver_env(port);
    let in_place = desired
        .iter()
        .all(|(key, value)| env.get(key).and_then(Value::as_str) == Some(value));
    Ok((!in_place).then_some(desired))
}

pub(crate) fn claude_otel_env_status(
    settings: &Path,
    port_file: &Path,
) -> Result<bool, SettingsError> {
    claude_otel_env_owed(&load_settings(settings)?, port_file).map(|owed| owed.is_none())
}

pub(crate) fn install_claude_otel_env(settings: &Path, port_file: &Path) -> InstallResult {
    let mut data = match load_settings(settings) {
        Ok(data) => data,
        Err(note) => return InstallResult::refused(settings, &note),
    };
    let pairs = match claude_otel_env_owed(&data, port_file) {
        Ok(Some(pairs)) => pairs,
        Ok(None) => {
            return InstallResult {
                already_present: true,
                ..InstallResult::at(settings)
            }
        }
        Err(note) => return InstallResult::refused(settings, &note.0),
    };
    let env = data
        .entry("env")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("env type checked above");
    for (key, value) in pairs {
        env.insert(key, Value::String(value));
    }
    match write_json(settings, &Value::Object(data)) {
        Ok(backup) => InstallResult {
            changed: true,
            backup,
            ..InstallResult::at(settings)
        },
        Err(e) => InstallResult::refused(settings, &format!("write failed ({e}); left unchanged")),
    }
}

fn codex_hook_present(text: &str) -> bool {
    match parse_toml(text).and_then(|v| session_start_commands(&v, "config.toml")) {
        Ok(commands) => commands.iter().any(|c| is_footnote_codex_command(c)),
        Err(_) => text.contains(SESSION_START_SCRIPT) || text.contains("FNO_PLATFORM=codex"),
    }
}

/// Remove footnote-owned SessionStart hooks from the legacy hooks.json,
/// after a backup. Returns the backup, the removed count, and whether any
/// foreign hook remains. The caller has already read the file as valid.
fn migrate_legacy_codex(path: &Path) -> std::io::Result<(Option<PathBuf>, usize, bool)> {
    let text = std::fs::read_to_string(path)?;
    let data: Value = serde_json::from_str(&text).map_err(std::io::Error::other)?;
    let foreign = |v: &Value| {
        all_commands(v, "hooks.json")
            .map(|c| !c.is_empty())
            .unwrap_or(false)
    };
    let mut migrated = data.clone();
    let mut removed = 0;
    if let Some(hooks) = migrated.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut kept_groups = Vec::new();
        for mut group in hooks
            .get("SessionStart")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let entries = group
                .get("hooks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let before = entries.len();
            let kept: Vec<Value> = entries
                .into_iter()
                .filter(|h| {
                    !h.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(is_footnote_codex_command)
                })
                .collect();
            removed += before - kept.len();
            if !kept.is_empty() {
                group["hooks"] = Value::Array(kept);
                kept_groups.push(group);
            }
        }
        if removed > 0 {
            if kept_groups.is_empty() {
                hooks.remove("SessionStart");
            } else {
                hooks.insert("SessionStart".into(), Value::Array(kept_groups));
            }
        }
    }
    if removed == 0 {
        return Ok((None, 0, foreign(&data)));
    }
    let bak = backup(path)?;
    let only_ours = migrated.as_object().is_some_and(|root| {
        root.get("hooks")
            .and_then(Value::as_object)
            .is_none_or(Map::is_empty)
            && root.keys().all(|k| k == "description" || k == "hooks")
    });
    if only_ours {
        std::fs::remove_file(path)?;
    } else {
        atomic_write(path, &render_json(path, &migrated)?)?;
    }
    Ok((bak, removed, foreign(&migrated)))
}

/// Append footnote's SessionStart block to a Codex config.toml. It appends
/// text rather than reserializing, so the user's comments survive.
pub fn install_codex(
    command: &str,
    config: &Path,
    hooks_json: &Path,
    migrate_legacy: bool,
) -> InstallResult {
    let before = inspect_codex(config, hooks_json);
    if !before.errors.is_empty() {
        let note = codex_note(&before, false, false).unwrap_or_default();
        return InstallResult::refused(config, &note);
    }
    let existing = std::fs::read_to_string(config).unwrap_or_default();
    let already_present = codex_hook_present(&existing);
    let mut result = InstallResult {
        already_present,
        needs_trust: true,
        ..InstallResult::at(config)
    };
    if !already_present {
        // A TOML basic string escapes the way a JSON string does.
        let quoted = Value::String(wrapped_command(command, "codex")).to_string();
        let block = format!(
            "{} - footnote SessionStart context injection.\n\
             # Codex treats this as an UNMANAGED hook: approve/trust it in Codex before it\n\
             # runs. Remove this block to uninstall.\n\
             [[hooks.SessionStart]]\n\n\
             [[hooks.SessionStart.hooks]]\n\
             type = \"command\"\n\
             command = {quoted}\n",
            crate::uninstall::CODEX_BLOCK_MARK
        );
        let sep = if existing.is_empty() || existing.ends_with("\n\n") {
            ""
        } else if existing.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let written = backup(config).and_then(|bak| {
            atomic_write(config, &format!("{existing}{sep}{block}"))?;
            Ok(bak)
        });
        match written {
            Ok(bak) => {
                result.backup = bak;
                result.changed = true;
            }
            Err(e) => {
                return InstallResult::refused(
                    config,
                    &format!("write failed ({e}); left unchanged"),
                )
            }
        }
    }
    let (mut migrated, mut foreign_remains) = (false, false);
    if migrate_legacy && hooks_json.exists() {
        match migrate_legacy_codex(hooks_json) {
            Ok((bak, removed, foreign)) => {
                result.legacy_backup = bak;
                migrated = removed > 0;
                foreign_remains = foreign;
                result.changed |= migrated;
            }
            Err(e) => {
                let message = format!("legacy hooks.json migration failed ({e})");
                result.note = Some(message.clone());
                result.error = Some(message);
                return result;
            }
        }
    }
    let after = inspect_codex(config, hooks_json);
    result.note = codex_note(&after, migrated, foreign_remains);
    result
}

// ---------------------------------------------------------------------------
// The commands
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub struct Opts {
    pub codex: bool,
    pub gemini: bool,
    pub claude: bool,
    pub cursor: bool,
    pub grok: bool,
    pub gemini_settings: Option<PathBuf>,
    pub codex_config: Option<PathBuf>,
    pub codex_hooks_json: Option<PathBuf>,
    pub claude_settings: Option<PathBuf>,
    pub cursor_hooks_json: Option<PathBuf>,
    pub grok_hooks_dir: Option<PathBuf>,
    pub migrate_legacy_hooks_json: bool,
    pub repair_only: bool,
}

/// `Ok(None)` is a help request. `codex_only` selects the
/// `cli-hooks-codex` flag set, which wires Codex alone.
pub fn parse_opts(tail: &[OsString], codex_only: bool) -> Result<Option<Opts>, String> {
    let mut o = Opts {
        codex: true,
        gemini: !codex_only,
        claude: !codex_only,
        cursor: !codex_only,
        grok: !codex_only,
        gemini_settings: None,
        codex_config: None,
        codex_hooks_json: None,
        claude_settings: None,
        cursor_hooks_json: None,
        grok_hooks_dir: None,
        migrate_legacy_hooks_json: false,
        repair_only: false,
    };
    let mut i = 0;
    while i < tail.len() {
        let arg = tail[i].to_str().ok_or("arguments must be UTF-8")?;
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (arg, None),
        };
        // `--codex=false` must refuse, not read as `--codex`.
        let takes_value = matches!(
            flag,
            "--codex-config"
                | "--codex-hooks-json"
                | "--gemini-settings"
                | "--claude-settings"
                | "--cursor-hooks-json"
                | "--grok-hooks-dir"
        );
        if inline.is_some() && !takes_value {
            return Err(format!("{flag} takes no value"));
        }
        let mut value = || -> Result<PathBuf, String> {
            if let Some(v) = inline.clone() {
                return Ok(PathBuf::from(v));
            }
            i += 1;
            tail.get(i)
                .map(PathBuf::from)
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match (flag, codex_only) {
            ("-h" | "--help", _) => return Ok(None),
            ("--codex-config", _) => o.codex_config = Some(value()?),
            ("--codex-hooks-json", true) => o.codex_hooks_json = Some(value()?),
            ("--migrate-legacy-hooks-json", true) => o.migrate_legacy_hooks_json = true,
            ("--codex", false) => o.codex = true,
            ("--no-codex", false) => o.codex = false,
            ("--gemini", false) => o.gemini = true,
            ("--no-gemini", false) => o.gemini = false,
            ("--claude", false) => o.claude = true,
            ("--no-claude", false) => o.claude = false,
            ("--cursor", false) => o.cursor = true,
            ("--no-cursor", false) => o.cursor = false,
            ("--grok", false) => o.grok = true,
            ("--no-grok", false) => o.grok = false,
            ("--gemini-settings", false) => o.gemini_settings = Some(value()?),
            ("--claude-settings", false) => o.claude_settings = Some(value()?),
            ("--cursor-hooks-json", false) => o.cursor_hooks_json = Some(value()?),
            ("--grok-hooks-dir", false) => o.grok_hooks_dir = Some(value()?),
            ("--repair-only", false) => o.repair_only = true,
            _ => return Err(format!("unknown option: {arg}")),
        }
        i += 1;
    }
    Ok(Some(o))
}

pub(crate) fn home() -> PathBuf {
    env_path("HOME").unwrap_or_else(|| PathBuf::from("."))
}

fn bak_suffix(bak: &Option<PathBuf>) -> String {
    bak.as_ref()
        .and_then(|b| b.file_name())
        .map(|n| format!("; backed up {}", n.to_string_lossy()))
        .unwrap_or_default()
}

/// Run every requested installer and print one line each. Exit 1 when any
/// installer refused.
pub fn run_opts(o: &Opts) -> i32 {
    let entry = plugin_script(SESSION_START_SCRIPT);
    if !entry.is_file() {
        eprintln!(
            "error: could not locate the installed footnote hooks dir ({}). Run from a \
             footnote-enabled session, or set CLAUDE_PLUGIN_ROOT.",
            entry.display()
        );
        return 1;
    }
    let command = entry.display().to_string();
    let (mut any_change, mut needs_trust, mut failed) = (false, false, false);

    if o.gemini && !o.repair_only {
        let path = o
            .gemini_settings
            .as_deref()
            .map(expand_tilde)
            .unwrap_or_else(|| home().join(".gemini/settings.json"));
        let res = install_gemini(&command, &path);
        any_change |= res.changed;
        let shown = path.display();
        if let Some(note) = &res.note {
            eprintln!("gemini: error: {note} ({shown})");
            failed = true;
        } else if res.already_present {
            println!("gemini: already wired ({shown})");
        } else {
            println!(
                "gemini: wired SessionStart -> {command} ({shown}{})",
                bak_suffix(&res.backup)
            );
        }
    }

    if o.codex && !o.repair_only {
        let config = o
            .codex_config
            .as_deref()
            .map(expand_tilde)
            .unwrap_or_else(|| {
                env_path("CODEX_HOME")
                    .unwrap_or_else(|| home().join(".codex"))
                    .join("config.toml")
            });
        let legacy = o
            .codex_hooks_json
            .as_deref()
            .map(expand_tilde)
            .unwrap_or_else(|| config.with_file_name("hooks.json"));
        let res = install_codex(&command, &config, &legacy, o.migrate_legacy_hooks_json);
        let shown = config.display();
        if let Some(error) = &res.error {
            eprintln!("codex: error: {error} ({shown})");
            failed = true;
        } else {
            any_change |= res.changed;
            needs_trust |= res.needs_trust;
            if let Some(note) = &res.note {
                println!("codex: {note}{} ({shown})", bak_suffix(&res.legacy_backup));
            } else if res.already_present {
                println!("codex: already wired ({shown})");
            } else {
                println!(
                    "codex: wired SessionStart -> {command} ({shown}{})",
                    bak_suffix(&res.backup)
                );
            }
        }
    }

    if o.cursor && !o.repair_only {
        let script = plugin_script(CURSOR_SCRIPT);
        let stop_script = plugin_script(CURSOR_STOP_SCRIPT);
        if !script.is_file() || !stop_script.is_file() {
            eprintln!(
                "cursor: error: could not locate cursor-session-report.sh or cursor-session-state-stop.sh ({})",
                script.display()
            );
            failed = true;
        } else {
            let path = o
                .cursor_hooks_json
                .as_deref()
                .map(expand_tilde)
                .unwrap_or_else(|| home().join(".cursor/hooks.json"));
            let res = install_cursor(
                &script.display().to_string(),
                &stop_script.display().to_string(),
                &path,
            );
            any_change |= res.changed;
            let shown = path.display();
            if let Some(note) = &res.note {
                eprintln!("cursor: error: {note} ({shown})");
                failed = true;
            } else if res.already_present {
                println!("cursor: already wired ({shown})");
            } else {
                println!(
                    "cursor: wired sessionStart + stop -> {} ({shown}{})",
                    script.display(),
                    bak_suffix(&res.backup)
                );
            }
        }
    }

    if o.grok && !o.repair_only {
        let script = plugin_script(GROK_SCRIPT);
        if !script.is_file() {
            eprintln!(
                "grok: error: could not locate grok-session-report.sh ({})",
                script.display()
            );
            failed = true;
        } else {
            let dir = o
                .grok_hooks_dir
                .as_deref()
                .map(expand_tilde)
                .unwrap_or_else(|| home().join(".grok/hooks"));
            let res = install_grok(&script.display().to_string(), &dir);
            any_change |= res.changed;
            let shown_path = dir.join("fno-session.json");
            let shown = shown_path.display();
            if let Some(note) = &res.note {
                eprintln!("grok: error: {note} ({shown})");
                failed = true;
            } else if res.already_present {
                println!("grok: already wired ({shown})");
            } else {
                println!("grok: wired SessionStart -> {} ({shown})", script.display());
            }
        }
    }

    if o.claude {
        let script = plugin_script_durable(WORKTREE_REMOVE_SCRIPT);
        if !script.is_file() {
            eprintln!(
                "claude: error: could not locate worktree-remove.sh ({})",
                script.display()
            );
            failed = true;
        } else {
            let path = o
                .claude_settings
                .as_deref()
                .map(expand_tilde)
                .unwrap_or_else(|| home().join(".claude/settings.json"));
            let res =
                install_claude_worktree_remove(&script.display().to_string(), &path, o.repair_only);
            any_change |= res.changed;
            let shown = path.display();
            if o.repair_only && !res.changed && res.error.is_none() {
                // Nothing wired, or already healthy: the session hook stays quiet.
            } else if let Some(error) = &res.error {
                eprintln!("claude: error: {error} ({shown})");
                failed = true;
            } else if res.already_present {
                println!("claude: already wired ({shown})");
            } else {
                let fixed = res
                    .note
                    .as_deref()
                    .map(|n| format!("; {n}"))
                    .unwrap_or_default();
                println!(
                    "claude: wired WorktreeRemove -> {} ({shown}{}{fixed})",
                    script.display(),
                    bak_suffix(&res.backup)
                );
            }
            if !o.repair_only && telemetry_claude_otel_enabled() {
                let otel = install_claude_otel_env(&path, &otel_port_file());
                any_change |= otel.changed;
                if let Some(error) = &otel.error {
                    eprintln!("claude: error: telemetry env: {error} ({})", path.display());
                    failed = true;
                } else if otel.changed {
                    println!("claude: wired telemetry env ({})", path.display());
                }
            }
        }
    }

    if needs_trust {
        println!(
            "\ncodex: the hook is UNTRUSTED until you approve it. Start Codex and approve the \
             footnote SessionStart hook, then confirm it fires."
        );
    }
    if failed {
        return 1;
    }
    if !any_change {
        println!("\nNothing to do (hooks already wired).");
    }
    0
}

/// `cli-hooks` (`codex_only` false) or `cli-hooks-codex` (true).
pub fn run(tail: &[OsString], codex_only: bool) -> i32 {
    let usage = if codex_only {
        CODEX_USAGE
    } else {
        CLI_HOOKS_USAGE
    };
    match parse_opts(tail, codex_only) {
        Ok(Some(o)) => run_opts(&o),
        Ok(None) => {
            println!(
                "{usage}\n\nWire footnote's user-level CLI hooks: the Codex and Gemini SessionStart \
                 context hook, and Claude's WorktreeRemove hook. Each write is idempotent, backs \
                 the file up first, and keeps your other hooks."
            );
            0
        }
        Err(e) => {
            eprintln!("{e}\n{usage}");
            2
        }
    }
}

#[cfg(test)]
#[path = "cli_hooks_tests.rs"]
mod tests;
