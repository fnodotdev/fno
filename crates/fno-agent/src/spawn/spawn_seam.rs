//! The spawn seam, in process. Every `spawn` argv passes here before the
//! client parses it: [`crate::spawn_admission::admit`] (the seed refusals, the
//! node seed rewrite, normalization, the compose and the account pick), then
//! the duties the Python front door ran around it before it exec'd this
//! client: the codex git-grant refusal, the loop gate, the worker
//! writable-dir export, the codex sandbox probe, the codex GitHub-login check,
//! the worktree-policy pin and the ambient identity scrub. A non-spawn argv
//! passes through untouched.

use crate::harness::{AsHarness, Harness};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::codex_posture::{resolve_thread_posture, typed_posture, CodexPosture};
use crate::spawn_admission::{
    flag_value, has_explicit_substrate, has_flag, positional_indices, seed_of, HARNESS_FLAGS,
};

/// The env carrier the worker argv builders read the write grants from.
pub const WORKER_ADD_DIRS_ENV: &str = "FNO_WORKER_ADD_DIRS";
/// Set on a sealed eval worker's spawn, so it carries no state grant.
pub const EVALS_SEALED_ENV: &str = "FNO_EVALS_SEALED";

/// The spawn gate's exit for a sandbox that blocks a tool the worker needs.
pub const EXIT_SANDBOX_UNREACHABLE: i32 = 85;

#[derive(Debug)]
pub struct SpawnTiming {
    entered: Instant,
    seam_ms: u64,
    gate_ms: u64,
    guard_ms: u64,
    queued_ms: u64,
    /// The basis string the compose answered for this spawn's model pin, if
    /// it pinned one. The lane receipt and the registry row read it.
    model_basis: Option<String>,
}

impl SpawnTiming {
    pub fn for_spawn(args: &[String]) -> Option<Self> {
        (args.first().map(String::as_str) == Some("spawn")).then(|| Self {
            entered: Instant::now(),
            seam_ms: 0,
            gate_ms: 0,
            guard_ms: 0,
            queued_ms: 0,
            model_basis: None,
        })
    }

    pub fn record_seam(&mut self) {
        self.seam_ms = duration_ms(self.entered.elapsed());
    }

    pub fn record_gate(&mut self, gate: Duration, queued: Duration) {
        self.gate_ms = self.gate_ms.saturating_add(duration_ms(gate));
        self.queued_ms = self.queued_ms.saturating_add(duration_ms(queued));
    }

    pub fn record_guard(&mut self, guard: Duration) {
        self.guard_ms = self.guard_ms.saturating_add(duration_ms(guard));
    }

    /// The basis string the compose answered for this spawn's model pin, if
    /// it pinned one. The caller carries it to the lane's receipt and row
    /// write.
    pub fn record_model_basis(&mut self, basis: Option<String>) {
        self.model_basis = basis;
    }

    pub fn model_basis(&self) -> Option<&str> {
        self.model_basis.as_deref()
    }

    pub fn client_stage_ms(&self) -> serde_json::Value {
        serde_json::json!({
            "seam": self.seam_ms,
            "gate": self.gate_ms,
            "guard": self.guard_ms,
            "queued": self.queued_ms,
        })
    }
}

