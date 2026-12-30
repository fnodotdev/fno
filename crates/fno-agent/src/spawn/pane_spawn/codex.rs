//! The codex pane arm (PR 2 of the pane-port split): the wrapped argv, the
//! two-oracle bind wait, the seed delivery and the late-bind pass, ported
//! from the Python leg (`mux_spawn.py`'s
//! `build_pane_argv` codex branch and bind section, `codex_pane.py`,
//! `codex_rollout.py`).
//!
//! Arm ownership is conservative, matching the row-7 carve-out: only the
//! plain and bounded lanes (no explicit geometry - squad/split/tab/at all
//! decline back to Python, whose post-run group placement is not ported).
//! Existing-pane attach and python-mode never reach the spine (seam
//! predicates upstream).
//!
//! Recorded narrowing: headless never reaches a pane arm. `--yolo` and
//! `--permission-mode` come with the passthrough and take the place of the
//! default posture. A `--role` routes only claude, so it changes nothing here.
//! The arm's gate is therefore the payload scan plus the `--node` leg, and the
//! identity leaf renders from [`super::PaneContext::worker_name`].
use crate::harness::{AsHarness, Harness};
use crate::pid::Pid;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{
    pane_ls_detailed, ArmBind, ArmPlan, MuxCli, PaneArm, PaneContext, PaneFacts, PaneRefusal,
};
use super::{FsMux, EXIT_REFUSAL, EXIT_SPAWN_FAILED};
use crate::claims::now_ms;
use crate::codex_inject::ReviewStartError;

/// `_CODE_PAYLOAD_PREFIXES` (`rust_runtime.py:621`): a seed opening with one
/// of these is a code workflow payload, and needs a resolved git grant.
pub(crate) const CODE_PAYLOAD_PREFIXES: [&str; 12] = [
    "/target",
    "/execute",
    "/tdd",
    "/fix",
    "/fno:target",
    "/fno:execute",
    "/fno:tdd",
    "/fno:fix",
    "$fno:target",
    "$fno:execute",
    "$fno:tdd",
    "$fno:fix",
];

/// `_CODEX_DAEMON_PROBE_INTERVAL_S` (`codex_pane.py:105`): a websocket round
/// trip; rate-limit the daemon oracle to one call per interval.
const CODEX_DAEMON_PROBE_INTERVAL_MS: i64 = 2_000;

/// `_BINDING_POLL_S` (`mux_spawn.py:2001`).
const BIND_POLL_INTERVAL: Duration = Duration::from_millis(750);

/// The spawn-time late-bind pass budget (a bounded re-probe, not a second
/// window).
const LATE_BIND_BUDGET: Duration = Duration::from_millis(2_000);
const LATE_BIND_RETRY: Duration = Duration::from_millis(250);

/// The one codex pane arm. Stateless.
pub struct CodexArm;

/// The arm instance `pane_arm_for` returns; a static so the
/// `&'static dyn PaneArm` table stays allocation-free.
pub static CODEX_ARM: CodexArm = CodexArm;

impl CodexArm {
    /// The shapes this arm answers: the codex provider on every lane. Its
    /// bind wait and late bind are daemon-native; the group-tab move is the
    /// spine's post-run placement, shared with the simple arms.
    pub fn owns(ctx: &PaneContext) -> bool {
        ctx.provider.as_harness() == Harness::Codex
    }
}

