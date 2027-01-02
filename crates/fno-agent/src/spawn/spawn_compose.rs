//! The spawn-defaults composition, ported from Python
//! `fno.agents.spawn_defaults.inject_spawn_defaults` (766 lines). Rust owns
//! the rung order, the argv assembly and the refusal texts; the Python seam
//! keeps the call site and becomes a transport
//! (`compose_spawn_argv`). Split in two: [`gather`] reads the world into
//! [`Inputs`]; [`compose`] is pure, so the characterization goldens
//! (`tests/fixtures/spawn_compose/`) feed it parsed TOML and never touch the
//! environment. Reached as payload kind `compose` on the spawn-overlay command.

use crate::harness::{AsHarness, Harness};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::Path;

const ROLE_COMMANDS: [&str; 3] = ["lead", "term", "fno-me"];
/// Keep the old spelling on the canonical profile key for one release.
const COMMAND_ALIASES: [(&str, &str); 1] = [("do", "execute")];
/// A lane is a COMPLETE coordinate: route/model stop at the lane.
const LANE_EXCLUSIVE: [&str; 2] = ["route", "model"];
#[path = "spawn_compose_defaults.rs"]
mod launch_defaults;
/// The one built-in answer for an unattended worker's permission mode.

/// The pure compose's world: everything `gather` read, so the goldens can
/// hand it over pre-parsed.
pub struct Inputs {
    pub argv: Vec<String>,
    /// `agents.defaults` (empty table when unset).
    pub defaults: toml::Value,
    /// `agents.profiles` (empty table when unset).
    pub profiles: toml::Value,
    /// `dispatch.commands` registry (empty table when unset).
    pub dispatch_commands: toml::Value,
    /// The shipped footnote command roster.
    pub roster: Vec<String>,
    pub node_command: Option<String>,
    pub env_node: Option<String>,
    /// The resolved ambient harness (Python's `resolve_dispatch_harness`
    /// builtin default is claude).
    pub ambient_harness: String,
    pub apply_permission_builtin: bool,
    pub scan: Value,
    pub facts: Value,
    /// `agents.leads` (empty table when unset): the per-scope lead-spawn
    /// pin. Read only for a `--promote` or `--hand-off` spawn; a plain
    /// spawn never consults it.
    pub leads: toml::Value,
    /// The calling session's registry row, read at admission for a lead
    /// spawn only: the predecessor tier of the pin.
    pub predecessor_model: Option<String>,
    pub predecessor_harness: Option<String>,
    /// The calling row's `role_scope`, passed in the admission payload: a
    /// `--hand-off` spawn inherits it as its team-key scope. A `--promote`
    /// argv names its own scope on the argv and ignores this.
    pub hand_off_scope: Option<String>,
    /// The resolved node id (flag/env/seed) and its graph row.
    pub node: Option<String>,
    pub node_row: Option<Value>,
    /// Print the routing provenance line (`applied axis=value (source) ...`).
    /// Default false: a spawn prints what the user acts on; the provenance
    /// rides `--verbose`.
    pub verbose: bool,
}

/// The admission payload's lead-seed block, parsed once (R1: no
/// string-literal `.get` reads): the predecessor tier and the hand-off
/// scope the calling row supplies. Absent keys and nulls read as `None`.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct LeadSeed<'a> {
    predecessor_model: Option<&'a str>,
    predecessor_harness: Option<&'a str>,
    role_scope: Option<&'a str>,
}

/// Production read side: config subtrees, the node and its row, the ambient
/// harness. The parity tests never call this.
pub fn gather(ask: &Value, cwd: &Path) -> Inputs {
    let cfg = |keys: &[&str]| {
        crate::agents_config::config_value_deep(cwd, keys)
            .unwrap_or_else(|| toml::Value::Table(toml::map::Map::new()))
    };
    let scan = ask.get("scan").cloned().unwrap_or_else(|| json!({}));
    // The lead seed, parsed once against the payload's borrowed value.
    let seed = LeadSeed::deserialize(ask).unwrap_or_default();
    let env_node = ask
        .get("env_node")
        .and_then(Value::as_str)
        .map(str::to_string);
    let flag_node = scan
        .get("flag_node")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|v| !v.is_empty());
    let argv: Vec<String> = ask
        .get("argv")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    let node = resolve_node_id(&argv, &scan, flag_node, env_node.clone());
    let node_row = node
        .as_ref()
        .and_then(|id| graph_row_for(id))
        .filter(|row| row.is_object());
    Inputs {
        ambient_harness: crate::claims::resolve_harness_from(|key| {
            std::env::var(key).ok().filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "claude".to_string()),
        apply_permission_builtin: ask
            .get("permission_builtin")
            .map(|v| !v.is_null())
            .unwrap_or(true),
        argv,
        defaults: cfg(&["agents", "defaults"]),
        // The registered-command table. The leg this ports read a
        // dispatch key no config model defines, so it never fired.
        dispatch_commands: toml::Value::Table(
            crate::agents_config::authority_table(
                cwd,
                crate::trusted_config::TrustedKey::DispatchCommandRegistry,
            )
            .unwrap_or_default(),
        ),
        env_node,
        facts: peak_facts(ask.get("facts").cloned().unwrap_or_else(|| json!({}))),
        leads: cfg(&["agents", "leads"]),
        predecessor_model: seed
            .predecessor_model
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        predecessor_harness: seed
            .predecessor_harness
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        hand_off_scope: seed
            .role_scope
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        node,
        node_row,
        node_command: ask
            .get("node_command")
            .and_then(Value::as_str)
            .map(str::to_string),
        profiles: cfg(&["agents", "profiles"]),
        roster: crate::provider::footnote_commands().into_iter().collect(),
        scan,
        verbose: ask.get("verbose").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// The node id the old seam resolved: `--node` wins, then the env carrier,
/// then the seed slot's payload-named node (the `spawn-axes` `spawn_node`
/// ask, now in-process).
fn resolve_node_id(
    argv: &[String],
    scan: &Value,
    flag_node: Option<String>,
    env_node: Option<String>,
) -> Option<String> {
    if let Some(flag) = flag_node {
        return Some(flag);
    }
    // No flag: the ask resolves seed-first, then the env carrier.
    let ask = json!({
        "argv": argv,
        "seed_index": scan.get("seed_index"),
        "seed_form": scan.get("seed_form"),
        "flag_node": Value::Null,
        "env_node": env_node,
    });
    let answer = crate::node_seed::resolve_node(&ask);
    answer
        .get("node")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|v| !v.is_empty())
}

/// The grid row Python's `_grid_node` read: the node's entry in the graph
/// store, advisory only.
///
/// The store resolves through the config chain (`graph_path_for`), the same
/// channel every write door uses, NOT the env-and-HOME default: a spawn run
/// under the documented state_dir sandbox (docs/path-config.md) read the
/// caller's real graph here and refused a node the sandbox store held.
pub(crate) fn graph_row_for(node_id: &str) -> Option<Value> {
    let rows = crate::graph_store::read_rows_where(
        &crate::graph_get::graph_path_for(&std::env::current_dir().unwrap_or_default()),
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(vec![node_id.to_string()]),
                ..Default::default()
            },
            with_blockers: true,
            ..Default::default()
        },
    )
    .ok()?;
    crate::graph_get::find_entry(&rows, node_id).cloned()
}

/// The first command-shaped token anywhere in the seed, sigil and namespace
/// stripped.
fn command_token(seed: Option<&str>) -> Option<String> {
    let seed = seed?;
    for tok in seed.split_whitespace() {
        if let Some((command, _)) = crate::provider::parse_command_token(tok) {
            return Some(command.to_string());
        }
    }
    None
}

/// Whether the seed's command token carried the `fno:` namespace - the one
/// marker that PROVES the seed names a footnote stage (Python
/// `_carries_fno_namespace`).
fn carries_namespace(seed: Option<&str>, tok: &str) -> bool {
    let Some(seed) = seed else {
        return false;
    };
    seed.split_whitespace()
        .any(|t| matches!(crate::provider::parse_command_token(t), Some((v, true)) if v == tok))
}

fn known_command_keys(inputs: &Inputs) -> (Vec<String>, bool) {
    let mut known: Vec<String> = inputs
        .profiles
        .as_table()
        .map(|t| t.keys().cloned().collect())
        .unwrap_or_default();
    let roster_ok = !inputs.roster.is_empty();
    known.extend(inputs.roster.iter().cloned());
    if let Some(registry) = inputs.dispatch_commands.as_table() {
        for key in registry.keys() {
            let canon = crate::backlog::fields::canonical_command_key(key);
            let canon = canon.trim_start_matches('/').to_string();
            if !canon.is_empty() && !known.iter().any(|k| k == &canon) {
                known.push(canon);
            }
        }
    }
    (known, roster_ok)
}