fn duration_ms(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

/// The seam's answer for one spawn argv: the argv to parse, and the basis
/// string the compose answered for the model pin it applied, if any. A
/// non-spawn argv carries no basis.
pub struct SpawnAdmitted {
    pub argv: Vec<String>,
    pub model_basis: Option<String>,
}

/// Admit one argv. `Ok` is the admitted spawn (the argv to parse plus the
/// model-pin basis the compose answered); `Err` is the exit code of a
/// refusal whose lines are already printed.
pub fn admit_spawn(args: Vec<String>) -> Result<SpawnAdmitted, i32> {
    if args.first().map(String::as_str) != Some("spawn") {
        return Ok(SpawnAdmitted {
            argv: args,
            model_basis: None,
        });
    }
    // The positional boundary reads the CALLER's raw spelling, at the seam's
    // front, before any rewrite: resolve_prompt_file splices --message=<text>
    // and normalize injects --name and reorders the tail, so a later check
    // would judge a line the caller never typed. Refusals quote the caller's
    // own tokens; the fenced form the rewrite returns flows through the
    // prompt-file resolve, normalize and the parse unchanged.
    let Some(tail) = args.get(1..) else {
        // ["spawn"] alone: nothing to rewrite.
        return Ok(SpawnAdmitted {
            argv: args,
            model_basis: None,
        });
    };
    // The + spelling folds before the boundary reads the line, so the
    // boundary, the parse and the daemon vocabulary answer one grammar
    // (the composer converts a picked +word to --word the same way).
    let folded = crate::spawn_bare::plus_fold(tail);
    let args = match crate::spawn_bare::boundary_rewrite(&folded) {
        crate::spawn_bare::Boundary::Fence(rewritten) => {
            let mut out = Vec::with_capacity(rewritten.len() + 1);
            out.extend(args.first().cloned());
            out.extend(rewritten);
            out
        }
        crate::spawn_bare::Boundary::Keep => {
            let mut out = Vec::with_capacity(folded.len() + 1);
            out.extend(args.first().cloned());
            out.extend(folded);
            out
        }
        crate::spawn_bare::Boundary::Refuse(line) => {
            eprintln!("fno agent spawn: {line}");
            return Err(2);
        }
    };
    let args = crate::spawn::runbook::resolve_prompts(args).map_err(|(reason, code)| {
        eprintln!("{reason}");
        code
    })?;
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    refuse_codex_without_git_grant(&args, &here)?;

    let home = crate::paths::AgentsHome::from_env();
    let entries: Vec<crate::state::RegistryEntry> =
        crate::state::load_registry(&home.registry_json())
            .map(|r| r.entries)
            .unwrap_or_default();
    let mut names: HashSet<String> = entries.iter().map(|e| e.name.clone()).collect();
    names.extend(handover_worker_names(None));
    let mut args = args;
    if let Some(line) = resume_route_pin(&mut args, &entries) {
        eprintln!("{line}");
        return Err(2);
    }
    let typed = flag_value(&args[1..], &["--name"]).is_some();
    // `--print` launches nothing, so it reserves nothing.
    let print = has_flag(&args[1..], "", &["--print"]);
    let admitted = admit_and_reserve(&args, &here, &mut names, &home, print, typed)?;
    for line in &admitted.stderr {
        eprintln!("{line}");
    }
    if let Some(stdout) = &admitted.stdout {
        println!("{}", crate::research::pyfmt::json_dumps(stdout));
    }
    if let Some(code) = admitted.exit {
        return Err(code);
    }
    emit_model_events(&home, &admitted.events);
    let argv = admitted.argv;
    let model_basis = admitted.model_basis;
    if let Some(refusal) = gate_seed(&argv)
        .and_then(|seed| crate::capability_leaves::loop_refusal(&spawn_harness(&argv), &seed, None))
    {
        eprintln!("{refusal}");
        return Err(2);
    }

    refuse_codex_without_github_login(&argv)?;
    let argv = home_codex_target(argv, &here, print)?;
    let cwd = spawn_cwd(&argv, &here);
    export_worker_dirs(&cwd);
    note_codex_limits(&argv, &cwd);
    refuse_codex_unreachable_tools(&argv, &cwd)?;
    pin_worktree_policy(&argv, &here);
    // The harness inference reads the live environment, which loses the markers
    // below, so the inferred harness rides the argv first.
    let mut argv = argv;
    if flag_value(&argv[1..], HARNESS_FLAGS).is_none() {
        let harness = spawn_harness(&argv);
        argv.splice(1..1, ["--harness".to_string(), harness]);
    }
    // The person mark is this caller's alone too: no child may inherit it.
    let mut names = crate::pane_spawn::env_wrap::AMBIENT_IDENTITY_ENV.to_vec();
    names.push(crate::spawn::peak::PERSON_ENV);
    crate::claims::take_caller_identity(&names);
    Ok(SpawnAdmitted { argv, model_basis })
}

/// Admit, then reserve the spawn's name. A minted name another spawn holds
/// mints the next suffix; the mint gives up past `-5`, and that refusal ends
/// the spawn with code 2.
fn admit_and_reserve(
    args: &[String],
    here: &Path,
    names: &mut HashSet<String>,
    home: &crate::paths::AgentsHome,
    print: bool,
    typed: bool,
) -> Result<crate::spawn_admission::Admission, i32> {
    loop {
        let admitted = crate::spawn_admission::admit(args, here, names, home);
        let Some(name) = reservable_name(&admitted, print) else {
            return Ok(admitted);
        };
        match reserve_name(&name, None) {
            Ok(()) => return Ok(admitted),
            Err(_) if !typed && names.insert(name.clone()) => continue,
            Err(holder) => {
                eprintln!(
                    "fno agent spawn: the name {name} is reserved by {holder}, a spawn still \
                     inside its launch window; pass another --name or wait for that spawn"
                );
                return Err(2);
            }
        }
    }
}

/// The compose's model_vendor_mismatch events replay verbatim to the
/// session's events file.
fn emit_model_events(home: &crate::paths::AgentsHome, events: &[serde_json::Value]) {
    for event in events {
        let fields: Vec<(&str, serde_json::Value)> = event
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        crate::claude_ask::emit_event(&home.events_jsonl(), "model_vendor_mismatch", &fields);
    }
}

/// The name an admitted spawn must reserve. A refusal carries an empty argv,
/// so it reserves nothing and its reason prints.
fn reservable_name(admitted: &crate::spawn_admission::Admission, print: bool) -> Option<String> {
    if admitted.exit.is_some() || print {
        return None;
    }
    flag_value(admitted.argv.get(1..).unwrap_or(&[]), &["--name"]).filter(|n| !n.is_empty())
}

/// The resume ask's route pin: a spawn whose argv resumes a session
/// launches the transcript's own harness and model, never a profile lane's
/// pick. The row answers by `--name`/first positional, then by the resumed
/// session id, the same order `revival-check` reads. No row (a fresh
/// transcript resume) leaves the spawn untouched. The axes the caller left
/// free take the row's values, so the slot walk sees them occupied and stands
/// down; a harness that contradicts the row refuses with the corrected
/// command. `--route`/`-m` the caller named are decisions and stay.
fn resume_route_pin(
    args: &mut Vec<String>,
    entries: &[crate::state::RegistryEntry],
) -> Option<String> {
    let tail = || args.get(1..).unwrap_or(&[]);
    let resume_id = flag_value(tail(), &["--resume", "-r"]).filter(|v| !v.trim().is_empty())?;
    let name = flag_value(tail(), &["--name"])
        .filter(|v| !v.trim().is_empty())
        .or_else(|| seed_of(tail()));
    let row = name
        .as_deref()
        .and_then(|n| entries.iter().find(|e| e.name == n))
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.harness_session_id.as_deref() == Some(resume_id.as_str()))
        })?;
    let row_harness = row
        .harness
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let given_harness = flag_value(tail(), HARNESS_FLAGS).map(|v| v.trim().to_string());
    // The pin occupies only axes the caller left free: `--route`/`-m` already
    // on the argv are decisions, and the model pin is what a profile lane
    // would otherwise resolve.
    let model_free = flag_value(tail(), &["--model", "-m"]).is_none();
    let route_free = flag_value(tail(), &["--route"]).is_none();
    let row_model = row
        .requested_model
        .as_deref()
        .filter(|m| !m.is_empty())
        .or_else(|| row.model.as_deref().filter(|m| !m.is_empty()));
    // One shared route-or-model resolution feeds the injection and the
    // refusal's corrected command: a declared lane serving this model on this
    // harness carries the account and route too, so the pin rides
    // `--route <lane>`; the lane gate refuses a bare `-m` for exactly that
    // reason.
    let axis_pin: Option<(String, String)> = if model_free && route_free {
        match row_model {
            Some(m) => crate::route_gather::lanes_serving(row_harness, m, &cwd)
                .into_iter()
                .next()
                .map(|lane| ("--route".to_string(), lane))
                .or_else(|| Some(("-m".to_string(), m.to_string()))),
            None => None,
        }
    } else {
        None
    };

    if let Some(given) = given_harness.as_deref() {
        if given != row_harness {
            return Some(resume_route_refusal(row, &resume_id, given, &axis_pin));
        }
    }
    // Mutation last: `tail` borrows `args`, and every read is done.
    if given_harness.is_none() {
        args.insert(1, "--harness".to_string());
        args.insert(2, row_harness.to_string());
    }
    if let Some((flag, value)) = axis_pin {
        args.insert(1, flag);
        args.insert(2, value);
    }
    None
}