impl PaneArm for CodexArm {
    fn name(&self) -> &'static str {
        "codex"
    }

    /// The git-grant gate, the splice-site collision refusal, then daemon
    /// ensure and the wrapped argv - the Python
    /// leg's ordering (the seam gate first, then `dispatch_spawn_pane`'s
    /// collision before `ensure_codex_daemon` at :3655).
    fn prepare(&self, ctx: &PaneContext) -> Result<ArmPlan, PaneRefusal> {
        refuse_without_git_grant(ctx)?;
        // The codex pane attaches to the shared app-server, whose env is not
        // this spawn's, so an account overlay has nowhere to ride.
        if !ctx.account_env.is_empty() {
            return Err(PaneRefusal {
                line: "a codex pane runs on the shared app-server and cannot carry an \
                       account overlay; spawn it on the thread lane (drop --as pane)"
                    .to_string(),
                exit_code: EXIT_REFUSAL,
                after_pane: None,
            });
        }
        // Python's splice-site refusal (`mux_spawn.py:3507`) precedes the
        // daemon start (:3655): a colliding passthrough must refuse before
        // any daemon side effect, like the Python leg's ordering.
        refuse_passthrough_collision(
            &ctx.passthrough,
            &identity_leaf(Some(ctx.worker_name.as_str())),
        )
        .map_err(|line| PaneRefusal {
            line,
            exit_code: EXIT_REFUSAL,
            after_pane: None,
        })?;
        let posture = posture_tokens(ctx)?;
        if let Err(error) = crate::codex_inject::ensure_codex_daemon() {
            return Err(PaneRefusal {
                line: format!("codex app-server daemon ensure failed: {error}; no pane spawned"),
                exit_code: EXIT_SPAWN_FAILED,
                after_pane: None,
            });
        }
        // Pre-trust the launch cwd (`simple.rs`'s agy twin): the pane reaches
        // its prompt instead of parking on the folder-trust modal, whose row
        // carries no session id and stalled every spawn read behind it.
        ensure_codex_folder_trust(&ctx.cwd);
        let plan = build_wrapped(ctx, posture);
        match crate::codex_profile::refusal(&plan.wrapped, &ctx.cwd) {
            None => Ok(plan),
            Some(line) => Err(PaneRefusal {
                line,
                exit_code: crate::sandbox_probe::EXIT_SANDBOX_UNREACHABLE,
                after_pane: None,
            }),
        }
    }

    /// The two-oracle bind wait, then the held seed. The spine owns the row
    /// write and the receipt; a seed failure KEEPS the pane (see
    /// [`seed_refusal`]).
    fn bind_and_seed(
        &self,
        ctx: &PaneContext,
        pane: &PaneFacts,
        plan: &ArmPlan,
    ) -> Result<ArmBind, PaneRefusal> {
        if pane.child_pid.is_none() {
            if let Err(failure) =
                super::readiness::wait_alive_for_arm(&pane.session, pane.pane_id, &super::FsMux)
            {
                return Ok(ArmBind::Died {
                    reason: failure.detail,
                });
            }
            return Ok(ArmBind::Unbound {
                reason: "no-child-pid-to-correlate".to_string(),
            });
        }
        let mut probe = BindProbe::real(ctx, pane);
        let bind = await_binding(
            Duration::from_millis(binding_window_ms()),
            &FsMux,
            pane,
            &mut probe,
        );
        if let ArmBind::Bound { session_id } = &bind {
            if let Some(seed) = &plan.held_seed {
                deliver_seed_sync(session_id, seed, &ctx.cwd)
                    .map_err(|error| seed_refusal(&error.to_string(), pane))?;
            }
        }
        Ok(bind)
    }

    /// The spine's late-bind pass: one bounded fd-oracle re-probe, the id
    /// for [`super::stamp_late_bind`]'s compare-and-set.
    fn late_bind(&self, _ctx: &PaneContext, pane: &PaneFacts) -> Option<String> {
        late_bind_probe(LATE_BIND_BUDGET, LATE_BIND_RETRY, pane.child_pid)
    }
}

/// The fd-oracle re-probe, split from [`CodexArm::late_bind`] so tests can
/// shrink the budget.
fn late_bind_probe(budget: Duration, step: Duration, child_pid: Option<u32>) -> Option<String> {
    let deadline = now_ms() + budget.as_millis() as i64;
    loop {
        if let Some(sid) = child_pid.and_then(rollout_session_id_for_tree) {
            return Some(sid);
        }
        if now_ms() >= deadline {
            return None;
        }
        std::thread::sleep(step);
    }
}