/// The seed's profile key: a resolvable command token
/// names its canonical profile; a lead command or no token names `role`; an
/// unknown `fno:`-namespaced token refuses (None).
fn profile_key(seed: Option<&str>, known: Option<&[String]>) -> Option<String> {
    let Some(tok) = command_token(seed) else {
        return Some("role".to_string());
    };
    let key = COMMAND_ALIASES
        .iter()
        .find(|(old, _)| *old == tok)
        .map(|(_, new)| new.to_string())
        .unwrap_or_else(|| tok.clone());
    if ROLE_COMMANDS.contains(&key.as_str()) {
        return Some("role".to_string());
    }
    match known {
        None => Some(key),
        Some(known) => {
            if known.iter().any(|k| k == &tok) || known.iter().any(|k| k == &key) {
                return Some(key);
            }
            if carries_namespace(seed, &tok) {
                return None;
            }
            Some("role".to_string())
        }
    }
}

/// The scan projection Python computed once, before the slot resolver: a
/// lane named on the command line, an occupied model axis, a `--yolo`
/// spelling of the permission knob.
pub(crate) struct Axes {
    pub has_harness: bool,
    pub explicit_harness: Option<String>,
    pub has_model: bool,
    pub explicit_vendor: Option<String>,
    pub explicit_vendor_present: bool,
    pub explicit_route: bool,
    pub route_value: Option<String>,
    pub model_value: Option<String>,
    pub explicit_substrate: Option<String>,
    pub permission_value: Option<String>,
    pub flag_node: Option<String>,
    pub seed: Option<String>,
    pub account_flag_present: bool,
    pub tab_flag_present: bool,
    pub name: Option<String>,
    pub positional_present: bool,
    pub has_resume: bool,
}

fn scan_of(scan: &Value) -> Axes {
    let s = |key: &str| -> Option<String> {
        scan.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|v| !v.is_empty())
    };
    let b = |key: &str| scan.get(key).and_then(Value::as_bool).unwrap_or(false);
    Axes {
        has_harness: b("has_harness"),
        explicit_harness: s("explicit_harness"),
        has_model: b("has_model"),
        explicit_vendor_present: scan
            .get("explicit_vendor")
            .and_then(Value::as_str)
            .is_some(),
        explicit_vendor: s("explicit_vendor"),
        explicit_route: b("explicit_route"),
        route_value: s("route_value"),
        model_value: s("model_value"),
        explicit_substrate: s("explicit_substrate"),
        permission_value: s("permission_value"),
        flag_node: s("flag_node"),
        seed: s("seed"),
        account_flag_present: b("account_flag_present"),
        tab_flag_present: b("tab_flag_present"),
        name: s("name"),
        positional_present: b("positional_present"),
        has_resume: b("has_resume"),
    }
}

fn profile_table<'a>(inputs: &'a Inputs, command: &str) -> Option<(&'a toml::Table, String)> {
    let profiles = inputs.profiles.as_table()?;
    let direct = profiles.get(command);
    if let Some(t) = direct.and_then(toml::Value::as_table) {
        return Some((t, command.to_string()));
    }
    // The legacy alias: the canonical command keeps the old spelling's row.
    let legacy = COMMAND_ALIASES
        .iter()
        .find(|(_, new)| *new == command)
        .map(|(old, _)| old.to_string());
    let old = legacy?;
    let table = profiles.get(&old)?.as_table()?;
    Some((table, old))
}