/// The refusal for a resume spawn whose harness contradicts the row. It
/// carries the working command, not a principle: the paste-back launches the
/// transcript on its own axes.
fn resume_route_refusal(
    row: &crate::state::RegistryEntry,
    resume_id: &str,
    given: &str,
    axis_pin: &Option<(String, String)>,
) -> String {
    let quote = crate::client_commands::shlex_quote;
    let row_harness = row.harness.as_deref().unwrap_or_default();
    let route_or_model = axis_pin
        .as_ref()
        .map(|(flag, value)| format!("{flag} {}", quote(value)))
        .unwrap_or_default();
    let cwd_flag = if row.cwd.is_empty() {
        String::new()
    } else {
        format!("--cwd {}", quote(&row.cwd))
    };
    format!(
        "fno agent spawn: --resume {} resumes a {} transcript; -H {} would launch it on the \
         wrong harness. The corrected form: fno agent spawn --name {} --resume={} {} -H {} {} \
         --substrate thread",
        quote(resume_id),
        quote(row_harness),
        quote(given),
        quote(&row.name),
        quote(resume_id),
        cwd_flag,
        quote(row_harness),
        route_or_model,
    )
}

/// Worker names that a live `spawn-handover:<name>` window claim holds on a
/// node. The name reservation below dies with its client and the registry row
/// lands seconds later, so a second spawn in that gap reads the name free and
/// writes the same holder on its own node. The window claim outlives both.
pub(crate) fn handover_worker_names(root: Option<&Path>) -> HashSet<String> {
    crate::claims::list(Some("node:"), root, false)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            r.holder
                .strip_prefix(crate::spawn_guard::HANDOVER_HOLDER_PREFIX)
        })
        .map(str::to_string)
        .collect()
}

/// Reserve a worker name while this spawn client runs. The registry holds no
/// row until the child boots (p50 8 s), so two concurrent spawns of one seed
/// both read a name free; a claim decides the race. The claim names this
/// process's pid and takes no TTL, so it reads stale the moment the client
/// exits and needs no release. The key is not `name:`, which marks a lead's
/// drawn person name used forever. A broken claims store fails open to the
/// registry read. `Err` names the holder.
pub(crate) fn reserve_name(name: &str, root: Option<&Path>) -> Result<(), String> {
    let key = format!("spawn-name:{}", name.to_ascii_lowercase());
    let holder = format!(
        "{}{}",
        crate::spawn_guard::SPAWN_CLI_HOLDER_PREFIX,
        std::process::id()
    );
    let opts = crate::claims::AcquireOpts {
        reason: Some(format!("spawn launch window for worker {name}")),
        root: root.map(Path::to_path_buf),
        ..Default::default()
    };
    match crate::claims::acquire(&key, &holder, opts) {
        crate::claims::AcquireOutcome::HeldByOther { holder, .. } => Err(holder),
        crate::claims::AcquireOutcome::Error(e) => {
            eprintln!("spawn note: {key} could not be reserved ({e}); the registry read decides");
            Ok(())
        }
        crate::claims::AcquireOutcome::Acquired(_) => Ok(()),
    }
}

/// The spawn's effective working directory: `--cwd`/`-c`, else the caller's.
pub(crate) fn spawn_cwd(args: &[String], here: &Path) -> PathBuf {
    flag_value(&args[1..], &["--cwd", "-c"])
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| here.to_path_buf())
}

/// The seed the loop gate judges: the inline message, else the contents of a
/// `--prompt-file` path. `-` (stdin) is left for the parse to read once.
fn gate_seed(args: &[String]) -> Option<String> {
    seed_of(&args[1..]).or_else(|| {
        flag_value(&args[1..], &["--prompt-file"])
            .filter(|p| !p.is_empty() && p != "-")
            .and_then(|p| std::fs::read_to_string(p).ok())
    })
}

/// The harness a spawn dispatches to: the flag, else the ambient harness,
/// else claude.
fn spawn_harness(args: &[String]) -> String {
    flag_value(&args[1..], HARNESS_FLAGS)
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty())
        .or_else(|| crate::claims::resolve_harness().map(|h| h.to_lowercase()))
        .unwrap_or_else(|| "claude".to_string())
}