/// `_refuse_codex_code_spawn_without_git_grant` (`rust_runtime.py:685`):
/// a bounded codex CODE payload with no resolvable git COMMON dir refuses
/// before any pane or row exists.
///
/// Recorded narrowing: Python's gate also skips bypass postures
/// (`--yolo`/`-Y`/`--dangerously-bypass-approvals-and-sandbox`) and the
/// headless lane. This gate holds for a bypass posture too, and headless
/// never reaches a pane arm. Python also skipped a `--role` spawn; this gate
/// does not, so a role-bearing codex pane with a code payload still needs the
/// git grant. The arm's gate is the payload scan plus the `--node` leg
/// (`rust_runtime.py:632`).
fn refuse_without_git_grant(ctx: &PaneContext) -> Result<(), PaneRefusal> {
    if !is_code_payload(&ctx.message) && ctx.node.is_none() {
        return Ok(());
    }
    if crate::provider::git_common_dir(&ctx.cwd).is_some() {
        return Ok(());
    }
    Err(PaneRefusal {
        line: format!(
            "fno agent spawn: Codex code payloads require a resolved git grant; cwd={}; \
             git rev-parse --git-common-dir failed; no worker launched",
            ctx.cwd.to_string_lossy()
        ),
        exit_code: EXIT_REFUSAL,
        after_pane: None,
    })
}

/// `_is_codex_code_payload`'s prefix leg (`rust_runtime.py:627`): the seed's
/// first whitespace word names a fno command.
pub(crate) fn is_code_payload(message: &str) -> bool {
    message
        .split_whitespace()
        .next()
        .is_some_and(|word| CODE_PAYLOAD_PREFIXES.contains(&word))
}

/// `ensure_agy_folder_trust`'s codex twin (`simple.rs`): best-effort upsert
/// of the launch cwd's trust key in `$CODEX_HOME/config.toml`, so a fresh
/// worker reaches its prompt instead of parking on the folder-trust modal.
/// Best-effort like the agy twin: any failure returns false and the pane
/// spawns anyway. A malformed existing config is left untouched rather than
/// clobbered.
fn ensure_codex_folder_trust(cwd: &std::path::Path) -> bool {
    let Some(home) = crate::codex_store::codex_home() else {
        return false;
    };
    let config = home.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    let Ok(mut doc) = text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    let key = cwd.to_string_lossy().to_string();
    // A `projects` key that is not a table means the config is not the shape
    // codex reads; refuse rather than index through or replace it.
    if doc.get("projects").is_some_and(|p| !p.is_table_like()) {
        return false;
    }
    let trusted = doc
        .get("projects")
        .and_then(|p| p.get(&key))
        .and_then(|t| t.get("trust_level"))
        .and_then(|v| v.as_str())
        .is_some_and(|v| v == "trusted");
    if trusted {
        return true;
    }
    doc["projects"][&key]["trust_level"] = toml_edit::value("trusted");
    write_atomic(&config, &doc.to_string()).is_ok()
}

/// Temp file plus rename: two stops of one session never leave a torn file.
fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The posture of the pane in codex's own flags, and the passthrough without
/// the words that named it. codex knows no `--permission-mode`, and it refuses
/// `--yolo` beside an approval policy, so one posture reaches it. A typed word
/// answers as on the thread lane. With none, a promoted spawn (`--promote`, or
/// a complete role-level and scope) gets full access, because a lead writes
/// the state root, and each other spawn the bounded pair.
pub(crate) fn posture_tokens(ctx: &PaneContext) -> Result<(Vec<String>, Vec<String>), PaneRefusal> {
    use crate::codex_posture::{
        permission_pane_tokens, resolve_thread_posture, typed_posture, CodexPosture,
    };
    let refuse = |why: String| PaneRefusal {
        line: format!("fno agent spawn: {why}"),
        exit_code: EXIT_REFUSAL,
        after_pane: None,
    };
    let typed = typed_posture(&ctx.passthrough);
    let posture = resolve_thread_posture(typed.yolo, typed.mode, ctx.promoted.then_some(1))
        .map_err(refuse)?;
    let (sandbox, approval) = (posture.sandbox, posture.approval);
    let full = CodexPosture::full_access();
    let mode = if (sandbox, approval) == (full.sandbox, full.approval) {
        "yolo".to_string()
    } else {
        format!("{}:{}", sandbox.as_scalar(), approval.as_str())
    };
    let mut tokens = permission_pane_tokens("codex", &mode).map_err(refuse)?;
    let (effort, rest) = lift_effort(typed.rest);
    if let Some(effort) = effort {
        tokens.extend(crate::effort_surface::effort_tokens("codex", &effort).map_err(refuse)?);
    }
    Ok((tokens, rest))
}