fn cfg_str(table: Option<&toml::Table>, key: &str) -> String {
    table
        .and_then(|t| t.get(key))
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// One field's effective value + source rung: lane > profile > defaults,
/// harness-blind (the two harness rungs live in the overlay answer).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Field(pub String, pub Option<String>);

fn field_read(
    lane: Option<&Value>,
    lane_index: Option<usize>,
    profile: Option<&toml::Table>,
    profile_command: &str,
    defaults: &toml::Table,
    name: &str,
) -> Field {
    if let (Some(lane), Some(index)) = (lane, lane_index) {
        let value = lane_value(lane, name);
        if !value.is_empty() {
            return Field(
                value,
                Some(format!("agents.profiles.{profile_command}.lanes[{index}]")),
            );
        }
        if LANE_EXCLUSIVE.contains(&name) {
            return Field(String::new(), None);
        }
    }
    let pv = cfg_str(profile, name);
    if !pv.is_empty() {
        return Field(pv, Some(format!("agents.profiles.{profile_command}")));
    }
    let dv = cfg_str(Some(defaults), name);
    if !dv.is_empty() {
        return Field(dv, Some("agents.defaults".to_string()));
    }
    Field(String::new(), None)
}

fn lane_value(lane: &Value, name: &str) -> String {
    lane.get(name)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// The compose's answer, exactly what the transport applies.
#[derive(Debug, Clone)]
pub struct Answer {
    pub argv: Vec<String>,
    pub stderr: Vec<String>,
    pub exit: i32,
    pub stdout: Option<Value>,
    pub events: Vec<Value>,
    pub injected: bool,
    /// The take-over reason the compose consumed from the argv, carried in
    /// the answer to the in-process seam - never the environment, which a
    /// child inherits and any process can set.
    pub take_over: String,
    /// The lead pin's model tier that applied, carried only when the spawn
    /// is a lead spawn (`--promote`/`--hand-off`) and the pin chose the
    /// model: the receipt names the tier (`agents.leads.<scope>`,
    /// `agents.leads.default`, `predecessor`, `capabilities <harness>`).
    /// Cleared when the pin's `--model` never landed behind the fence.
    pub model_basis: Option<String>,
    /// The billing gate needs `facts.role_resolves` and the ask carried no
    /// answer: nothing applied, nothing journaled; the transport resolves
    /// the role once and asks again.
    pub role_gate_needed: bool,
}

impl Answer {
    pub fn to_value(&self) -> Value {
        json!({
            "argv": self.argv,
            "stderr": self.stderr,
            "exit": self.exit,
            "stdout": self.stdout.clone().unwrap_or(Value::Null),
            "events": self.events,
            "injected": self.injected,
            "take_over": self.take_over,
            "model_basis": self.model_basis,
            "role_gate_needed": self.role_gate_needed,
        })
    }
}

/// Output collector shared by the stages, in the seam's own order.
#[derive(Default)]
struct Seam {
    stderr: Vec<String>,
    applied: Vec<Value>,
    suppressed: Vec<Value>,
    inject: Vec<String>,
    bundle: Vec<String>,
    /// A pick's model with no route: it rides the harness argv behind the
    /// `--` fence, after any lane bundle.
    harness_model: Option<String>,
    /// The pin tier that chose `harness_model`, named in the receipt. Set
    /// by the lead pin only; cleared when the fence skips the model.
    model_basis: Option<String>,
    events: Vec<Value>,
    exit: Option<i32>,
    stdout: Option<Value>,
    argv: Option<Vec<String>>,
    injected: bool,
    role_gate_needed: bool,
    take_over: String,
    verbose: bool,
    /// The lead pin chose the harness, so no configured default may.
    harness_settled: bool,
}

impl Seam {
    /// A refusal. The trailing "refusing; no worker launched" line is the
    /// caller's vocabulary (only some Python refusals printed it), never a
    /// fixture of this function.
    fn refuse(&mut self, line: String) {
        self.stderr.push(line);
        self.exit = Some(2);
    }

    fn note(&mut self, line: String) {
        self.stderr.push(line);
    }

    /// Routing detail the operator does not act on: it prints under
    /// `--verbose` only. Every such line stays in `suppressed` for the journal.
    fn detail(&mut self, line: String) {
        if self.verbose {
            self.stderr.push(line);
        }
    }

    /// An axes message line. A route that did not apply and an unverified
    /// bundle change what the worker bills or runs, so they always print.
    fn axes_message(&mut self, line: String) {
        if line.starts_with("fno agent spawn: route skipped")
            || line.starts_with("fno agent spawn: bundle ")
        {
            self.note(line);
        } else {
            self.detail(line);
        }
    }
}

/// The stage context: Python's locals a stage reads, one struct so the
/// stages stay pure over the same world the goldens pinned.
struct Stage<'a> {
    inputs: &'a Inputs,
    scan: Axes,
    command: String,
    profile_command: String,
    profile: Option<&'a toml::Table>,
    defaults: toml::Table,
    lane: Option<Value>,
    lane_index: Option<usize>,
    slot_candidate: Option<Value>,
    slot_chain: Vec<String>,
    fingerprint: String,
    grid_account_injected: bool,
    node_id_present: bool,
    overlay_answer: Option<Value>,
    fields: Option<Fields>,
}

impl<'a> Stage<'a> {
    fn argv_tail(&self) -> Vec<String> {
        self.inputs.argv.iter().skip(1).cloned().collect()
    }

    /// The tail the spawn-token scanners read: pre-fence tokens only.
    fn spawn_token_tail(&self) -> Vec<String> {
        let tail = self.argv_tail();
        match tail.iter().position(|t| t == "--argv" || t == "--") {
            Some(cut) => tail[..cut].to_vec(),
            None => tail,
        }
    }

    fn fields(&self) -> &Fields {
        self.fields
            .as_ref()
            .expect("fields were read before this stage")
    }
}

/// The pure composition: the ported body of the old Python seam, in the
/// order Python ran it.
pub fn compose(inputs: &Inputs) -> Answer {
    let scan = scan_of(&inputs.scan);
    let mut seam = Seam {
        argv: Some(inputs.argv.clone()),
        verbose: inputs.verbose,
        ..Default::default()
    };
    compose_body(inputs, scan, &mut seam);
    // Python printed one stderr line per visual line; a refusal composed
    // with embedded newlines lands as separate entries.
    let stderr = seam
        .stderr
        .iter()
        .flat_map(|line| line.split('\n').map(str::to_string))
        .collect();
    Answer {
        // A refused spawn never hands the caller an argv: Python's seam
        // raised SystemExit inside, so the transport kept the argv it was
        // given. The answer carries the input argv unchanged on any
        // nonzero exit, injected or not.
        argv: if seam.exit.unwrap_or(0) != 0 {
            inputs.argv.clone()
        } else {
            seam.argv.take().unwrap_or_default()
        },
        stderr,
        exit: seam.exit.unwrap_or(0),
        stdout: seam.stdout.take(),
        events: seam.events,
        injected: seam.injected,
        take_over: std::mem::take(&mut seam.take_over),
        // A refused spawn never launches, so the pin's tier dies with it -
        // the same fallback rule the argv arm above applies.
        model_basis: if seam.exit.unwrap_or(0) != 0 {
            None
        } else {
            seam.model_basis.take()
        },
        role_gate_needed: seam.role_gate_needed,
    }
}

fn compose_body(inputs: &Inputs, scan: Axes, seam: &mut Seam) {
    // Python's passthrough gates: a non-spawn head, or -h/--help before the
    // --argv boundary, returns unchanged and journals nothing.
    let help_rides = inputs
        .argv
        .iter()
        .skip(1)
        .take_while(|a| a.as_str() != "--argv")
        .any(|a| a == "-h" || a == "--help");
    if inputs.argv.first().map(String::as_str) != Some("spawn") || help_rides {
        return;
    }
    // The take-over reason travels inside the answer, in process. A value
    // in the environment is a forgery or a stale leak: nothing sets it, so
    // any spawn under one refuses.
    if std::env::var_os("FNO_SPAWN_TAKE_OVER").is_some() {
        seam.refuse(
            "spawn: FNO_SPAWN_TAKE_OVER is set in this process's environment. The \
             take-over reason travels inside the compose answer, never the \
             environment; a child must never inherit it. Clear it and re-run."
                .to_string(),
        );
        return;
    }
    // The take-over front door: the ask is only legal shaped as
    // `spawn --promote <scope> --take-over "<why>"`. Refusing here keeps
    // the shape check in Rust. On the legal shape the flag is CONSUMED
    // here and its reason rides the answer to the in-process seam, so the
    // Python flag surface stays at net zero (lead ruling 2026-10-16):
    // typer never declares --take-over.
    if argv_has_take_over(&inputs.argv) {
        if !argv_has_team(&inputs.argv) || argv_has_hand_off(&inputs.argv) {
            seam.refuse(
                "--take-over moves a sub-team to the new colleague and needs --promote <scope>; \
                 it cannot be combined with --hand-off."
                    .to_string(),
            );
            return;
        }
        if let Some(argv) = seam.argv.as_mut() {
            let mut reason = String::new();
            loop {
                let cut = argv
                    .iter()
                    .position(|t| t.as_str() == "--argv" || t.as_str() == "--")
                    .unwrap_or(argv.len());
                match argv[1..cut]
                    .iter()
                    .position(|t| t == "--take-over" || t.starts_with("--take-over="))
                {
                    Some(at) => {
                        let i = at + 1;
                        if argv[i].starts_with("--take-over=") {
                            reason = argv[i]["--take-over=".len()..].to_string();
                            argv.remove(i);
                        } else {
                            // A separate value must sit inside the fence: with
                            // --take-over last, the next token is the --argv
                            // fence or a payload word, and neither is a reason.
                            // A flag-shaped token is never a reason either:
                            // eating one would silently rewrite the ask.
                            if i + 1 < cut && !argv[i + 1].starts_with('-') {
                                reason = argv[i + 1].clone();
                                argv.remove(i);
                                argv.remove(i);
                            } else {
                                argv.remove(i);
                            }
                        }
                    }
                    None => break,
                }
            }
            seam.take_over = reason.trim().to_string();
        }
        if seam.take_over.is_empty() {
            // The flag without a usable value must not degrade to a plain
            // promote: the settle's own refusal would never see the ask,
            // and the colleague would launch unjournaled.
            seam.refuse(
                "--take-over needs a reason: --take-over \"why the \
                 paused lead is unreachable\""
                    .to_string(),
            );
            return;
        }
    }
    let (command, profile_command, profile) = match resolve_profile(inputs, &scan) {
        Ok(found) => found,
        Err(lines) => {
            for line in lines {
                seam.refuse(line);
            }
            return;
        }
    };
    let defaults = inputs.defaults.as_table().cloned().unwrap_or_default();
    let node_id_present =
        scan.flag_node.is_some() || inputs.env_node.is_some() || inputs.node.is_some();
    let mut stage = Stage {
        inputs,
        scan,
        command,
        profile_command,
        profile: profile.as_ref(),
        defaults,
        lane: None,
        lane_index: None,
        slot_candidate: None,
        slot_chain: Vec::new(),
        fingerprint: String::new(),
        grid_account_injected: false,
        node_id_present,
        overlay_answer: None,
        fields: None,
    };
    walk_stage(&mut stage, seam);
    if seam.exit.is_some() {
        return;
    }
    let mut stage = {
        let fields = read_fields(&stage);
        stage.fields = Some(fields);
        stage
    };
    {
        let fields = stage.fields();
        if early_return(&stage, fields, seam) {
            if seam.exit.is_none() {
                peak_stage(&stage, seam);
            }
            return;
        }
    }
    harness_inject(&stage, seam);
    grid_inject(&mut stage, seam);
    lane_model_pin(&stage, seam);
    lead_pin_stage(&stage, seam);
    launch_defaults::harness_stage(&stage, seam);
    if seam.exit.is_some() {
        return;
    }
    billing_axes(&mut stage, seam);
    overlay_stage(&mut stage, seam);
    if seam.exit.is_some() {
        return;
    }
    pane_bundle_stage(&mut stage, seam);
    let launched = resolved_harness(&stage).unwrap_or_default();
    launch_defaults::launch_stage(&stage, seam, &launched);
    floor_stage(&stage, seam);
    if seam.exit.is_some() {
        return;
    }
    assemble(&mut stage, seam);
    peak_stage(&stage, seam);
}

/// The clock and the person mark a spawn is judged by. A caller that passed
/// none (the goldens) judges no peak.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct PeakFacts {
    now_epoch: Option<i64>,
    person: bool,
}

impl PeakFacts {
    fn read(facts: &Value) -> Self {
        PeakFacts::deserialize(facts).unwrap_or_default()
    }
}

/// Stamp the clock and the caller's person proof onto the gathered facts; a
/// value the caller already passed wins, so a test pins both.
fn peak_facts(mut facts: Value) -> Value {
    if let Some(map) = facts.as_object_mut() {
        map.entry("now_epoch")
            .or_insert_with(|| json!(crate::spawn::peak::now_epoch()));
        map.entry("person")
            .or_insert_with(|| json!(crate::spawn::peak::caller_is_person()));
    }
    facts
}