/// A codex spawn whose payload is a code workflow: a `--node` dispatch, or a
/// token whose first word names a fno command. The scan reads every token,
/// the fenced seed included.
fn is_codex_code_payload(args: &[String]) -> bool {
    let tail = &args[1..];
    if flag_value(tail, &["--node"]).is_some_and(|n| !n.is_empty()) {
        return true;
    }
    let mut i = 0;
    while i < tail.len() {
        let mut token = tail[i].as_str();
        if token == "--message" && i + 1 < tail.len() {
            token = tail[i + 1].as_str();
        } else if let Some(v) = token.strip_prefix("--message=") {
            token = v;
        }
        if token
            .split_whitespace()
            .next()
            .is_some_and(|w| crate::pane_spawn::codex::CODE_PAYLOAD_PREFIXES.contains(&w))
        {
            return true;
        }
        i += 1;
    }
    false
}

/// The one-shot lane, in each spelling a caller can use for it.
fn is_headless(args: &[String]) -> bool {
    has_explicit_substrate(args.get(1..).unwrap_or_default())
        .is_some_and(|lane| lane.trim().eq_ignore_ascii_case("headless"))
}

/// A codex code worker hosted by this machine's shared server. The headless
/// lane runs in the caller's session, `--machine` names another host, and
/// `--print` launches nothing.
fn is_hosted_codex_code_spawn(args: &[String]) -> bool {
    spawn_harness(args).as_harness() == Harness::Codex
        && is_codex_code_payload(args)
        && !is_headless(args)
        && !has_flag(args, "", &["--print"])
        && !is_for_another_host(args)
}

/// Whether `--machine` names another host. That host runs its own checks, and
/// a start with a pin never falls back to this machine.
pub(crate) fn is_for_another_host(args: &[String]) -> bool {
    crate::spawn_place::pinned_host(args.get(1..).unwrap_or_default())
        .is_ok_and(|pin| pin.is_some_and(|host| !crate::spawn_place::same_host_pin(&host)))
}

/// A code worker on a shared server with no GitHub login builds a change it
/// can never push. It refuses before any row, in every posture.
fn refuse_codex_without_github_login(args: &[String]) -> Result<(), i32> {
    if !is_hosted_codex_code_spawn(args) {
        return Ok(());
    }
    match crate::codex_daemon_login::code_spawn_refusal() {
        None => Ok(()),
        Some(line) => {
            eprintln!("sandbox-probe: {line} No worker launched, node stays dispatchable");
            Err(EXIT_SANDBOX_UNREACHABLE)
        }
    }
}

/// A codex code spawn that will run under a bounded sandbox of this machine.
fn is_bounded_codex_code_spawn(args: &[String], cwd: &Path) -> bool {
    is_codex_code_payload(args) && !is_for_another_host(args) && is_bounded_codex_spawn(args, cwd)
}

/// A codex spawn that will run under a bounded sandbox. The headless lane also
/// takes its access from config, so the folder answers there.
fn is_bounded_codex_spawn(args: &[String], cwd: &Path) -> bool {
    spawn_harness(args).as_harness() == Harness::Codex
        && !codex_posture(args).is_full_access()
        && !(is_headless(args) && has_no_headless_sandbox(cwd))
}

/// Whether config takes codex's own sandbox off a headless worker in `cwd`:
/// by the lane's full-access default, or because fno's container is the
/// boundary there.
fn has_no_headless_sandbox(cwd: &Path) -> bool {
    crate::agents_config::headless_yolo_enabled("codex", cwd)
        || crate::sandbox_launch::policy(cwd)
            .is_ok_and(|policy| policy.provider != crate::sandbox::engine::Provider::None)
}

/// The access the spawn's own words ask for. Words that map to none read as
/// bounded: the launch refuses them, and no check is skipped for them.
fn codex_posture(args: &[String]) -> CodexPosture {
    let tail = args.get(1..).unwrap_or_default();
    let typed = typed_posture(passthrough(tail));
    // The first check runs before a typed mode moves behind the fence.
    let mode = typed.mode.map(str::to_string);
    let mode = mode.or_else(|| flag_value(tail, &["--permission-mode"]));
    let bypass = ["--yolo", "--dangerously-bypass-approvals-and-sandbox"];
    let yolo = typed.yolo.or(has_flag(tail, "-Y", &bypass).then_some(true));
    let is_set = |flag: &str| flag_value(tail, &[flag]).is_some_and(|v| !v.is_empty());
    let promoted =
        has_flag(tail, "", &["--promote"]) || (is_set("--role-level") && is_set("--role-scope"));
    resolve_thread_posture(yolo, mode.as_deref(), promoted.then_some(1))
        .unwrap_or_else(|_| CodexPosture::bounded())
}

/// The words behind the fence that go to the harness. With no prompt in front
/// of the fence they are the prompt, and a prompt never sets a worker's access.
fn passthrough(tail: &[String]) -> &[String] {
    let fence = tail.iter().position(|t| t == "--" || t == "--argv");
    let Some((head, fenced)) = fence.and_then(|at| tail.split_at_checked(at)) else {
        return &[];
    };
    match fenced.split_first() {
        Some((fence, words)) if fence == "--" && !positional_indices(head).is_empty() => words,
        _ => &[],
    }
}

/// A bounded codex code spawn with no git common dir refuses before any row.
fn refuse_codex_without_git_grant(args: &[String], here: &Path) -> Result<(), i32> {
    let cwd = spawn_cwd(args, here);
    if !is_bounded_codex_code_spawn(args, &cwd) {
        return Ok(());
    }
    if crate::provider::git_common_dir(&cwd).is_some() {
        return Ok(());
    }
    eprintln!(
        "fno agent spawn: Codex code payloads require a resolved git grant; cwd={}; \
         git rev-parse --git-common-dir failed; no worker launched",
        cwd.to_string_lossy()
    );
    Err(2)
}