/// The `--effort` value and the passthrough without it. codex has no such
/// flag and takes the value as a config key, which fno places itself.
fn lift_effort(passthrough: Vec<String>) -> (Option<String>, Vec<String>) {
    let mut effort = None;
    let mut rest = Vec::new();
    let mut words = passthrough.into_iter();
    while let Some(word) = words.next() {
        if word == "--effort" {
            effort = Some(words.next().unwrap_or_default());
        } else if let Some(value) = word.strip_prefix("--effort=") {
            effort = Some(value.to_string());
        } else {
            rest.push(word);
        }
    }
    (effort, rest)
}

/// The wrapped provider argv and its held seed, byte-parity-checked against
/// the golden (`tests/golden/pane_spawn/codex_python_leg.json`,
/// `cases.argv_plain.pane_argv` from the first `codex` token onward, minus
/// the seed fence).
///
/// Token order is the Python leg's (`mux_spawn.py:951-978`): the declared
/// `interactive_create` head (`codex --remote unix://`), `-C <cwd>`, the
/// bounded posture tokens, hook trust, the passthrough tail, then the seed
/// fence. The seed is HELD out of the argv (`mux_spawn.py:3497-3500` strips
/// the fence; the seed rides a post-bind turn/start), the identity leaf
/// splices after the codex token when a name is set (the full-leg goldens
/// pin it: `plain_pane.pane_run_argv`), and provider passthrough appends
/// before the add-dir strip.
///
/// The git/plan/state-root `--add-dir` grants are computed by the spawn seam
/// and then stripped again (this file's `strip_remote_add_dirs`): codex >=
/// 0.156.1 refuses `--add-dir` on a `--remote` argv, so the pane argv carries
/// none - which is why this builder emits none. The git COMMON dir's
/// surviving half is the refusal gate above, not a grant.
pub(crate) fn build_wrapped(
    ctx: &PaneContext,
    (posture, passthrough): (Vec<String>, Vec<String>),
) -> ArmPlan {
    let mut argv =
        crate::harness_capabilities::render_session_argv_raw("codex", "interactive_create", None)
            .expect("embedded codex interactive_create capability");
    argv.extend(["-C".to_string(), ctx.cwd.to_string_lossy().into_owned()]);
    argv.extend(posture);
    argv.extend(crate::codex_ask::hook_trust_flag());
    argv.extend(crate::spawn::codex_blank_slate::plugin_off_for_user());
    // The pane paints its own thread id: the daemon names no pane for a
    // thread. The update modal would hold the thread back past the window.
    let config = crate::codex_store::codex_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.toml")).ok())
        .unwrap_or_default();
    for setting in [
        format!("tui.status_line={}", status_line_value(&config)),
        "check_for_update_on_startup=false".to_string(),
    ] {
        argv.extend(["-c".to_string(), setting]);
    }
    // Provider passthrough appends after fno's own tokens (`mux_spawn.py:970`),
    // then the whole argv is add-dir-stripped (`strip_remote_add_dirs`,
    // writable_dirs.py:95): codex >= 0.156.1 refuses --add-dir on a --remote
    // argv, so a passthrough-carried grant dies with fno's own.
    argv.extend(passthrough);
    strip_remote_add_dirs(&mut argv);
    let mut argv = crate::codex_profile::fence_pane_argv(argv, &ctx.cwd);
    // The identity leaf splices right after argv[0] (rule: right after the
    // codex token, before --remote; mux_spawn.py:3508).
    let leaf = identity_leaf(Some(ctx.worker_name.as_str()));
    if !leaf.is_empty() {
        argv.splice(1..1, leaf);
    }
    ArmPlan {
        wrapped: argv,
        held_seed: (!ctx.message.is_empty())
            .then(|| crate::codex_profile::first_message(&ctx.message)),
        delivered_seed: None,
        preassigned_id: None,
    }
}