/// A start on a provider inside its peak hours. A person, a resume, a node pin
/// and a start with no other lane warn and run; any other caller is refused
/// while another lane can take the work. Judged on the final argv, before any
/// claim is reserved, and `--force` does not lift it. A relayed spawn is judged
/// by the machine that runs it.
fn peak_stage(stage: &Stage, seam: &mut Seam) {
    let facts = PeakFacts::read(&stage.inputs.facts);
    let Some(now) = facts.now_epoch else {
        return;
    };
    let argv = seam.argv.clone().unwrap_or_default();
    let head = match argv.iter().position(|t| t == "--argv" || t == "--") {
        Some(cut) => argv.get(..cut).unwrap_or(&[]),
        None => argv.as_slice(),
    };
    if flag_of(head, &["--machine"]).is_some()
        || flag_of(head, &["--name"]).is_some_and(|n| n.contains('@'))
    {
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let Some(vendor) = argv_vendor(stage, head, &argv, &cwd) else {
        return;
    };
    let Some(held) = crate::spawn::peak::held(&cwd, &vendor, now) else {
        return;
    };
    let free = if facts.person || stage.scan.has_resume {
        None
    } else {
        command_free_lane(stage, &cwd, now)
    };
    match free {
        Some(lane) => seam.refuse(format!(
            "fno agent spawn: provider {} is at peak hours until {}; lane {lane} can take the \
             work\nfno agent spawn: refusing; no worker launched. Start on that lane, or wait \
             for off-peak.",
            held.vendor, held.off_peak
        )),
        None => seam.note(format!("fno agent spawn: {}", held.warning())),
    }
}

/// `--flag value` or `--flag=value` among `tokens`.
fn flag_of(tokens: &[String], flags: &[&str]) -> Option<String> {
    let mut words = tokens.iter();
    while let Some(word) = words.next() {
        for flag in flags {
            if word == flag {
                return words.next().cloned();
            }
            if let Some(v) = word.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// The provider the composed argv bills: its route, else `-P`, else its account
/// record's vendor, else the vendor its harness and model name. The ambient route stamp is never read, since an
/// unrouted child has it cleared.
fn argv_vendor(stage: &Stage, head: &[String], argv: &[String], cwd: &Path) -> Option<String> {
    if let Some(route) = flag_of(head, &["--route"]) {
        return crate::spawn_route::route_vendor(&route, cwd);
    }
    if let Some(vendor) = flag_of(head, &["--provider", "-P"]) {
        return Some(vendor);
    }
    if let Some(account) = flag_of(head, &["--account"]) {
        let vendors = crate::route_gather::account_record_vendors(cwd);
        if let Some(vendor) = vendors.get(&account).and_then(Value::as_str) {
            return Some(vendor.to_string());
        }
    }
    let harness = flag_of(head, &["--harness", "-H"]).or_else(|| resolved_harness(stage))?;
    let model = flag_of(argv, &["--model", "-m"]).unwrap_or_default();
    crate::spawn::peak::vendor_of(&harness, &model)
}

/// The lane another start could take: the walk for this command's profile.
fn command_free_lane(stage: &Stage, cwd: &Path, now: i64) -> Option<String> {
    let constrain = Some(cfg_str(stage.profile, "provider")).filter(|v| !v.trim().is_empty());
    free_lane(
        cwd,
        json!({
            "rung_base": format!("agents.profiles.{}", stage.profile_command),
            "lanes_raw": lanes_payload(stage.profile),
            "profile": crate::route_gather::profile_fields_for(stage.profile),
            "node": stage.inputs.node_row,
            "substrate": stage.scan.explicit_substrate,
            "permission_mode": stage.scan.permission_value,
            "constrain_harness": constrain,
            "work_command": stage.command,
            "now_epoch": now,
        }),
    )
}

/// "Another lane can take the work": the walk `ask` names, with held providers
/// left out, picks a configured lane. A grid pick or a node pin carries no
/// `lane_rung`, so a profile with no lanes and a pinned node have no other lane.
pub(crate) fn free_lane(cwd: &Path, mut ask: Value) -> Option<String> {
    if let Some(map) = ask.as_object_mut() {
        map.insert("peak_strict".into(), json!(true));
    }
    let out = crate::route_slot::resolve_slot_payload(&crate::route_gather::fill(&ask, cwd));
    let text = |at: &str| out.pointer(at).and_then(Value::as_str);
    if text("/status") != Some("pick") {
        return None;
    }
    text("/candidate/lane_rung")?;
    text("/candidate/lane").map(str::to_string)
}

/// `agents.profiles.<command>.min_band`: refuse a spawn whose resolved model
/// bands below the floor, a typed pin included. No key, no read.
fn floor_stage(stage: &Stage, seam: &mut Seam) {
    if !stage.profile.is_some_and(|p| p.contains_key("min_band")) {
        return;
    }
    let floor = toml::Value::String(cfg_str(stage.profile, "min_band"));
    let scan = &stage.scan;
    let injected = seam
        .inject
        .iter()
        .position(|t| t == "--route")
        .and_then(|at| seam.inject.get(at + 1))
        .cloned();
    // Typed axes outrank a pick, and a pick outranks the config scalars the
    // launch template reads later (lane > profile > defaults).
    let typed_other_axis = scan.has_model || scan.explicit_vendor_present;
    let route = scan
        .route_value
        .clone()
        .filter(|_| scan.explicit_route)
        .or_else(|| (!typed_other_axis).then_some(injected).flatten())
        .or_else(|| {
            let configured = stage.fields().route.0.clone();
            (!typed_other_axis && !configured.is_empty()).then_some(configured)
        });
    let configured_model = field_read(
        stage.lane.as_ref(),
        stage.lane_index,
        stage.profile,
        &stage.profile_command,
        &stage.defaults,
        "model",
    )
    .0;
    let model = scan
        .model_value
        .clone()
        .filter(|_| scan.has_model)
        .or_else(|| seam.harness_model.clone())
        .or_else(|| crate::spawn_floor::fenced_model(&stage.inputs.argv))
        .or_else(|| Some(configured_model).filter(|m| !m.is_empty()));
    let vendor = scan.explicit_vendor.clone();
    // A resume rides the resumed session's own model, which passed the floor
    // at its own spawn.
    if scan.has_resume && route.is_none() && model.is_none() && vendor.is_none() {
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let rows = crate::route_gather::declared_rows(&cwd);
    let (tiers, reach) = crate::route_gather::load_model_tiers();
    let verdict = crate::spawn_floor::check(&crate::spawn_floor::Ask {
        command: &stage.profile_command,
        floor: &floor,
        route: route.as_deref(),
        model: model.as_deref(),
        vendor: vendor.as_deref(),
        rows: &rows,
        tiers: &tiers,
        reach: &reach,
    });
    if let Some(line) = verdict {
        seam.refuse(line);
    }
}

/// Profile-key resolution: the seed's command names the profile; an unknown
/// `fno:`-namespaced token refuses with the two lines Python printed.
fn resolve_profile(
    inputs: &Inputs,
    scan: &Axes,
) -> Result<(String, String, Option<toml::Table>), Vec<String>> {
    let (known, roster_ok) = known_command_keys(inputs);
    let mut profile_seed = scan.seed.clone();
    if profile_seed.is_none() {
        if let Some(node_command) = &inputs.node_command {
            profile_seed = Some(format!("/{node_command}"));
        }
    }
    let known_ref = if roster_ok {
        Some(known.as_slice())
    } else {
        None
    };
    let command = profile_key(profile_seed.as_deref(), known_ref).ok_or_else(|| {
        let tok = command_token(scan.seed.as_deref()).unwrap_or_default();
        vec![
            format!(
                "fno agent spawn: seed {} names command-shaped token {} but no \
                 shipped footnote command or configured profile answers it",
                crate::spawn_axes::repr(scan.seed.as_deref().unwrap_or("")),
                crate::spawn_axes::repr(&tok)
            ),
            "fno agent spawn: refusing; no worker launched".to_string(),
        ]
    })?;
    let (profile, profile_command) = match profile_table(inputs, &command) {
        Some((table, name)) => (Some(table.clone()), name),
        None => (None, command.clone()),
    };
    Ok((command, profile_command, profile))
}

/// Where a scalar field's value would come from with no lane in play.
fn scalar_rung(
    profile: Option<&toml::Table>,
    profile_command: &str,
    defaults: &toml::Table,
    name: &str,
) -> Option<String> {
    if !cfg_str(profile, name).is_empty() {
        return Some(format!("agents.profiles.{profile_command}"));
    }
    if !cfg_str(Some(defaults), name).is_empty() {
        return Some("agents.defaults".to_string());
    }
    None
}

fn above_defaults(rung: &Option<String>) -> bool {
    rung.as_deref()
        .map(|r| r != "agents.defaults")
        .unwrap_or(false)
}

/// The slot walk, in process: fill the walk's payload, run the resolver,
/// print the chain notes, and apply the terminal rules (refusal exit 2,
/// exhausted queue exit 78 with the payload on stdout, receipts).
fn walk_stage(stage: &mut Stage, seam: &mut Seam) {
    let scan = &stage.scan;
    let lanes_present = stage.profile.is_some_and(|p| {
        p.get("lanes").and_then(toml::Value::as_array).is_some()
            || p.get("by_difficulty")
                .and_then(toml::Value::as_table)
                .is_some_and(|t| !t.is_empty())
    });
    let model_rung = scalar_rung(
        stage.profile,
        &stage.profile_command,
        &stage.defaults,
        "model",
    );
    let route_rung = scalar_rung(
        stage.profile,
        &stage.profile_command,
        &stage.defaults,
        "route",
    );
    let model_occupied = scan.has_model
        || scan.explicit_vendor_present
        || scan.explicit_route
        || above_defaults(&model_rung)
        || above_defaults(&route_rung);
    // Python's arm: the walk consults when lanes are configured, the model
    // axis is free, or strict routing is on. An occupied axis over a
    // lane-less profile stands down loudly: one grid receipt, no walk.
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let enforced = crate::route_gather::policy_for(&cwd)["enforce_inventory"]
        .as_bool()
        .unwrap_or(false);
    // A resume with no model axis typed comes back on the resumed session's
    // own model (resume_pin). A lane walk here would pick a fresh role lane
    // and refuse when that lane's capacity is unmeasured, so it stands down.
    // Strict inventory routing keeps the walk: its policy decides the lane.
    if scan.has_resume && !model_occupied && !enforced {
        return;
    }
    if !(lanes_present || !model_occupied || enforced) {
        if stage.node_id_present {
            seam.applied
                .push(json!(["grid", "grid=model-axis-occupied", "routing"]));
        }
        return;
    }
    let mut grid_node_entry: Option<Value> = None;
    if !model_occupied || enforced {
        grid_node_entry = stage.inputs.node_row.clone();
    }
    // No lanes, no node to grid on, nothing strict: the walk has no
    // question to answer.
    if !(lanes_present || grid_node_entry.is_some() || enforced) {
        return;
    }
    let grid_role = if stage.command == "blueprint" || stage.command == "think" {
        Some("planning".to_string())
    } else {
        None
    };
    let constrain = scan
        .explicit_harness
        .clone()
        .or_else(|| Some(cfg_str(stage.profile, "provider")))
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            (!lanes_present)
                .then(|| launch_defaults::harness(stage))
                .flatten()
        });
    let ask = json!({
        "rung_base": format!("agents.profiles.{}", stage.profile_command),
        "lanes_raw": lanes_payload(stage.profile),
        "profile": crate::route_gather::profile_fields_for(stage.profile),
        "node": grid_node_entry,
        "substrate": scan.explicit_substrate,
        "permission_mode": scan.permission_value,
        "constrain_harness": constrain,
        "explicit_lane": scan.has_harness || scan.explicit_route || scan.explicit_vendor_present,
        "gate_bypassed": false,
        "role": grid_role,
        "protected_role": stage.inputs.facts.get("role_protected"),
        "model_occupied": model_occupied,
        "work_command": stage.command,
        "explicit_model_value": if scan.has_model { scan.model_value.clone() } else { None },
        "explicit_route_value": if scan.explicit_route { scan.route_value.clone() } else { None },
        "explicit_vendor_value": if scan.explicit_vendor_present {
            scan.explicit_vendor.clone()
        } else {
            None
        },
        "capacity_refresh": true,
        "now_epoch": PeakFacts::read(&stage.inputs.facts).now_epoch,
    });
    let filled = crate::route_gather::fill(&ask, &cwd);
    let out = crate::route_slot::resolve_slot_payload(&filled);
    crate::route_slot::journal_routing_refusal(&filled, &out);
    apply_walk_answer(stage, seam, &out);
}

/// The walk answer's receipts and terminals: chain notes print and bill, the
/// refusal terminal rules, the exhausted queue rides stdout with exit 78,
/// and a lane pick feeds `field()` from here on.
fn apply_walk_answer(stage: &mut Stage, seam: &mut Seam, out: &Value) {
    let chain: Vec<String> = out
        .get("chain")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    for line in &chain {
        if line.starts_with("slot skip")
            || line.starts_with("slot note")
            || line.starts_with("slot demote")
        {
            let shown = format!("fno agent spawn: {line}");
            // A peak skip changes which vendor bills, so it always prints.
            if line.contains(crate::route_slot::PEAK_SKIP) {
                seam.note(shown);
            } else {
                seam.detail(shown);
            }
            seam.suppressed.push(json!(["slot", "", "", line]));
        }
    }
    if let Some(refusal) = out.get("refusal_terminal").filter(|r| !r.is_null()) {
        let text = refusal.get("text").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() {
            seam.refuse(format!(
                "fno agent spawn: {text}\nfno agent spawn: refusing; no \
                 worker launched"
            ));
            return;
        }
    }
    if let Some(exhausted) = out.get("exhausted_payload").filter(|e| !e.is_null()) {
        seam.stdout = Some(exhausted.clone());
        seam.exit = Some(78);
        return;
    }
    stage.fingerprint = out
        .get("fingerprint")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let candidate = out.get("candidate").filter(|c| !c.is_null());
    let terminal = chain.last().cloned().unwrap_or_default();
    if let Some(candidate) = candidate {
        if let Some(rung) = candidate.get("lane_rung").and_then(Value::as_str) {
            let lane_name = candidate.get("lane").and_then(Value::as_str).unwrap_or("");
            stage.lane = candidate.get("lane_fields").cloned();
            stage.lane_index = candidate
                .get("lane_index")
                .and_then(Value::as_u64)
                .map(|i| i as usize);
            seam.applied
                .push(json!(["slot", format!("{rung} {lane_name}"), "routing",]));
            stage.slot_candidate = Some(candidate.clone());
            return;
        }
    }
    // A slot=-terminal receipts under the slot arm (the pin override); any
    // other non-empty terminal receipts under the grid arm - the no-lanes
    // grid vocabulary (grid=no-inventory-declared, ...) needs no candidate
    // behind it.
    if terminal.starts_with("slot=") {
        seam.applied.push(json!([
            "slot",
            terminal.trim_start_matches("slot="),
            "routing"
        ]));
    } else if !terminal.is_empty() {
        seam.applied.push(json!(["grid", terminal, "routing"]));
    }
    stage.slot_candidate = candidate.cloned();
}

/// The profile's lanes as the payload carries them (padded vocabulary dump).
fn lanes_payload(profile: Option<&toml::Table>) -> Value {
    let Some(lanes) = profile
        .and_then(|p| p.get("lanes"))
        .and_then(toml::Value::as_array)
    else {
        return Value::Null;
    };
    Value::Array(
        lanes
            .iter()
            .map(crate::route_gather::lane_entry_for)
            .collect(),
    )
}

/// The field() reads: lane > profile > defaults, one per config field.
pub(crate) struct Fields {
    pub route: Field,
    pub account: Field,
    pub pane_group: Field,
}

fn read_fields(stage: &Stage) -> Fields {
    let view = (stage.lane.as_ref(), stage.lane_index, stage.profile);
    let f = |name: &str| {
        field_read(
            view.0,
            view.1,
            view.2,
            &stage.profile_command,
            &stage.defaults,
            name,
        )
    };
    Fields {
        route: f("route"),
        account: f("account"),
        pane_group: f("pane_group"),
    }
}

/// Whether the argv names a team (`--promote`) before the `--argv` boundary
/// or a bare `--` fence (fenced tokens are prompt text) - the same boundary
/// rule Python's `_has_permission_mode` applies.
pub(crate) fn argv_has_team(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .take_while(|t| t.as_str() != "--argv" && t.as_str() != "--")
        .any(|t| t == "--promote" || t.starts_with("--promote="))
}

/// Whether the argv carries `--take-over` (or `--take-over=...`) before the
/// `--argv` boundary or a `--` fence.
fn argv_has_take_over(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .take_while(|t| t.as_str() != "--argv" && t.as_str() != "--")
        .any(|t| t == "--take-over" || t.starts_with("--take-over="))
}

/// Whether the argv carries `--hand-off` before the boundary.
pub(crate) fn argv_has_hand_off(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .take_while(|t| t.as_str() != "--argv" && t.as_str() != "--")
        .any(|t| t == "--hand-off" || t.starts_with("--hand-off="))
}

/// An overlay table (or lane args) can carry the ONLY value this spawn
/// injects, so an empty harness-blind read must not end composition early.
fn overlays_present(stage: &Stage) -> bool {
    let table_has = |t: &toml::Table| {
        t.get("harness")
            .and_then(toml::Value::as_table)
            .is_some_and(|h| !h.is_empty())
    };
    if table_has(&stage.defaults) {
        return true;
    }
    if stage.profile.is_some_and(table_has) {
        return true;
    }
    stage
        .lane
        .as_ref()
        .and_then(|lane| lane.get("args"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
}

/// The early return: no config field resolved, no grid candidate, no
/// receipts, no overlays - any `--model` here was typed, so only the vendor
/// check and the journal run. A lead spawn with no typed flags never takes
/// this door: the lead pin is its untyped answer, so the "any `--model`
/// here was typed" premise does not hold and the walk keeps going.
fn early_return(stage: &Stage, fields: &Fields, seam: &mut Seam) -> bool {
    let any_field = !fields.route.0.is_empty()
        || !fields.account.0.is_empty()
        || !fields.pane_group.0.is_empty();
    let grid_candidate = grid_candidate(stage).is_some();
    let argv = &stage.inputs.argv;
    let lead_pending = !stage.scan.has_model
        && !stage.scan.has_harness
        && (argv_has_team(argv) || argv_has_hand_off(argv));
    if any_field
        || grid_candidate
        || lead_pending
        || !seam.applied.is_empty()
        || overlays_present(stage)
        || launch_defaults::configured(stage)
    {
        return false;
    }
    // Nothing else resolved, so a typed pin is the whole spawn: the floor
    // still judges it, and a refusal journals nothing.
    floor_stage(stage, seam);
    if seam.exit.is_none() {
        journal(stage, seam, "");
    }
    true
}

/// A grid-branch candidate (no lane_rung) is an atomic harness/model/effort
/// TRIPLE; a lane candidate feeds field() instead.
fn grid_candidate(stage: &Stage) -> Option<Value> {
    let candidate = stage.slot_candidate.as_ref()?;
    if candidate.get("lane_rung").is_some() {
        return None;
    }
    Some(candidate.clone())
}

/// The harness the walk's pick names. An inline lane carries it as `provider`
/// in its fields, not on a row.
fn picked_harness(stage: &Stage) -> Option<String> {
    let candidate = stage.slot_candidate.as_ref()?;
    [
        candidate.get("harness"),
        candidate.get("lane_fields").and_then(|f| f.get("provider")),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|h| !h.trim().is_empty())
    .map(str::to_string)
}

/// The resolved-target harness: the explicit spelling, else the walk's pick,
/// else the ambient inference (builtin claude).
fn resolved_harness(stage: &Stage) -> Option<String> {
    stage
        .scan
        .explicit_harness
        .clone()
        .filter(|h| !h.trim().is_empty())
        .or_else(|| picked_harness(stage))
        .or_else(|| launch_defaults::harness(stage))
        .or_else(|| Some(stage.inputs.ambient_harness.clone()))
}

/// A pick is atomic: the worker launches on the harness the pick names. The
/// seam infers the ambient harness for a bare argv, so only a pick that
/// differs from it needs the flag.
fn harness_inject(stage: &Stage, seam: &mut Seam) {
    if stage.scan.has_harness {
        return;
    }
    let Some(harness) = picked_harness(stage) else {
        return;
    };
    if harness == stage.inputs.ambient_harness {
        return;
    }
    seam.inject
        .extend(["--harness".to_string(), harness.clone()]);
    seam.applied.push(json!(["harness", harness, "routing"]));
}

fn fields_of<'a>(stage: &'a Stage<'a>) -> &'a Fields {
    stage.fields()
}

/// The grid triple's injections: the pin's model is already on the argv, so
/// only the harness injects; effort joins when its axis was free; the route
/// rides beside the model; the account is claude-only at the CLI.
fn grid_inject(stage: &mut Stage, seam: &mut Seam) {
    let Some(candidate) = grid_candidate(stage) else {
        return;
    };
    let s = |key: &str| {
        candidate
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let pin_row = s("pin_row");
    let src = if pin_row.is_empty() {
        "difficulty-grid".to_string()
    } else {
        format!("routing.models.{pin_row}")
    };
    let harness = s("harness");
    let model = s("model");
    let mut applied_any = false;
    let route = s("route");
    if !route.is_empty() && !stage.scan.explicit_route {
        seam.inject.extend(["--route".to_string(), route.clone()]);
        seam.applied.push(json!(["route", route, src]));
        applied_any = true;
    }
    let account = s("account");
    if !account.is_empty() && !stage.scan.account_flag_present {
        if harness.as_harness() == Harness::Claude {
            seam.inject
                .extend(["--account".to_string(), account.clone()]);
            seam.applied.push(json!(["account", account, src]));
            stage.grid_account_injected = true;
            applied_any = true;
        } else {
            seam.detail(format!(
                "fno agent spawn: account skipped (claude-only, grid harness {}); {} ignored",
                crate::spawn_axes::repr(&harness),
                crate::spawn_axes::repr(&account),
            ));
        }
    }
    // The spawn's --model flag is retired, the harness's is not: a pick
    // whose route did not apply puts its model on the harness argv, or the
    // harness launches its own default whatever the band picked.
    if route.is_empty() && !stage.scan.explicit_route {
        let launched = resolved_harness(stage).unwrap_or_default();
        applied_any |= pin_harness_model(stage, seam, &harness, &model, &src, &launched);
    }
    // The receipt names a pick that applied, and always an operator pin row.
    if applied_any || !pin_row.is_empty() {
        seam.applied
            .push(json!(["grid", format!("{harness}/{model}"), src]));
    }
}

/// Pin `model` on the harness argv when the pick is for the harness this
/// spawn launches. A model for another harness never rides: its flag value
/// would mean nothing to this CLI.
fn pin_harness_model(
    stage: &Stage,
    seam: &mut Seam,
    harness: &str,
    model: &str,
    src: &str,
    launched: &str,
) -> bool {
    if model.is_empty() || stage.scan.has_model {
        return false;
    }
    if !harness.is_empty() && harness != launched {
        seam.detail(format!(
            "fno agent spawn: model skipped (pick is for harness {}, spawn launches {}); {} ignored",
            crate::spawn_axes::repr(harness),
            crate::spawn_axes::repr(&launched),
            crate::spawn_axes::repr(model),
        ));
        return false;
    }
    seam.harness_model = Some(model.to_string());
    seam.applied.push(json!(["model", model, src]));
    true
}

/// A lane pick (`agents.profiles.<command>.lanes`) with a model and no route
/// pins that model the same way a grid pick does.
fn lane_model_pin(stage: &Stage, seam: &mut Seam) {
    let Some(candidate) = stage.slot_candidate.as_ref() else {
        return;
    };
    if candidate.get("lane_rung").is_none()
        || stage.scan.explicit_route
        || !stage.fields().route.0.is_empty()
    {
        return;
    }
    // An inline lane carries its harness as `provider` in its fields, not
    // on a row; read both so a codex lane's model never pins onto claude.
    let s = |key: &str, field: &str| {
        [
            candidate.get(key),
            candidate.get("lane_fields").and_then(|f| f.get(field)),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .to_string()
    };
    let src = format!("lane {}", s("lane", "lane"));
    let launched = resolved_harness(stage).unwrap_or_default();
    pin_harness_model(
        stage,
        seam,
        &s("harness", "provider"),
        &s("model", "model"),
        &src,
        &launched,
    );
}

/// The team scope a lead argv names: the first `--promote <value>` or
/// `--promote=<value>` before the `--argv` boundary or a `--` fence. None
/// for a `--hand-off` spawn, which names no scope on its argv - the pin
/// then falls back to the calling row's `role_scope` (`Inputs::hand_off_scope`)
/// before it reads only the `default` key, the predecessor and the
/// capability.
fn lead_scope(argv: &[String]) -> Option<String> {
    let head: Vec<&String> = argv
        .iter()
        .skip(1)
        .take_while(|t| t.as_str() != "--argv" && t.as_str() != "--")
        .collect();
    head.iter()
        .position(|t| t.as_str() == "--promote")
        .and_then(|i| head.get(i + 1))
        .filter(|v| v.as_str() != "--argv" && v.as_str() != "--")
        .map(|v| v.to_string())
        .or_else(|| {
            head.iter()
                .find_map(|t| t.strip_prefix("--promote=").map(str::to_string))
        })
}

/// The lead pin (`--promote` / `--hand-off`): a lead spawn always launches
/// on an explicit model and harness resolved in order - the team key
/// (`agents.leads.<scope>`), then the user default (`agents.leads.default`),
/// then the predecessor's registry row, then the launched harness's
/// packaged `lead_model`. The harness walks the same rungs before the model
/// read, so a predecessor model only rides the harness it ran on. Typed
/// flags win the whole stage, and a config pick that already answered (the
/// walk's harness, a grid/lane model pin, a pending route) defers. The
/// receipt's `model_basis` names the tier that chose the model.
fn lead_pin_stage(stage: &Stage, seam: &mut Seam) {
    let argv = &stage.inputs.argv;
    if !(argv_has_team(argv) || argv_has_hand_off(argv)) {
        return;
    }
    if stage.scan.has_model || stage.scan.has_harness {
        return;
    }
    if picked_harness(stage).is_some()
        || seam.harness_model.is_some()
        || !stage.fields().route.0.is_empty()
    {
        return;
    }
    // A `--promote` argv names its scope; a `--hand-off` argv inherits the
    // calling row's `role_scope` from the admission payload.
    let scope = lead_scope(argv)
        .or_else(|| stage.inputs.hand_off_scope.clone())
        .unwrap_or_default();
    let row_at = |key: &str| stage.inputs.leads.get(key).and_then(toml::Value::as_table);
    let field = |table: &toml::Table, key: &str| {
        table
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let team = row_at(&scope);
    let default = row_at("default");
    // The harness rung: team, then default, then the predecessor's harness.
    // When none answers, the ambient harness stands (the walk declined).
    let harness_pick = [
        team.map(|t| (field(t, "harness"), format!("agents.leads.{scope}"))),
        default.map(|t| (field(t, "harness"), "agents.leads.default".to_string())),
        stage
            .inputs
            .predecessor_harness
            .clone()
            .map(|h| (h, "predecessor".to_string())),
    ]
    .into_iter()
    .flatten()
    .find(|(harness, _)| !harness.is_empty());
    let mut launched = resolved_harness(stage).unwrap_or_default();
    if let Some((harness, src)) = harness_pick {
        seam.harness_settled = true;
        if harness != stage.inputs.ambient_harness {
            seam.inject
                .extend(["--harness".to_string(), harness.clone()]);
            seam.applied.push(json!(["harness", harness, src]));
        }
        launched = harness;
    }
    // The model rung: team, then default, then the predecessor's model -
    // which only rides the harness it ran on - then the launched harness's
    // own packaged answer (D1888: a working global default, never
    // lane-default). A config tier rides as-is: the user's own table, not
    // fno's roster.
    let model_pick = [
        team.map(|t| (field(t, "model"), format!("agents.leads.{scope}"))),
        default.map(|t| (field(t, "model"), "agents.leads.default".to_string())),
        stage
            .inputs
            .predecessor_model
            .clone()
            .filter(|m| !m.is_empty())
            .filter(|_| stage.inputs.predecessor_harness.as_deref() == Some(launched.as_str()))
            .map(|m| (m, "predecessor".to_string())),
        crate::harness_capabilities::HarnessContract::packaged()
            .ok()
            .and_then(|contract| contract.capabilities(&launched).ok().cloned())
            .and_then(|caps| caps.lead_model)
            .map(|m| (m, format!("capabilities {launched}"))),
    ]
    .into_iter()
    .flatten()
    .find(|(model, _)| !model.is_empty());
    if let Some((model, src)) = model_pick {
        if pin_harness_model(stage, seam, &launched, &model, &src, &launched) {
            seam.model_basis = Some(src);
        }
    }
}

/// The billing axes (route/account/model, ruling 4) through the one Rust
/// owner, in process; the model-target pre-read runs here first.
fn billing_axes(stage: &mut Stage, seam: &mut Seam) {
    // Python's prov here is resolved_harness(): the grid's seeded pick, the
    // config field rung, then ambient - the cached chain, never the ambient
    // default directly. Resolved before `fields` borrows the stage immutably.
    let prov = resolved_harness(stage).unwrap_or_default();
    let fields = stage.fields();
    if fields.route.0.is_empty() && fields.account.0.is_empty() {
        return;
    }
    let ask = json!({
        "route": {"value": fields.route.0.clone(), "rung": fields.route.1.clone().unwrap_or_default()},
        "account": {"value": fields.account.0.clone(), "rung": fields.account.1.clone().unwrap_or_default()},
        "explicit_route": stage.scan.explicit_route,
        "grid_candidate_present": grid_candidate(stage).is_some(),
        "slot_chain": stage.slot_chain,
        "grid_account_injected": stage.grid_account_injected,
        "account_flag_present": stage.scan.account_flag_present,
        "prov": if !stage.fields().account.0.is_empty() {
            json!(prov)
        } else {
            json!("")
        },
    });
    let answer = crate::spawn_axes::decide(&ask);
    for line in answer
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        seam.axes_message(line.as_str().unwrap_or_default().to_string());
    }
    for pair in answer
        .get("inject")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(pair) = pair.as_array() {
            for token in pair {
                seam.inject
                    .push(token.as_str().unwrap_or_default().to_string());
            }
        }
    }
    if let Some(applied) = answer.get("applied").and_then(Value::as_array) {
        seam.applied.extend(applied.iter().cloned());
    }
    if let Some(suppressed) = answer.get("suppressed").and_then(Value::as_array) {
        seam.suppressed.extend(suppressed.iter().cloned());
    }
}

/// The pane group and the harness bundle: the command's placement judgment,
/// then the axes answer that lands the bundle behind the `--` fence at the
/// argv TAIL (a boundary the caller already typed displaces it).
fn pane_bundle_stage(stage: &mut Stage, seam: &mut Seam) {
    let pane_group = fields_of(stage).pane_group.clone();
    let bundle = stage
        .overlay_answer
        .as_ref()
        .and_then(|a| a.get("bundle"))
        .cloned()
        .filter(|b| b.is_object());
    if pane_group.0.is_empty() && bundle.is_none() {
        return;
    }
    let pg_rung = format!(
        "{}.pane_group",
        fields_of(stage).pane_group.1.clone().unwrap_or_default()
    );
    let mut pg_answer: Option<Value> = None;
    let mut pg_unavailable = String::new();
    if !pane_group.0.is_empty() && !stage.scan.tab_flag_present {
        let ask = json!({
            "kind": "pane-group",
            "group": pane_group.0,
            "rung": pg_rung,
            "eff_substrate": "pane",
            "argv_tail": stage.spawn_token_tail(),
        });
        match crate::spawn_overlay::resolve(ask) {
            Ok(answer) => pg_answer = Some(answer),
            Err(exc) => pg_unavailable = exc,
        }
    }
    let ask = json!({
        "pane_group": {"value": pane_group.0, "rung": fields_of(stage).pane_group.1.clone().unwrap_or_default()},
        "tab_flag_present": stage.scan.tab_flag_present,
        "pane_group_pg_rung": pg_rung,
        "pane_group_unavailable": pg_unavailable,
        "pane_group_answer": pg_answer,
        "bundle": bundle,
        "positional_present": stage.scan.positional_present,
    });
    let answer = crate::spawn_axes::decide(&ask);
    apply_axes_answer(seam, &answer);
    for pair in answer
        .get("bundle_inject")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(pair) = pair.as_array() {
            for token in pair {
                seam.bundle
                    .push(token.as_str().unwrap_or_default().to_string());
            }
        }
    }
}

/// The axes answer's mechanical application, shared by all three calls.
fn apply_axes_answer(seam: &mut Seam, answer: &Value) {
    for line in answer
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        seam.axes_message(line.as_str().unwrap_or_default().to_string());
    }
    for pair in answer
        .get("inject")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(pair) = pair.as_array() {
            for token in pair {
                seam.inject
                    .push(token.as_str().unwrap_or_default().to_string());
            }
        }
    }
    if let Some(applied) = answer.get("applied").and_then(Value::as_array) {
        seam.applied.extend(applied.iter().cloned());
    }
    if let Some(suppressed) = answer.get("suppressed").and_then(Value::as_array) {
        seam.suppressed.extend(suppressed.iter().cloned());
    }
}

/// Assembly: the applied line, the head inject, the bundle tail, the vendor
/// check over the FINAL argv, and the journal row.
fn assemble(stage: &mut Stage, seam: &mut Seam) {
    if !seam.applied.is_empty() && stage.inputs.verbose {
        let parts: Vec<String> = seam
            .applied
            .iter()
            .filter_map(|entry| {
                let entry = entry.as_array()?;
                let axis = entry.first()?.as_str()?;
                let value = entry.get(1)?.as_str()?;
                let source = entry.get(2)?.as_str()?;
                Some(format!("{axis}={value} ({source})"))
            })
            .collect();
        seam.note(format!("fno agent spawn: applied {}", parts.join(", ")));
    }
    let mut argv = seam.argv.clone().unwrap_or_default();
    if !seam.inject.is_empty() {
        let mut next = vec![argv.first().cloned().unwrap_or_else(|| "spawn".to_string())];
        next.extend(seam.inject.iter().cloned());
        next.extend(argv.into_iter().skip(1));
        argv = next;
        seam.injected = true;
    }
    if let Some(model) = seam.harness_model.take() {
        if !fence_model(&argv, &mut seam.bundle, model, &mut seam.stderr) {
            // The pin's `--model` never landed (an `--argv` payload or a
            // typed fence), so the receipt must not name a tier.
            seam.model_basis = None;
        }
    }
    if !seam.bundle.is_empty() {
        // typer fills MESSAGE first, so a spawn with no prompt keeps the
        // slot with an explicit empty, or the first fenced token becomes it.
        if !stage.scan.positional_present && seam.bundle.first().is_some_and(|t| t == "--") {
            argv.push(String::new());
        }
        argv.extend(seam.bundle.iter().cloned());
        seam.injected = true;
    }
    seam.argv = Some(argv);
    journal(stage, seam, &stage.fingerprint);
}

/// Add `--model <model>` to the harness tokens. The typed passthrough wins:
/// a fenced `--model`/`-m` keeps the operator's value. An `--argv` payload is
/// a whole harness command, so nothing joins it.
fn fence_model(
    argv: &[String],
    bundle: &mut Vec<String>,
    model: String,
    stderr: &mut Vec<String>,
) -> bool {
    if argv.iter().any(|t| t == "--argv") {
        stderr.push(format!(
            "fno agent spawn: model skipped (argv already carries an --argv payload); {model} ignored"
        ));
        return false;
    }
    let typed = argv.iter().position(|t| t == "--").map(|i| &argv[i + 1..]);
    let typed_model = typed.is_some_and(|tail| {
        tail.iter()
            .any(|t| t == "--model" || t == "-m" || t.starts_with("--model="))
    });
    if typed_model {
        return false;
    }
    if typed.is_none() && bundle.is_empty() {
        bundle.push("--".to_string());
    }
    bundle.extend(["--model".to_string(), model]);
    true
}

/// The spawn_defaults_applied receipt, through the journal op (the WRITE
/// belongs to the command; the caller passes the resolved path). Never fails
/// the spawn.
fn journal(stage: &Stage, seam: &Seam, fingerprint: &str) {
    let path = match non_empty_env("FNO_EVENTS_PATH") {
        Some(path) => std::path::PathBuf::from(path),
        None => match crate::agents_config::state_dir(std::path::Path::new(".")) {
            Some(dir) => dir.join("events.jsonl"),
            None => return,
        },
    };
    // The retired axes (provider/model/effort/substrate/permission) left
    // the receipt: the lane owns those choices and no flag can carry them.
    let axes = [
        ("route", stage.fields().route.clone()),
        ("account", stage.fields().account.clone()),
        ("pane_group", stage.fields().pane_group.clone()),
    ];
    let mut resolved = Map::new();
    for (axis, field) in axes {
        resolved.insert(axis.to_string(), json!({"value": field.0, "rung": field.1}));
    }
    let ask = json!({
        "op": "journal",
        "path": path,
        "event": {
            "name": stage.scan.name,
            "verb": stage.profile_command,
            // A preview, not the text: the receipt's readers key on name and
            // fingerprint, and one full seed once made a 500 KB row.
            "seed": stage.scan.seed.as_deref().map(|s| s.chars().take(200).collect::<String>()),
            "fingerprint": fingerprint,
            "resolved": resolved,
            "applied": seam.applied
                .iter()
                .map(|e| e.as_array().cloned().unwrap_or_default())
                .collect::<Vec<_>>(),
            "suppressed": seam.suppressed
                .iter()
                .map(|e| e.as_array().cloned().unwrap_or_default())
                .collect::<Vec<_>>(),
        },
    });
    let _ = crate::route_slot::run_route_slot_journal(&ask);
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// One scalar of a spawn-defaults block. The payload still names the lane
/// word `substrate`, while config spells it `as`: `as` wins, and a YAML file
/// that keeps the pre-rename `substrate` key still answers.
fn overlay_field(table: &toml::Table, key: &str) -> String {
    if key != "substrate" {
        return cfg_str(Some(table), key);
    }
    let lane = cfg_str(Some(table), "as");
    if lane.is_empty() {
        cfg_str(Some(table), "substrate")
    } else {
        lane
    }
}

/// One spawn-defaults block as the overlay command's JSON view (Python
/// `_overlay_payload`): the typed dump carries every scalar plus the harness
/// table.
fn overlay_payload(table: &toml::Table) -> Value {
    let mut out = Map::new();
    for key in [
        "provider",
        "model",
        "effort",
        "substrate",
        "permission_mode",
        "route",
        "account",
        "pane_group",
    ] {
        out.insert(key.to_string(), json!(overlay_field(table, key)));
    }
    if let Some(harness) = table.get("harness").and_then(toml::Value::as_table) {
        let mut blocks = Map::new();
        for (name, block) in harness {
            if let Some(b) = block.as_table() {
                let mut view = Map::new();
                // Python sent harness blocks verbatim (`dict(block)`), so
                // only PRESENT keys ride: an empty placeholder here would
                // read as a declared lane field and the overlay guard
                // refuses its own synthetic key.
                for key in [
                    "provider",
                    "model",
                    "effort",
                    "substrate",
                    "permission_mode",
                    "route",
                    "account",
                    "pane_group",
                ] {
                    let value = overlay_field(b, key);
                    if !value.is_empty() {
                        view.insert(key.to_string(), json!(value));
                    }
                }
                if let Some(args) = b.get("args").and_then(toml::Value::as_array) {
                    view.insert(
                        "args".to_string(),
                        Value::Array(
                            args.iter()
                                .map(|a| json!(a.as_str().unwrap_or_default()))
                                .collect(),
                        ),
                    );
                }
                blocks.insert(name.clone(), Value::Object(view));
            }
        }
        out.insert("harness".to_string(), Value::Object(blocks));
    }
    Value::Object(out)
}

/// The harness-keyed rungs: one round trip answers effort/substrate/
/// permission plus the ONE bundle and refuses a bad overlay. Gated on an
/// overlay table (or lane args) being present, so an overlay-free spawn
/// never runs it and the harness-blind field() reads answer exactly.
fn overlay_stage(stage: &mut Stage, seam: &mut Seam) {
    if !overlays_present(stage) {
        return;
    }
    let lane_args = stage
        .lane
        .as_ref()
        .and_then(|lane| lane.get("args"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|a: &Vec<String>| !a.is_empty());
    let harness = resolved_harness(stage).unwrap_or_default();
    let ask = json!({
        "kind": "overlay",
        "verb": stage.profile_command,
        "harness": harness,
        "defaults": overlay_payload(&stage.defaults),
        "profile": stage.profile.map(overlay_payload),
        "lane": lane_args.as_ref().map(|args| json!({ "args": args })),
        "lane_index": stage.lane_index,
        "argv_tail": stage.argv_tail(),
    });
    match crate::spawn_overlay::resolve(ask) {
        Ok(answer) => {
            if let Some(refusal) = answer.get("refusal").and_then(Value::as_str) {
                if !refusal.is_empty() {
                    seam.refuse(refusal.to_string());
                    return;
                }
            }
            stage.overlay_answer = Some(answer);
        }
        Err(exc) => {
            seam.detail(format!(
                "fno agent spawn: harness-keyed defaults skipped ({exc})"
            ));
        }
    }
}

/// Fill a lane's launch template with the spawn's values - the one renderer
/// behind `spawn --print` and the exec path. A hole token takes its value;
/// an optional hole whose value is empty drops itself and the flag before
/// it, so a lane with no route, model or effort still renders a legal argv.
/// The payload positional is the one hole that may begin with a dash, so the
/// fill fences it with `--` exactly when the value needs it: claude's parser
/// would otherwise read a leading-flag seed as its own flag.
pub fn fill_launch(
    template: &crate::harness_capabilities::LaunchTemplate,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for token in &template.argv {
        let Some(hole) = token
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        else {
            out.push(token.clone());
            continue;
        };
        let value = values.get(hole).map(String::as_str).unwrap_or("");
        if value.is_empty() {
            if !template.optional.iter().any(|name| name == hole) {
                return Err(format!(
                    "no value for hole {{{hole}}}; supply it or declare it optional"
                ));
            }
            if out.last().is_some_and(|flag| flag.starts_with('-')) {
                out.pop();
            }
            continue;
        }
        if hole == "payload" && value.starts_with('-') {
            out.push("--".to_string());
        }
        out.push(value.to_string());
    }
    Ok(out)
}

/// Resolve one lane's launch template: a routing row's own `launch` list
/// (with its optional sibling) over the harness's packaged default, with the
/// default's optional set filtered to the holes the override still carries.
/// Refuses a harness with neither - absence is the declared
/// not-yet-templated state, never another harness's line. The row pieces
/// arrive as raw JSON from the ask; non-string tokens refuse.
pub fn resolve_template(
    harness: &str,
    row_launch: Option<&Value>,
    row_optional: Option<&Value>,
) -> Result<crate::harness_capabilities::LaunchTemplate, String> {
    let parse_list = |value: &Value, what: &str| -> Result<Vec<String>, String> {
        let items = value.as_array().ok_or(format!(
            "spawn-overlay: {what} must be an argv list of strings"
        ))?;
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("spawn-overlay: {what} must be an argv list of strings"))
            })
            .collect()
    };
    let default_launch = crate::harness_capabilities::HarnessContract::packaged()
        .map_err(|error| error.to_string())?
        .capabilities(harness)
        .map_err(|error| error.to_string())?
        .launch
        .clone();
    let (argv, optional) = match (row_launch, default_launch) {
        (Some(raw), default) => {
            let argv = parse_list(raw, "launch")?;
            let optional = match row_optional {
                Some(extra) => parse_list(extra, "launch_optional")?,
                None => match default {
                    Some(template) => template
                        .optional
                        .into_iter()
                        .filter(|hole| argv.iter().any(|token| token == &format!("{{{hole}}}")))
                        .collect(),
                    None => Vec::new(),
                },
            };
            (argv, optional)
        }
        (None, Some(default)) => (default.argv, default.optional),
        (None, None) => {
            return Err(format!(
                "harness {harness} declares no native launch template"
            ))
        }
    };
    let template = crate::harness_capabilities::LaunchTemplate { argv, optional };
    template
        .validate(harness)
        .map_err(|error| error.to_string())?;
    Ok(template)
}

/// The ask's hole values: every closed-vocabulary hole present in the
/// payload, empty when absent. The payload key IS the hole name, so the
/// ask's `payload` field fills the `{payload}` hole unchanged.
pub fn fill_values(payload: &Value) -> std::collections::BTreeMap<String, String> {
    let mut values = std::collections::BTreeMap::new();
    for hole in crate::harness_capabilities::LAUNCH_HOLES {
        let value = payload.get(hole).and_then(Value::as_str).unwrap_or("");
        values.insert(hole.to_string(), value.to_string());
    }
    values
}

#[cfg(test)]
#[path = "spawn_compose_tests.rs"]
mod tests;