/// Give a bounded codex pane its node's worktree before it starts, because its
/// sandbox cannot add one. The thread lane does the same in the daemon.
fn home_codex_target(args: Vec<String>, here: &Path, print: bool) -> Result<Vec<String>, i32> {
    if print || !is_pane_to_home(&args, here) || !crate::codex_profile::supported() {
        return Ok(args);
    }
    let tail = args.get(1..).unwrap_or_default();
    let node = flag_value(tail, &["--node"]);
    let seed = gate_seed(&args).unwrap_or_default();
    let cwd = spawn_cwd(&args, here);
    // A node of another repo gets its folder later, from its own row.
    if !node.as_deref().is_some_and(|node| is_node_of(node, &cwd)) {
        return Ok(args);
    }
    let home = crate::launch_workdir::target_workdir(&cwd, node.as_deref(), &seed, "codex")
        .map_err(|reason| {
            eprintln!("fno agent spawn: {reason}");
            2
        })?;
    Ok(if home == cwd {
        args
    } else {
        with_cwd(args, &home)
    })
}

/// A bounded codex pane on this machine whose caller did not ask to stay.
fn is_pane_to_home(args: &[String], cwd: &Path) -> bool {
    let tail = args.get(1..).unwrap_or_default();
    flag_value(tail, &["--as"]).as_deref() == Some("pane")
        && flag_value(tail, &["--machine"]).is_none()
        && !has_flag(tail, "", &["--here", "--in-place"])
        && is_bounded_codex_spawn(args, cwd)
}

/// Whether the node's own checkout is the repo that `cwd` is in.
fn is_node_of(node: &str, cwd: &Path) -> bool {
    crate::spawn_compose::graph_row_for(node)
        .and_then(|row| crate::backlog::settings::node_row_checkout(&row))
        .is_some_and(|checkout| is_same_repo(Path::new(&checkout), cwd))
}

fn is_same_repo(one: &Path, other: &Path) -> bool {
    let repo = crate::paths::canonical_repo_root(one);
    repo.is_some() && repo == crate::paths::canonical_repo_root(other)
}

/// `args` with its `--cwd` set to `cwd`, whatever spelling it had.
fn with_cwd(args: Vec<String>, cwd: &Path) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut tokens = args.into_iter();
    out.extend(tokens.next());
    out.extend(["--cwd".to_string(), cwd.to_string_lossy().into_owned()]);
    while let Some(token) = tokens.next() {
        match token.as_str() {
            "--cwd" | "-c" => drop(tokens.next()),
            _ if token.starts_with("--cwd=") => {}
            "--" => {
                out.push(token);
                out.extend(tokens.by_ref());
            }
            _ => out.push(token),
        }
    }
    out
}

/// Whose text a bounded codex start prints here. The headless lane prints its
/// own later, so it gets none.
fn note_reader(args: &[String], cwd: &Path) -> Option<crate::codex_blocked::Reader> {
    use crate::codex_blocked::Reader;
    if is_headless(args) || !is_bounded_codex_spawn(args, cwd) {
        return None;
    }
    let lane = has_explicit_substrate(args.get(1..).unwrap_or_default());
    Some(match lane.as_deref() {
        Some("pane") => Reader::Pane,
        _ => Reader::Thread,
    })
}

/// Say what a bounded codex worker can or cannot do in this folder, when it
/// differs from the normal case.
fn note_codex_limits(args: &[String], cwd: &Path) {
    let Some(reader) = note_reader(args, cwd) else {
        return;
    };
    let older = crate::codex_profile::older_setting_note(cwd, reader);
    let limits = match older {
        Some(_) => Vec::new(),
        None => crate::codex_profile::repo_notes(cwd),
    };
    // A pane prints the first of these itself, with its command.
    let older = older.filter(|_| reader != crate::codex_blocked::Reader::Pane);
    for note in older.into_iter().chain(limits) {
        eprintln!("sandbox-probe: {note}");
    }
}

/// A bounded codex code spawn whose sandbox blocks a tool it needs refuses
/// before any row. An unjudged sandbox launches with a named caveat.
fn refuse_codex_unreachable_tools(args: &[String], cwd: &Path) -> Result<(), i32> {
    if !is_bounded_codex_code_spawn(args, cwd) {
        return Ok(());
    }
    let mode = codex_posture(args).requested;
    let probe = crate::sandbox_probe::probe_codex_sandbox(cwd, Some(&mode), &[]);
    if probe.verdict == crate::sandbox_probe::VERDICT_OPEN {
        eprintln!(
            "sandbox-probe: the bounded codex sandbox is open ({}); no worker launched. Update \
             codex, or dispatch unsandboxed with --yolo",
            probe.note
        );
        return Err(EXIT_SANDBOX_UNREACHABLE);
    }
    if probe.verdict == "unknown" {
        eprintln!(
            "sandbox-probe: could not judge the codex sandbox ({}); launching unprobed",
            probe.note
        );
    }
    for (tool, evidence) in &probe.blocked {
        eprintln!(
            "sandbox-probe: {tool} is unreachable inside the codex {} sandbox \
             ({evidence}); no worker launched, node stays dispatchable",
            probe.posture
        );
    }
    if probe.blocked.is_empty() {
        return Ok(());
    }
    eprintln!(
        "remedy: allow it in ~/.codex/config.toml (gh needs [sandbox_workspace_write] \
         network_access = true; git needs the git common dir writable), or dispatch \
         unsandboxed with --yolo"
    );
    Err(EXIT_SANDBOX_UNREACHABLE)
}