#[derive(Default, serde::Deserialize)]
struct UserConfig {
    #[serde(default)]
    tui: UserTui,
}

#[derive(Default, serde::Deserialize)]
struct UserTui {
    status_line: Option<Vec<String>>,
}

/// The user's status line, or codex's default two items, with the thread id
/// first: a narrow pane wraps the line, so the id stays whole and on screen.
fn status_line_value(config: &str) -> String {
    let mut items = toml::from_str::<UserConfig>(config)
        .unwrap_or_default()
        .tui
        .status_line
        .unwrap_or_else(|| vec!["model-with-reasoning".into(), "current-dir".into()]);
    items.retain(|item| item != "thread-id");
    items.insert(0, "thread-id".into());
    serde_json::Value::from(items).to_string()
}

/// The `FNO_AGENT_SELF` config-set leaf, `codex_shell_env_args`
/// (`codex_pane.py:82-102`): one `-c shell_environment_policy.set.<KEY>` token
/// pair, JSON-quoted like `json.dumps`. Empty name emits nothing: every
/// production path carries a minted or explicit name, and an empty leaf on a
/// degenerate direct call is a shape the goldens never pinned.
///
/// Recorded parity fact: production Python ALWAYS has a name at this splice
/// (the seam mints `--name` when the caller omits it), and the full-leg
/// goldens pin the leaf (`plain_pane.pane_run_argv`:
/// `codex -c shell_environment_policy.set.FNO_AGENT_SELF="w-plain" --remote ...`),
/// so the splice is parity-required, not a nice-to-have.
pub fn identity_leaf(name: Option<&str>) -> Vec<String> {
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return Vec::new();
    };
    // `_ENV_KEY_RE` (codex_pane.py:95-101); the only key this arm emits is
    // FNO_AGENT_SELF, which always matches.
    shell_env_leaf("FNO_AGENT_SELF", name).unwrap_or_default()
}

/// One `-c shell_environment_policy.set.<KEY>="<value>"` pair. `None` when
/// the key is not a valid env key shape.
pub fn shell_env_leaf(key: &str, value: &str) -> Option<Vec<String>> {
    let valid = |bytes: &str| {
        let mut chars = bytes.chars();
        match chars.next() {
            Some(first) if first.is_ascii_alphabetic() || first == '_' => {
                chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            }
            _ => false,
        }
    };
    if !valid(key) {
        return None;
    }
    let quoted = serde_json::to_string(value).ok()?;
    Some(vec![
        "-c".to_string(),
        format!("shell_environment_policy.set.{key}={quoted}"),
    ])
}

/// A `--` passthrough token naming a flag fno itself emitted is a named
/// refusal, never a silent last-wins. codex takes `-c` many times, so two of
/// them clash only on the same config key.
pub fn refuse_passthrough_collision(
    passthrough: &[String],
    emitted: &[String],
) -> Result<(), String> {
    let emitted: std::collections::HashSet<String> = flag_ids(emitted).collect();
    match flag_ids(passthrough).find(|id| emitted.contains(id)) {
        Some(id) => Err(format!(
            "refusing {id} on both sides: fno emitted it from its own flag and the \
             passthrough carries it too. Two sources for one value is the defect, not \
             the collision. Drop one."
        )),
        None => Ok(()),
    }
}