/// The state-root folders a bounded worker's own commands write, named one by
/// one. A folder not listed stays refused, so a new one starts closed. The
/// root is never granted: it holds the config, the installed hooks and the
/// device keys the worker's gates trust.
const WORKER_STATE_DIRS: &[&str] = &[
    "db",
    "spaces",
    "worktrees",
    "state/announce-cursors",
    "state/claim-aux",
    "state/flight",
    "state/locks",
    "state/push-stamps",
    "state/retro-pending",
    "state/review-invocations",
];

/// The same list for the agents home, which holds `remote/`.
const WORKER_AGENTS_DIRS: &[&str] = &["conditions", "friction", "locks"];

/// Whether codex takes a file as a writable path. On Linux it mounts each one
/// as a folder, and then one file among them fails every command.
const TAKES_FILES: bool = cfg!(target_os = "macos");

/// The agents journal store and the files SQLite makes beside it. The store
/// sits in the agents home itself, so it is granted by file, where
/// [`TAKES_FILES`] allows one.
const WORKER_AGENTS_FILES: &[&str] = &[
    "events.db",
    "events.db-wal",
    "events.db-shm",
    "events.db.lost.jsonl",
];

/// What no grant may reach, whatever a symlink or a configured path says.
const PROTECTED_STATE: &[&str] = &[
    "config.toml",
    "settings.yaml",
    ".env",
    "install",
    "state/git-protection.json",
    "trust",
];

/// The same for the agents home. A worker that replaces the socket answers
/// for the daemon.
const PROTECTED_AGENTS: &[&str] = &[
    "fleet-stop.json",
    "main",
    "machine_key.pk8",
    "machine_pins.json",
    "machine_pins.lock",
    "machine_pins_confirmed.json",
    "remote",
    "sandboxed.sock",
    "supervisor.sock",
    "user_cert.txt",
];

/// The state roots and agents homes one worker's grants are cut from.
struct WorkerState {
    states: Vec<PathBuf>,
    agents: Vec<PathBuf>,
}

impl WorkerState {
    /// Every root a worker at `cwd` writes: the state root, the claims
    /// store's root (the same layout, beside its claims folder), and the
    /// agents home when it is configured elsewhere.
    fn at(cwd: &Path) -> Self {
        let mut states: Vec<PathBuf> = crate::agents_config::state_dir(cwd).into_iter().collect();
        states.extend(
            crate::claims_root::global_claims_dir().and_then(|d| d.parent().map(Path::to_path_buf)),
        );
        let mut found = Self::of(states);
        found.agents.extend(
            crate::paths::AgentsHome::from_env()
                .registry_json()
                .parent()
                .map(Path::to_path_buf),
        );
        found
    }

    fn of(states: Vec<PathBuf>) -> Self {
        let agents = states.iter().map(|state| state.join("agents")).collect();
        Self { states, agents }
    }

    /// The named folders, created when their root exists. A folder an
    /// unmigrated root still keeps at its old name is granted there: an
    /// empty new folder would hide it from every reader.
    fn dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        for state in self.states.iter().filter(|state| state.is_dir()) {
            dirs.extend(
                WORKER_STATE_DIRS
                    .iter()
                    .map(|name| match name.strip_prefix("state/") {
                        Some(old) => crate::state_layout::place(state, old),
                        None => state.join(name),
                    }),
            );
        }
        for agents in self.agents.iter().filter(|agents| agents.is_dir()) {
            dirs.extend(WORKER_AGENTS_DIRS.iter().map(|name| agents.join(name)));
        }
        for dir in &dirs {
            if let Err(error) = std::fs::create_dir_all(dir) {
                eprintln!("worker grant: cannot make {}: {error}", dir.display());
            }
        }
        dirs
    }

    /// The agents journal files, also one that is not there yet. A symlink is
    /// never named.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        if !TAKES_FILES {
            return files;
        }
        for agents in self.agents.iter().filter_map(|a| a.canonicalize().ok()) {
            for name in WORKER_AGENTS_FILES {
                let file = agents.join(name);
                let named = std::fs::symlink_metadata(&file).map_or(true, |meta| meta.is_file());
                let token = file.to_string_lossy().into_owned();
                if named && !files.contains(&token) {
                    files.push(token);
                }
            }
        }
        files
    }

    /// Each protected path, as spelled under its real root and as resolved.
    fn protected(&self) -> Vec<PathBuf> {
        let under = |root: &PathBuf, names: &[&str]| -> Vec<PathBuf> {
            let real = root.canonicalize().unwrap_or_else(|_| root.clone());
            names
                .iter()
                .flat_map(|name| [Some(real.join(name)), real.join(name).canonicalize().ok()])
                .flatten()
                .collect()
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for state in &self.states {
            paths.extend(under(state, PROTECTED_STATE));
        }
        for agents in &self.agents {
            paths.extend(under(agents, PROTECTED_AGENTS));
        }
        paths
    }

    /// The candidates a worker may write: resolved, real folders, each once,
    /// and none that holds or sits inside a protected path.
    fn admit(&self, candidates: Vec<PathBuf>) -> Vec<String> {
        let protected = self.protected();
        let mut out: Vec<String> = Vec::new();
        for resolved in candidates.iter().filter_map(|c| c.canonicalize().ok()) {
            if !resolved.is_dir() {
                continue;
            }
            if let Some(hit) = protected
                .iter()
                .find(|p| p.starts_with(&resolved) || resolved.starts_with(p))
            {
                eprintln!(
                    "worker grant withheld: {} reaches {}",
                    resolved.display(),
                    hit.display()
                );
                continue;
            }
            let token = resolved.to_string_lossy().into_owned();
            if !out.contains(&token) {
                out.push(token);
            }
        }
        out
    }

    /// `roots` with each one that reaches a protected path from inside a
    /// state root replaced by the named grants. A recorded thread can still
    /// name a file where codex takes none, and that one is left out.
    fn narrow(&self, roots: Vec<String>) -> Vec<String> {
        let protected = self.protected();
        let states: Vec<PathBuf> = self
            .states
            .iter()
            .filter_map(|state| state.canonicalize().ok())
            .collect();
        let mut out: Vec<String> = Vec::new();
        for root in roots {
            let real = Path::new(&root)
                .canonicalize()
                .unwrap_or_else(|_| PathBuf::from(&root));
            if !TAKES_FILES && real.is_file() {
                continue;
            }
            let wide = states.iter().any(|state| real.starts_with(state))
                && protected.iter().any(|path| path.starts_with(&real));
            let named = if wide {
                let mut named = self.admit(self.dirs());
                named.extend(self.files());
                named
            } else {
                vec![root]
            };
            for grant in named {
                if !out.contains(&grant) {
                    out.push(grant);
                }
            }
        }
        out
    }
}