/// Each flag of `argv` by what it sets: its name, or `-c <key>` for a config
/// override. The `--` fence and value tokens are not flags.
fn flag_ids(argv: &[String]) -> impl Iterator<Item = String> + '_ {
    let mut words = argv.iter();
    std::iter::from_fn(move || loop {
        let word = words.next()?;
        if !word.starts_with('-') || word == "--" {
            continue;
        }
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (word.as_str(), None),
        };
        if flag != "-c" && flag != "--config" {
            return Some(flag.to_string());
        }
        let value = inline.or_else(|| words.next().map(String::as_str))?;
        let key = value.split('=').next().unwrap_or_default().trim();
        return Some(format!("-c {key}"));
    })
}

/// `strip_remote_add_dirs` (`writable_dirs.py:95-115`): drop `--add-dir`
/// grants from an argv that rides `--remote`; codex >= 0.156.1 refuses them
/// there. The note prints once anything dropped, like Python's.
fn strip_remote_add_dirs(argv: &mut Vec<String>) {
    if !argv.iter().any(|token| token == "--remote") {
        return;
    }
    let before = argv.len();
    let mut out: Vec<String> = Vec::with_capacity(before);
    let mut drop_next = false;
    for token in argv.drain(..) {
        if drop_next {
            drop_next = false;
        } else if token == "--add-dir" {
            drop_next = true;
        } else if token.starts_with("--add-dir=") {
            continue;
        } else {
            out.push(token);
        }
    }
    *argv = out;
    if argv.len() != before {
        eprintln!(
            "codex pane: dropped --add-dir grants; codex >= 0.156.1 refuses them on --remote"
        );
    }
}

/// Sync form of `discover_loaded_threads`, filtered to threads whose cwd
/// realpath matches. Every `Err` is "the daemon could not answer" and rides
/// the same `'static str` vocabulary the inject lane uses.
fn discover_loaded_for_cwd(cwd: &Path) -> Result<HashSet<String>, &'static str> {
    let cwd = cwd.to_path_buf();
    crate::runtime::sync_future::run(async move {
        crate::codex_inject::discover_loaded_threads()
            .await
            .map(|threads| {
                threads
                    .into_iter()
                    .filter(|thread| same_cwd(&thread.cwd, &cwd))
                    .map(|thread| thread.session_id)
                    .collect()
            })
    })
    .ok_or("io-error")?
}

/// realpath-normalized cwd compare; raw compare is the fallback when either
/// side does not canonicalize (Python's os.path.realpath never errors).
fn same_cwd(reported: &str, ctx_cwd: &Path) -> bool {
    match (Path::new(reported).canonicalize(), ctx_cwd.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => reported == ctx_cwd.to_string_lossy(),
    }
}

/// `capabilities("codex").session_binding.timeout_ms`; the packaged table
/// ships 60000, and a contract that cannot be read degrades to the same
/// 60 s window rather than skipping the wait.
fn binding_window_ms() -> u64 {
    crate::harness_capabilities::HarnessContract::packaged()
        .and_then(|contract| {
            contract
                .capabilities("codex")
                .map(|caps| caps.session_binding.timeout_ms)
        })
        .unwrap_or(60_000)
}

/// The loaded thread that this pane's screen names, or `None`. The screen is
/// the only place a thread meets its pane: a thread another pane loads late is
/// new to the daemon too. Whitespace goes first, a narrow pane wraps the id.
/// The lowest mention wins, the status line sits under the transcript.
fn shown_thread_id(screen: &str, loaded: &HashSet<String>) -> Option<String> {
    let flat: String = screen.split_whitespace().collect();
    loaded
        .iter()
        .filter_map(|id| Some((flat.rfind(id.as_str())?, id)))
        .max()
        .map(|(_, id)| id.clone())
}

/// The two-oracle bind probe (`codex_pane.py:194-300`): rollout-fd FIRST
/// (process ground), then the daemon leg rate-limited to one call each
/// interval, which trusts only a loaded thread the pane itself shows.
struct BindProbe<'a> {
    fd_probe: Box<dyn FnMut() -> Option<String> + 'a>,
    daemon_probe: Box<dyn FnMut() -> Option<String> + 'a>,
    now_ms_fn: Box<dyn Fn() -> i64 + 'a>,
    last_daemon_probe_ms: i64,
}