/// The grants a live thread already carries, cut to the named list. A row
/// recorded before the list, and the policy echoed from its last turn, both
/// still name the whole state root.
pub(crate) fn narrow_state_roots(roots: Vec<String>) -> Vec<String> {
    match crate::agents_config::state_dir(Path::new("/")) {
        Some(state) => WorkerState::of(vec![state]).narrow(roots),
        None => roots,
    }
}

/// The state roots a worker in `cwd` has grants in.
pub(crate) fn worker_state_roots(cwd: &Path) -> Vec<PathBuf> {
    WorkerState::at(cwd).states
}

/// The state that no grant reaches, as far as it is inside `top`.
pub(crate) fn protected_in(cwd: &Path, top: &Path) -> Vec<PathBuf> {
    let mut paths = WorkerState::at(cwd).protected();
    paths.retain(|path| path.starts_with(top));
    paths
}

/// [`narrow_state_roots`] for the state roots of a worker in `cwd`.
pub(crate) fn narrow_roots_at(cwd: &Path, roots: &[String]) -> Vec<String> {
    WorkerState::at(cwd).narrow(roots.to_vec())
}

/// The agents journal files, for the harness lanes that take a file grant.
pub(crate) fn worker_writable_files(cwd: &Path) -> Vec<String> {
    WorkerState::at(cwd).files()
}

/// The write grants a worker spawned at `cwd` needs: the named state-root
/// and agents-home folders, the cache, this spawn's plan directory, and the
/// vault slice beside that plans directory (the parent that carries
/// `decision-log.md` and the backlog docs). Absolute, deduplicated, existing
/// only, in that order.
pub fn worker_writable_dirs(cwd: &Path) -> Vec<String> {
    let state = WorkerState::at(cwd);
    let mut roots = state.dirs();
    let cache = crate::paths_cli::cache_home(cwd);
    if std::fs::create_dir_all(&cache).is_ok() {
        roots.push(cache);
    }
    if let Some(plans) = crate::plans_path::plans_content_dir(cwd) {
        roots.push(plans.clone());
        // The vault slice beside the plans dir: decision_log reads
        // `plans.parent()`, so the ruling file and the backlog docs the
        // worker must reach live there. Two guards keep the parent from
        // widening the grant: the plans leaf contract (require_plans_leaf)
        // and the slice being named for the project (project_name), so a
        // shallow configured plans dir (`~/plans`, a vault root) never
        // grants the tree above it. Under the default sentinel the parent
        // is the space dir inside the state-root grant, and the containment
        // check adds nothing.
        if let Some(slice) = plans.parent().map(Path::to_path_buf) {
            let leaf = plans.file_name().and_then(|n| n.to_str()) == Some("plans");
            let named = crate::plans_path::project_folder(Some(cwd), false)
                .ok()
                .is_some_and(|name| {
                    slice
                        .file_name()
                        .is_some_and(|n| n == std::ffi::OsStr::new(&name))
                });
            if leaf && named && !roots.iter().any(|root| slice.starts_with(root)) {
                roots.push(slice);
            }
        }
    }
    state.admit(roots)
}

/// Publish the grants for the worker argv builders. An empty set CLEARS the
/// carrier: a spawn made from inside a worker inherits its parent's value,
/// another project's directories, which must never ride as this one's grant.
///
/// A sealed eval worker gets no grant. An `--add-dir` joins the working
/// directories, so a grant would pass the read fence the worker runs behind.
pub(crate) fn export_worker_dirs(cwd: &Path) {
    let sealed = std::env::var_os(EVALS_SEALED_ENV).is_some_and(|v| v == "1");
    let dirs = granted_dirs(cwd, sealed);
    if dirs.is_empty() {
        std::env::remove_var(WORKER_ADD_DIRS_ENV);
    } else {
        let sep = if cfg!(windows) { ";" } else { ":" };
        std::env::set_var(WORKER_ADD_DIRS_ENV, dirs.join(sep));
    }
}

pub(crate) fn granted_dirs(cwd: &Path, sealed: bool) -> Vec<String> {
    if sealed {
        Vec::new()
    } else {
        worker_writable_dirs(cwd)
    }
}

/// The eval sandbox's Claude config root: `<state dir>/db/evals/claude-config`,
/// or the legacy `<state dir>/evals/claude-config` while it exists. The
/// sealed login is a Keychain item keyed by this path, so the mover leaves
/// the legacy folder in place and this read keeps naming it.
/// A sealed claude eval worker pins this root, so the harness's own state
/// writes (transcripts, history, config) land under the fno eval dir instead
/// of the user's `~/.claude`. `None` when no state dir resolves.
pub fn evals_claude_config_dir() -> Option<PathBuf> {
    let state = crate::backlog::settings::state_dir()?;
    let legacy = state.join("evals").join("claude-config");
    if legacy.is_dir() {
        return Some(legacy);
    }
    let evals = crate::state_layout::place_dir(&state, "evals")?;
    Some(evals.join("claude-config"))
}