impl<'a> BindProbe<'a> {
    /// The real probe: the fd oracle reads the pane child's tree, the daemon
    /// oracle matches the loaded set against the pane's screen.
    fn real(ctx: &'a PaneContext, pane: &'a PaneFacts) -> Self {
        let child_pid = pane.child_pid;
        let fd_probe = Box::new(move || child_pid.and_then(rollout_session_id_for_tree));
        let daemon_probe = Box::new(move || {
            let loaded = discover_loaded_for_cwd(&ctx.cwd).ok()?;
            shown_thread_id(&pane_tail(&FsMux, pane), &loaded)
        });
        BindProbe {
            fd_probe,
            daemon_probe,
            now_ms_fn: Box::new(now_ms),
            last_daemon_probe_ms: 0,
        }
    }

    /// One poll: the sole session id this pane proved, or `None`.
    fn probe(&mut self) -> Option<String> {
        if let Some(sid) = (self.fd_probe)() {
            return Some(sid);
        }
        let now = (self.now_ms_fn)();
        if now - self.last_daemon_probe_ms < CODEX_DAEMON_PROBE_INTERVAL_MS {
            return None;
        }
        self.last_daemon_probe_ms = now;
        (self.daemon_probe)()
    }
}

/// The poll loop (`_await_pane_binding`, `mux_spawn.py:2081-2204`): probe,
/// then (after the first full look) the deadline, the tail capture, the
/// death check, and the deadline again - a slow mux must not buy itself
/// another bounded probe past the ceiling.
fn await_binding(
    window: Duration,
    mux: &dyn MuxCli,
    pane: &PaneFacts,
    probe: &mut BindProbe,
) -> ArmBind {
    let deadline = now_ms() + window.as_millis() as i64;
    let mut tail = String::new();
    let mut first_pass = true;
    loop {
        if let Some(sid) = probe.probe() {
            return ArmBind::Bound { session_id: sid };
        }
        if !first_pass && now_ms() >= deadline {
            return ArmBind::Unbound {
                reason: "binding-window-expired".to_string(),
            };
        }
        let fresh = pane_tail(mux, pane);
        if !fresh.trim().is_empty() {
            tail = fresh;
        }
        if pane_alive(mux, &pane.session, pane.pane_id) == Some(false) {
            let detail = super::readiness::pane_read_detail(&pane.session, pane.pane_id, mux);
            eprintln!(
                "codex pane bind: pane {} died before binding ({detail}); last output:\n{tail}",
                pane.pane_id,
            );
            return ArmBind::Died {
                reason: "pane-died-before-binding".to_string(),
            };
        }
        if now_ms() >= deadline {
            return ArmBind::Unbound {
                reason: "binding-window-expired".to_string(),
            };
        }
        first_pass = false;
        std::thread::sleep(BIND_POLL_INTERVAL);
    }
}

/// Death oracle: `Some(false)` only on an absence from a NON-EMPTY `pane ls`
/// listing - an empty or unanswerable listing is UNKNOWN, never proof
/// (`mux_spawn.py`'s `_pane_absent_from_listing` asymmetry).
fn pane_alive(mux: &dyn MuxCli, session: &str, pane_id: u64) -> Option<bool> {
    let (rows, _detail) = pane_ls_detailed(session, mux);
    let rows = rows?;
    if rows.is_empty() {
        return None;
    }
    Some(
        rows.iter()
            .any(|row| row.get("pane_id").and_then(Value::as_u64) == Some(pane_id)),
    )
}