/// The projects root a claude eval worker's transcripts land in: the
/// sandbox's `projects/`. The worker's `CLAUDE_CONFIG_DIR` pin sends its
/// state writes here, so this is the root every trial-transcript cleanup
/// for a claude attempt must aim at. `None` when no sandbox resolves.
pub fn evals_claude_projects_dir() -> Option<PathBuf> {
    evals_claude_config_dir().map(|dir| dir.join("projects"))
}

/// Stage the sandbox so a pinned worker keeps its ambient context while its
/// state writes land sandbox-side. State files (`.credentials.json` auth,
/// `.claude.json` onboarding, `settings.json`) copy in fresh on every call,
/// so a rotation at the source reaches the next spawn. Context entries
/// (`plugins`, `commands`, `agents`, `skills`, `CLAUDE.md`) symlink through
/// to the ambient ones: a capability worker reads the installed plugin and
/// the user's global memory exactly as an unpinned spawn would, and no
/// eval-time write travels those trees. Each copy lands through a temp-file
/// rename, so concurrent stages of one run's parallel spawns cannot tear it.
/// Returns the sandbox root, or `None` when no state dir resolves; a missing
/// source entry stages nothing for it and never fails the spawn.
pub fn stage_evals_claude_config() -> Option<PathBuf> {
    let dir = evals_claude_config_dir()?;
    let source = crate::claude_drive::ambient_claude_config_root()?;
    std::fs::create_dir_all(&dir).ok()?;
    // A stage interrupted by a dead runner leaves its temp behind; a stage
    // past this age sweeps it. A live stage's temp is seconds old and is
    // never swept mid-write.
    let now = std::time::SystemTime::now();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().contains(".stage-") {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= STAGE_MIN_AGE);
            if stale {
                std::fs::remove_file(entry.path()).ok();
            }
        }
    }
    static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = format!(
        "{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    for name in STAGED_STATE_FILES {
        let from = source.join(name);
        let Ok(bytes) = std::fs::read(&from) else {
            continue;
        };
        // The ambient 99999 copied verbatim would disable claude's own
        // project-dir expiry inside the sandbox. The sandbox stages its own
        // short window; an unparseable source keeps the verbatim copy, the
        // same degrade posture as every other stage step.
        let bytes = if name == "settings.json" {
            staged_settings_bytes(&bytes)
        } else {
            bytes
        };
        let tmp = dir.join(format!("{name}.stage-{tag}"));
        if std::fs::write(&tmp, &bytes).is_ok() {
            std::fs::rename(&tmp, dir.join(name)).ok();
        } else {
            std::fs::remove_file(&tmp).ok();
        }
    }
    for name in MIRRORED_CONTEXT_ENTRIES {
        let from = source.join(name);
        if !from.exists() {
            continue;
        }
        let to = dir.join(name);
        if std::fs::symlink_metadata(&to)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            continue;
        }
        std::os::unix::fs::symlink(&from, &to).ok();
    }
    Some(dir)
}

/// The state files a pinned worker needs copied to run headless.
const STAGED_STATE_FILES: [&str; 3] = [".credentials.json", ".claude.json", "settings.json"];

/// The eval sandbox's own cleanup window, in days. The runner's 14-day
/// kept-transcript window governs first on a failed attempt, so 30 outlasts
/// it without pinning residue forever the way the ambient `99999` does.
const EVALS_CLEANUP_PERIOD_DAYS: i64 = 30;

/// `settings.json` bytes for the sandbox: the verbatim copy with
/// `cleanupPeriodDays` set to [`EVALS_CLEANUP_PERIOD_DAYS`]. An unparseable
/// source returns the bytes untouched, so a staged spawn never fails on a
/// file claude tolerates as absent.
fn staged_settings_bytes(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return bytes.to_vec();
    };
    let Some(obj) = value.as_object_mut() else {
        return bytes.to_vec();
    };
    obj.insert(
        "cleanupPeriodDays".to_string(),
        serde_json::json!(EVALS_CLEANUP_PERIOD_DAYS),
    );
    serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec())
}

/// How old a stage temp must read before a sweep calls it abandoned and not
/// a write still settling (the same bound the Claude temp reaper holds).
const STAGE_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(3600);

/// The context entries a pinned worker reads through symlinks to the ambient
/// root, so a capability worker keeps the installed plugin and the user's
/// global memory. A golden fence changes none of this: it already ran with
/// the user's memory loaded and its plugins off through the settings gate.
const MIRRORED_CONTEXT_ENTRIES: [&str; 5] =
    ["plugins", "commands", "agents", "skills", "CLAUDE.md"];

/// A `--cwd` naming a repo no project declares pins the worktree policy to
/// `never` for this spawn and prints the receipt. An operator-set policy wins.
pub(crate) fn pin_worktree_policy(args: &[String], here: &Path) {
    if std::env::var_os("FNO_WORKTREE_POLICY").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let tail = &args[1..];
    let Some(target) = flag_value(tail, &["--cwd", "-c"]).filter(|c| !c.is_empty()) else {
        return;
    };
    let harness = flag_value(tail, HARNESS_FLAGS).unwrap_or_default();
    let pinned =
        crate::worktree::policy::undeclared_dispatch_pin(Path::new(&target), here, Some(&harness));
    if pinned.is_some() {
        eprintln!("{}", crate::worktree::policy::UNDECLARED_REPO_RECEIPT);
        std::env::set_var("FNO_WORKTREE_POLICY", "never");
    }
}

#[cfg(test)]
#[path = "spawn_seam_tests.rs"]
mod tests;