/// `mux pane read --server <session> --lines 40 <pane>`: the pane's tail,
/// kept so a death names what it saw.
fn pane_tail(mux: &dyn MuxCli, pane: &PaneFacts) -> String {
    let args: Vec<String> = [
        "mux".to_string(),
        "pane".to_string(),
        "read".to_string(),
        "--server".to_string(),
        pane.session.clone(),
        "--lines".to_string(),
        "40".to_string(),
        pane.pane_id.to_string(),
    ]
    .to_vec();
    match mux.run(&args, &[]) {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(_) => String::new(),
    }
}

/// Sync form of `deliver_seed_via_codex_daemon` (async, so the sync bind
/// path wraps it like codex_inject's own callers).
fn deliver_seed_sync(thread_id: &str, seed: &str, cwd: &Path) -> Result<(), ReviewStartError> {
    let run = || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ReviewStartError::Reason("io-error"))?;
        runtime.block_on(crate::codex_inject::deliver_seed_via_codex_daemon(
            thread_id, seed, cwd,
        ))
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        let (id, text, dir) = (thread_id.to_string(), seed.to_string(), cwd.to_path_buf());
        return std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(rt) => rt.block_on(crate::codex_inject::deliver_seed_via_codex_daemon(
                    &id, &text, &dir,
                )),
                Err(_) => Err(ReviewStartError::Reason("io-error")),
            }
        })
        .join()
        .unwrap_or_else(|_| Err(ReviewStartError::Reason("io-error")));
    }
    run()
}

/// The seed-failure refusal. DEVIATION, recorded: Python's line carries
/// `{name!r}` and REAPS when the typed fallback cannot confirm the send; the
/// arm has no `name` in scope, and the typed fallback is not ported (row 9),
/// so the pane is KEPT: `after_pane: None` stops the spine's reap, and the
/// row was not yet written, leaving pane-without-row like Python's
/// unconfirmed path minus the reap.
fn seed_refusal(detail: &str, pane: &PaneFacts) -> PaneRefusal {
    PaneRefusal {
        line: format!(
            "agent seed never submitted after bind ({detail}); pane {} kept",
            pane.pane_id
        ),
        exit_code: EXIT_SPAWN_FAILED,
        after_pane: None,
    }
}

/// The fd oracle (`_codex_session_ids_for_pid`, `codex_rollout.py:9-53`):
/// every distinct codex session id open as a rollout in the child's tree.
/// Exactly one distinct id binds; zero or two return None (a same-cwd
/// sibling is never mis-identified).
pub(crate) fn rollout_session_id_for_tree(child_pid: u32) -> Option<String> {
    let table = crate::census::process_table().0;
    let mut pids = vec![child_pid];
    pids.extend(crate::census::descendants(&table, child_pid));
    let mut ids: HashSet<String> = HashSet::new();
    for pid in pids {
        for path in open_file_paths(pid as i32) {
            let Some(base) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if base.starts_with("rollout-") && base.ends_with(".jsonl") {
                if let Some(sid) = crate::context_window::rollout_session_id(&path) {
                    ids.insert(sid);
                }
            }
        }
    }
    if ids.len() == 1 {
        ids.into_iter().next()
    } else {
        None
    }
}

/// Every open file's path for one pid: the pid module owns the per-platform
/// walks (LISTFDS+vnode on macOS, /proc symlinks on Linux); empty on any
/// failure - the oracle degrades, the spawn does not break.
fn open_file_paths(pid: i32) -> Vec<PathBuf> {
    Pid::try_from(i64::from(pid))
        .map(|p| p.open_file_paths())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_binds_only_the_thread_its_own_screen_shows() {
        let loaded: HashSet<String> = ["019a-mine", "019a-late"].map(String::from).into();
        // Another pane's thread is loaded and new; this screen does not show it.
        assert_eq!(shown_thread_id("Update available", &loaded), None);
        assert_eq!(
            shown_thread_id("resumed 019a-late\n  019a-mi\n  ne · model", &loaded),
            Some("019a-mine".to_string())
        );
        assert_eq!(
            status_line_value("[tui]\nstatus_line = [\"current-dir\", \"thread-id\"]"),
            r#"["thread-id","current-dir"]"#
        );
    }
}
