//! The `fno mux app` doors: an agent's drive surface for the fno-app
//! desktop app. The CLI resolves the binary the way the daemon lane
//! resolver (`fno_proto::lane`) resolves the daemon (env override, sibling
//! of the front door, PATH),
//! talks to a running app through the control file in the app's own
//! Application Support dir, and never launches a build: a missing binary
//! is a named refusal, not a compile.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cli_args::{AppOp, AppView};

/// The bare-group refusal: clap's missing-subcommand error names no operation,
/// and this group's guide lives behind the `fno whoami guide app` topic,
/// so the refusal is the one self-teaching surface.
pub fn bare_usage() -> String {
    "fno mux app: an operation word is required: open, show, focus, answer, approve, shot, state \
     or close. The full guide prints at `fno whoami guide app`."
        .to_string()
}

/// Where the fno-app binary is: the `--bin` flag first (an explicit
/// path is never second-guessed, so the caller refuses a flag that
/// names no file), then `FNO_APP_BIN` (the demo rig's variable, kept
/// as the fallback), then a sibling of the front door named `fno-app`,
/// then PATH. `None` means every door refuses naming the lookup order.
pub fn resolve_app_bin(flag: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = flag {
        return Some(p.to_path_buf());
    }
    if let Some(v) = std::env::var_os("FNO_APP_BIN") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(exe) = std::env::current_exe().ok() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("fno-app");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("fno-app"))
        .find(|p| p.is_file())
}

/// The named refusal when no binary answers the lookup. Points at the
/// app's own release line and the one legal way to produce a local binary (a
/// build needs a go; the door never builds).
fn missing_binary() -> i32 {
    eprintln!(
        "fno mux app: the fno-app binary was not found (a runnable $FNO_APP_BIN, \
         beside the front door, or PATH; `shot` also takes --bin). fno-app ships on its own \
         fno-app-v* release line, not with `fno update`; a local build needs an explicit go."
    );
    127
}

/// The macOS gate: the desktop app crate is macOS-only, so every door
/// refuses with that reason elsewhere.
fn require_macos(op: &str) -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    eprintln!("fno mux app {op}: fno-app is a macOS app; this host is not macOS.");
    false
}

/// The session the doors address: the flag, then the app's own default
/// chain (`FNO_SERVER`, then `default`), which the app resolves itself.
pub fn session_or_default(server: Option<&String>) -> String {
    server
        .cloned()
        .or_else(|| std::env::var("FNO_SERVER").ok())
        .unwrap_or_else(|| "default".to_string())
}

/// Dispatch one `mux app` operation. Each operation returns the process exit
/// code, so the caller is one `exit` away from the shell contract.
pub fn run(op: AppOp) -> i32 {
    match op {
        AppOp::Open(args) => open(&args.mode, args.focus.as_deref(), &args.common),
        AppOp::Show(args) => show(args.view, &args.common),
        AppOp::Focus(args) => focus(&args.agent, &args.common),
        AppOp::Answer(args) => answer(args.option, &args.common),
        AppOp::Approve(args) => approve(args.pr, args.repo.as_deref()),
        AppOp::Shot(args) => shot(&args),
        AppOp::State { json } => state(json.json),
        AppOp::Close { common } => close(&common),
    }
}

/// `mux app open`: launch fno-app attached to the session and print the
/// child pid, so the script that opened it can close it by pid (the
/// fleet rule: stop builds by pid, never by pattern).
fn open(mode: &Option<AppView>, focus: Option<&str>, common: &crate::cli_args::MuxCommon) -> i32 {
    if !require_macos("open") {
        return 2;
    }
    let Some(bin) = resolve_app_bin(None) else {
        return missing_binary();
    };
    let session = session_or_default(common.server.as_ref());
    if let Some(agent) = focus {
        // The focus row lands before the app starts, so its first poll
        // drains it; no launch flag to keep in sync with the app's argv.
        if let Err(e) = crate::app_control::append(
            &session,
            &crate::app_control::AppCommand::Focus {
                agent: agent.to_string(),
            },
        ) {
            eprintln!("fno mux app open: focus row failed: {e}");
        }
    }
    let mut cmd = Command::new(&bin);
    cmd.arg("--session").arg(&session);
    if let Some(view) = mode {
        cmd.arg("--mode").arg(view.as_spelling());
    }
    match cmd.spawn() {
        Ok(child) => {
            println!("pid={} session={}", child.id(), session);
            0
        }
        Err(e) => {
            eprintln!("fno mux app open: {} failed to launch: {e}", bin.display());
            1
        }
    }
}

/// `mux app show <view>`: switch the running app to the view over the
/// control channel. Refuses naming the session when no live app answers
/// the pid file: a row with nothing to read it would sit and fire at the
/// next launch instead.
fn show(view: AppView, common: &crate::cli_args::MuxCommon) -> i32 {
    if !require_macos("show") {
        return 2;
    }
    let session = session_or_default(common.server.as_ref());
    if running_app_pid(&session).is_none() {
        eprintln!(
            "fno mux app show: no fno-app runs for session {session}; open one with fno mux app open --server {session}"
        );
        return 3;
    }
    let cmd = crate::app_control::AppCommand::View {
        view: view.as_spelling().to_string(),
    };
    match crate::app_control::append(&session, &cmd) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fno mux app show: {e}");
            1
        }
    }
}

/// `mux app focus <agent>`: focus one agent row in the running app.
/// Refuses naming the session when no live app answers the pid file,
/// so a typo never silently lands a row nothing will read.
fn focus(agent: &str, common: &crate::cli_args::MuxCommon) -> i32 {
    if !require_macos("focus") {
        return 2;
    }
    let session = session_or_default(common.server.as_ref());
    let Some(_pid) = running_app_pid(&session) else {
        eprintln!(
            "fno mux app focus: no fno-app runs for session {session}; open one with fno mux app open --server {session}"
        );
        return 3;
    };
    let cmd = crate::app_control::AppCommand::Focus {
        agent: agent.to_string(),
    };
    match crate::app_control::append(&session, &cmd) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fno mux app focus: {e}");
            1
        }
    }
}

/// `mux app answer <option>`: pick option N on the pending question in the
/// running app, through the path a click on that row rides. Refuses naming
/// the session when no live app answers the pid file.
fn answer(option: u32, common: &crate::cli_args::MuxCommon) -> i32 {
    if !require_macos("answer") {
        return 2;
    }
    let session = session_or_default(common.server.as_ref());
    if running_app_pid(&session).is_none() {
        eprintln!(
            "fno mux app answer: no fno-app runs for session {session}; open one with fno mux app open --server {session}"
        );
        return 3;
    }
    let cmd = crate::app_control::AppCommand::Answer {
        option: option as usize,
    };
    match crate::app_control::append(&session, &cmd) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fno mux app answer: {e}");
            1
        }
    }
}

/// `mux app approve <pr> [--repo <slug>]`: post the person's GitHub APPROVED
/// review, the satisfier of config.review.human = ui. The command shells to
/// the gh CLI through the crate's bounded spawn seam, so GitHub's own rules
/// hold: an author cannot approve their own PR, and the refusal prints
/// verbatim. No macOS gate and no live-app check: the action is a GitHub
/// review post, not an app action, and the person may approve with the app
/// closed.
fn approve(pr: u64, repo: Option<&str>) -> i32 {
    let pr_text = pr.to_string();
    let mut argv: Vec<&str> = vec!["gh", "pr", "review", pr_text.as_str(), "--approve"];
    if let Some(slug) = repo {
        argv.push("--repo");
        argv.push(slug);
    }
    // A review post rides the network; 60s bounds a hung call the way the
    // setup probes bound an installer.
    match crate::setup_detect::bounded_for(&argv, std::time::Duration::from_secs(60)) {
        Ok(_) => {
            println!("approved pr {pr} via gh");
            0
        }
        Err(detail) => {
            eprintln!("fno mux app approve: {detail}");
            1
        }
    }
}

/// The pid of a live app instance for the session, from the app's own
/// pid file. `None` when the file is absent or its pid is dead; the
/// dead-pid file is cleaned up so the next open can write another one.
fn running_app_pid(session: &str) -> Option<u32> {
    let mut path = crate::app_control::support_dir()?;
    path.push(format!("fno-app-{session}.pid"));
    let text = std::fs::read_to_string(&path).ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    if pid_is_alive(pid) {
        Some(pid)
    } else {
        std::fs::remove_file(&path).ok();
        None
    }
}

/// Liveness by signal-0 probe: no pattern sweeps, only a pid the app
/// itself wrote to disk.
#[cfg(target_os = "macos")]
fn pid_is_alive(pid: u32) -> bool {
    // kill(pid, 0) via libc: signals nothing, reports existence.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(not(target_os = "macos"))]
fn pid_is_alive(_pid: u32) -> bool {
    false
}

/// The lean demo board the shot world seeds: priority lanes only, no
/// project scopes. The rig's registry rows stay rig-side (they read the
/// rig's invented usage and login stubs), so the app's shot paints the
/// board alone; a populated registry needs an envelope writer and is
/// recorded as the known v1 gap.
const SHOT_SEEDS: &[(&str, &str)] = &[
    ("p1", "Rate limit the checkout api per key"),
    ("p1", "Retry webhooks with backoff and a dead-letter queue"),
    ("p2", "Add an audit log for refunds"),
    ("p2", "Split the payments module out of the monolith"),
    ("p3", "Cache product search for 60 seconds"),
    ("p3", "Support Apple Pay on the checkout page"),
    ("p3", "Move image resizing to a queue worker"),
    ("p3", "Document the refund audit flow"),
];

/// The plan body every seeded demo node binds: ready frontmatter so the
/// bind derives the ready rung, and a one-wave Execution Strategy so the
/// wave stamp lands 1 and the Planning fold renders a wave cell.
const DEMO_PLAN_BODY: &str = r#"---
status: ready
kind: quick-plan
---

# {TITLE}

A seeded demo plan. The bind stamps its one wave, so the HQ board's
Planning fold renders the wave cell.

## Execution Strategy

```yaml
execution_mode: sequential
waves:
  - wave: 1
    mode: sequential
    name: demo wave
    difficulty: medium
    tasks: ['1']
tasks:
  - id: '1'
    title: {TITLE}
    verify: the seeded task is done when the board shows it
```
"#;

/// Identity keys the caller carried: left in, a child would join the
/// world's fresh store as the real session, or read the caller's own
/// config and bin overrides into the demo. Each world child strips them.
const WORLD_STRIP_KEYS: &[&str] = &[
    "FNO_CONFIG",
    "FNO_STATE_DIR",
    "FNO_HOME",
    "FNO_MUX_DIR",
    "FNO_AGENT_HOME",
    "FNO_CLAIMS_ROOT",
    "FNO_SERVER",
    "FNO_SESSION",
    "FNO_PANE",
    "FNO_OWNER_BIRTH",
    "FNO_BOARD_SCOPE",
    "FNO_APP_BIN",
    "FNO_AGENT_BIN",
    "FNO_BIN",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_SESSION_ID",
    "CLAUDECODE",
    "CLAUDECODE_SESSION_ID",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_COMPANION_SESSION_ID",
    "CODEX_COMPANION_TRANSCRIPT_PATH",
    "GEMINI_SESSION_ID",
    "OPENCODE_SESSION_ID",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_AGENT",
    "HERMES_SESSION_ID",
    "TARGET_SESSION_ID",
    "FNO_HARNESS_NAME",
    "FNO_HARNESS_SESSION_ID",
    "REX_SERVER",
    "REX_SESSION",
    "REX_BLOCK",
];

/// One throwaway world for the shot: the temp root and the world server
/// the app attaches to. Dropping kills the server by its captured pid
/// and removes the root, so every early return tears the world down.
/// A pane's keeper outlives the server by design, so the drop ends the
/// world's keepers first, found through the world's own mux dir.
struct ShotWorld {
    root: PathBuf,
    front: PathBuf,
    server: Option<std::process::Child>,
}

impl ShotWorld {
    fn new(root: PathBuf, front: &Path) -> Self {
        Self {
            root,
            front: front.to_path_buf(),
            server: None,
        }
    }
}

/// The world's config. It names the world's one machine: the Machines row
/// paints the config's display name, never the real host.
fn seed_world_config(root: &Path) -> bool {
    match std::fs::write(
        root.join(".fno/config.toml"),
        "[fleet]\nname = \"demo-host\"\n",
    ) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno mux app shot: the world config failed: {e}");
            false
        }
    }
}

/// One row of `mux pane keeper list --json`: the two pids a world's
/// teardown signals.
#[derive(serde::Deserialize)]
struct KeeperRow {
    keeper_pid: Option<u32>,
    child_pid: Option<u32>,
    stale: Option<String>,
}

/// The pids in a keeper listing, keeper first, then its child. A stale
/// row's child may be gone, and its number may name another process by
/// now, so only the keeper is signalled there.
fn keeper_pids(listing: &[u8]) -> Vec<u32> {
    let rows: Vec<KeeperRow> = serde_json::from_slice(listing).unwrap_or_default();
    rows.iter()
        .flat_map(|r| [r.keeper_pid, r.child_pid.filter(|_| r.stale.is_none())])
        .flatten()
        .collect()
}

impl Drop for ShotWorld {
    fn drop(&mut self) {
        // The listing reads the world's mux dir (FNO_MUX_DIR is pinned by
        // world_cmd), so it names only this world's keepers.
        let mut list = world_cmd(&self.root, &self.front);
        list.args(["mux", "pane", "keeper", "list", "--json"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        if let Ok(out) = list.spawn().and_then(|child| child.wait_with_output()) {
            for pid in keeper_pids(&out.stdout) {
                if let Ok(pid) = libc::pid_t::try_from(pid) {
                    // SAFETY: a plain signal to a pid the world's own keeper
                    // socket named; no memory is touched.
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
        if let Some(mut child) = self.server.take() {
            // The pid was captured at spawn: kill by pid, never a sweep.
            child.kill().ok();
            child.wait().ok();
        }
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// One child of the shot world: the front door or the app binary under
/// the world env. HOME and every state root point inside the temp root,
/// the frozen demo clock and host pin the frame's volatile strings, and
/// the caller's identity keys are stripped so nothing real joins the
/// demo store.
fn world_cmd(root: &Path, exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    // The strip runs BEFORE the world pins: an env_remove overrides an
    // earlier env for the same key, so the reverse order would strip the
    // world's own FNO_MUX_DIR and the server would fall back to the
    // state-layout default ($HOME/.fno/mux), one directory off from the
    // socket this door waits on.
    for key in WORLD_STRIP_KEYS {
        cmd.env_remove(key);
    }
    cmd.env("HOME", root)
        .env("FNO_MUX_DIR", root.join("mux"))
        .env("FNO_AGENT_HOME", root.join(".fno/agents"))
        .env("FNO_CLAIMS_ROOT", root.join("claimroot"))
        .env("FNO_DEMO_EPOCH", DEMO_EPOCH.to_string())
        .env("FNO_DEMO_HOST", "demo-host")
        .env("FNO_CLAUDE_PROJECTS_DIR", root.join("transcripts"))
        .env("FNO_OWNER_PID", std::process::id().to_string());
    // The transcript pin resolves through the cwd's project slug, so every
    // world child runs in the fake checkout the seed writes transcripts
    // for; without it the caller's own cwd slugs the lookup one dir off.
    cmd.current_dir(root.join("code/checkout"));
    cmd
}

/// Wait for the world server's socket, 30 s budget, 100 ms poll. The
/// budget holds 30 s because a cold bind under load measured past the
/// old 10 s (4 of 7 door runs failed it, every one in first position).
fn wait_for_socket(sock: &Path) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if sock.exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// The backlog idea door's JSON stdout, typed so the id read stays a
/// struct field (R1: parse once, no string-key reads).
#[derive(serde::Deserialize)]
struct IdeaSeedOut {
    id: Option<String>,
}

/// The frozen clock the shot world's app reads, in epoch seconds.
const DEMO_EPOCH: i64 = 1_794_096_000;

/// The demo chat session: the transcript file the seed writes and the
/// adopt seed registers, one uuid both sides name.
const DEMO_CHAT_SESSION: &str = "00000000-0000-4000-8000-000000000001";
/// The pi and omp demo session. Not the claude uuid: the transcript scan
/// returns the first file carrying a wanted uuid, so a shared one would
/// open the claude file.
const DEMO_PI_SESSION: &str = "00000000-0000-4000-8000-000000000002";
/// The seeded seats: harness rows with no local process. The census keeps
/// each alive on its live `worker:<name>` claim alone, and the status word
/// reads its transcript's age: two fresh files read `writing`, one two
/// hours old reads `quiet`. The handle is the first eight characters.
const DEMO_SEATS: [(&str, bool); 3] = [
    ("builder1-0000-4000-8000-000000000001", true),
    ("builder2-0000-4000-8000-000000000002", true),
    ("reviewer-0000-4000-8000-000000000003", false),
];

/// One front-door call in the world: true on success; a refusal or spawn
/// failure prints and returns false, so a half-seeded world never shoots.
/// `env` rides the child (the register door reads identity from the
/// environment); it lands after the world pins, so it wins.
fn world_step(root: &Path, front: &Path, what: &str, args: &[&str], env: &[(&str, &str)]) -> bool {
    let mut cmd = world_cmd(root, front);
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in env {
        cmd.env(key, value);
    }
    match cmd.spawn().and_then(|child| child.wait_with_output()) {
        Ok(out) if out.status.success() => true,
        Ok(out) => {
            eprintln!(
                "fno mux app shot: the {what} seed refused: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            false
        }
        Err(e) => {
            eprintln!("fno mux app shot: the {what} seed failed to run: {e}");
            false
        }
    }
}

/// Seed the world's graph through the front door's own backlog, one
/// deterministic mint per card. Any refusal tears the world down, so a
/// half-seeded board never shoots.
fn seed_world(root: &Path, front: &Path) -> Option<String> {
    let mut ids: Vec<String> = Vec::new();
    for (i, (prio, title)) in SHOT_SEEDS.iter().enumerate() {
        let mut cmd = world_cmd(root, front);
        cmd.args([
            "backlog",
            "idea",
            title,
            "-p",
            prio,
            "--difficulty",
            "medium",
            "--audience",
            "internal",
            "--why",
            "the demo world needs a populated board",
            "--done-means",
            "the board shows the seeded node",
        ])
        .env("FNO_DEMO_ID_SEED", format!("node-{}", i + 1))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
        match cmd.spawn().and_then(|child| child.wait_with_output()) {
            Ok(out) if out.status.success() => {
                if let Some(id) = serde_json::from_slice::<IdeaSeedOut>(&out.stdout)
                    .ok()
                    .and_then(|seed| seed.id)
                {
                    ids.push(id);
                }
            }
            Ok(out) => {
                eprintln!(
                    "fno mux app shot: the seed refused: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                return None;
            }
            Err(e) => {
                eprintln!("fno mux app shot: the seed failed to run: {e}");
                return None;
            }
        }
    }
    if ids.len() != SHOT_SEEDS.len() {
        eprintln!("fno mux app shot: a seed mint carried no id");
        return None;
    }
    // Bind a seeded one-wave plan to every node: the bind is the ready move
    // (the rung derives from the plan's frontmatter) and it stamps
    // waves_declared, so Next and Planning both paint. A ready move on a
    // plan-less node refuses, so the bind carries the promotion.
    let plans = root.join("plans");
    if std::fs::create_dir_all(&plans).is_err() {
        eprintln!(
            "fno mux app shot: the seed failed to write {}",
            plans.display()
        );
        return None;
    }
    for (i, (id, (_, title))) in ids.iter().zip(SHOT_SEEDS.iter()).enumerate() {
        let plan = plans.join(format!("demo-plan-{}.md", i + 1));
        let body = DEMO_PLAN_BODY.replace("{TITLE}", title);
        if std::fs::write(&plan, body).is_err() {
            eprintln!(
                "fno mux app shot: the seed failed to write {}",
                plan.display()
            );
            return None;
        }
        let bind = format!("plan_path={}", plan.display());
        if !world_step(
            root,
            front,
            "plan bind",
            &["backlog", "update", id, &bind],
            &[],
        ) {
            return None;
        }
    }
    ids.into_iter().next()
}

/// The marker env pair the register child carries: the ambient family's
/// marker, never a hardcoded one. world_cmd strips every session-marker
/// name in both tables from the child env before world_step adds the one
/// pair, so the child carries exactly one vendor marker and inherits
/// none. The one live contradiction source is the ambient harness stamp
/// and ancestry walk the child still sees, so the seat marker must name
/// that same family; any other family lands Ambiguous, exit 4. With no
/// ambient family, the walk names nothing and the shot's own first
/// marker is uncontended; with neither (a bare shell), the claude
/// marker resolves the same way.
fn seat_register_marker() -> String {
    let get = |name: &str| std::env::var(name).ok();
    if let Some(family) = crate::self_identity::resolve_session_harness_ambient() {
        if let Some((marker, _, _)) = crate::self_identity::present_markers(&get)
            .into_iter()
            .find(|(_, harness, _)| *harness == family)
        {
            return marker;
        }
        let found = crate::identity_markers::HARNESS_SESSION_MARKERS
            .iter()
            .chain(crate::identity_markers::LEGACY_HARNESS_SESSION_MARKERS.iter())
            .find(|(_, h)| *h == family)
            .map(|(marker, _)| *marker);
        if let Some(marker) = found {
            return marker.to_string();
        }
    }
    if let Some((marker, _harness, _value)) = crate::self_identity::present_markers(&get)
        .into_iter()
        .next()
    {
        return marker;
    }
    "CLAUDE_CODE_SESSION_ID".to_string()
}

/// Claim the first seeded node, adopt the chat session, and seat the
/// demo agents, so the board's Agents panel carries real rows. A seat
/// paints only when its registry row carries a live liveness oracle: a
/// live pid, a roster match, or a live `worker:<name>` claim. The demo
/// world has no process, so the register door mints process-less rows
/// whose oracle is the worker claim acquired below.
fn seed_fleet(root: &Path, front: &Path, node_id: &str) -> bool {
    let claim = world_step(
        root,
        front,
        "claim",
        &[
            "agent",
            "claim",
            "acquire",
            &format!("node:{node_id}"),
            "--holder",
            "demo-worker",
        ],
        &[],
    );
    let adopt = world_step(
        root,
        front,
        "adopt",
        &["agent", "registry", "adopt", DEMO_CHAT_SESSION],
        &[],
    );
    // The door resolves identity from harness session markers only, and
    // world_cmd strips every inherited marker name before world_step adds
    // the one seat pair, so the child carries exactly one vendor marker.
    // It must speak the ambient family, the one contradiction source the
    // strip cannot remove (the harness stamp and ancestry walk); any
    // other family lands Ambiguous, exit 4. The census's claim oracle is
    // harness-independent.
    let marker = seat_register_marker();
    let seats = DEMO_SEATS.iter().all(|&(session, fresh)| {
        // The seat name comes from the register door's own canonical_handle,
        // not a hand copy of its rule, so the worker claim key names the row
        // the register door mints.
        let seat_name = fno_agent::runtime::mail_sent_core::canonical_handle(session);
        seed_seat_transcript(root, session, fresh)
            && world_step(
                root,
                front,
                "register",
                &["agent", "registry", "register"],
                &[(marker.as_str(), session)],
            )
            && world_step(
                root,
                front,
                "seat claim",
                &[
                    "agent",
                    "claim",
                    "acquire",
                    &format!("worker:{seat_name}"),
                    "--holder",
                    "demo-worker",
                    "--ttl",
                    "24h",
                    "--pid-unavailable",
                ],
                &[],
            )
    });
    claim && adopt && seats
}

/// One seat's claude transcript in the world's projects dir. The status
/// word reads the file's age, so a stale seat's file is set two hours back.
fn seed_seat_transcript(root: &Path, session: &str, fresh: bool) -> bool {
    let dir = root
        .join("transcripts")
        .join(crate::ui::transcript_tail::claude_project_slug(
            &root.join("code/checkout"),
        ));
    let user = serde_json::json!({"type": "user", "uuid": "u1",
        "message": {"role": "user", "content": "Pick up the next node."}, "sessionId": session});
    let assistant = serde_json::json!({"type": "assistant", "uuid": "a1",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "On it."}]}, "sessionId": session});
    let path = dir.join(format!("{session}.jsonl"));
    let written = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, format!("{user}\n{assistant}\n")))
        .and_then(|()| {
            if fresh {
                return Ok(());
            }
            let aged = std::time::SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(2 * 3600))
                .unwrap_or(std::time::UNIX_EPOCH);
            std::fs::File::options()
                .write(true)
                .open(&path)?
                .set_modified(aged)
        });
    if let Err(e) = written {
        eprintln!("fno mux app shot: the seat transcript seed failed: {e}");
        return false;
    }
    true
}

/// The demo questions in the world's journal: five open asks of different
/// ages and two the fold answered minutes ago, so the board, the For-you
/// rail, the Inbox and the answer sheet all paint real rows. The FILE is
/// the contract: the shape the event store writes.
fn seed_question(root: &Path) -> bool {
    // The app's clock reads the demo epoch, so the asks stamp from it and
    // their ages paint. The answered fold keeps a row 15 minutes by the
    // wall clock, so the answers stamp from real time.
    let epoch = chrono::DateTime::from_timestamp(DEMO_EPOCH, 0).unwrap_or_default();
    let ts = |secs: i64| (epoch - chrono::Duration::seconds(secs)).to_rfc3339();
    let wall = |secs: i64| (chrono::Utc::now() - chrono::Duration::seconds(secs)).to_rfc3339();
    let ask = |secs: i64, id: &str, q: &str, body: &str, asker: &str, node: &str, extra: &str| {
        format!(
            r#"{{"ts":"{}","type":"operator_question","source":"rust","data":{{"question_id":"{id}","question":"{q}\n{body}","ask":"{body}","asker":"{asker}"{node}{extra},"blocks":[]}}}}"#,
            ts(secs),
            node = if node.is_empty() {
                String::new()
            } else {
                format!(r#","node":"{node}""#)
            },
        )
    };
    let answer = |secs: i64, id: &str, words: &str| {
        format!(
            r#"{{"ts":"{}","type":"attention_answer","source":"daemon","data":{{"item_id":"{id}","sink":"mux","words":"{words}","superseded":false}}}}"#,
            wall(secs)
        )
    };
    let rows = [
        ask(6 * 3600, "q-demo-0005", "Record the external-review demo for the retro?", "The retro wants a recording of the external review pass.", "philip", "x-dddd", ""),
        ask(4 * 3600, "q-demo-0004", "Should the launch composer complete opencode skills?", "The composer completes claude skills today.", "sol", "x-cccc", ""),
        ask(3600, "q-demo-0003", "Renumber the 62 stuck queue items?", "The queue holds 62 items under stale numbers.", "gus", "x-bbbb", ""),
        ask(18 * 60, "q-demo-0002", "Flip fno-demo public now, or audit first?", "The demo repo is ready; the audit has not run.", "wren", "x-aaaa", ""),
        ask(12, "q-demo-0001", "Owner merge for PR 379?", "The tier keeper holds slot 2 and 379 is green and base-current. Fire the merge command now, or hold for the Tuesday board?", "sol", "",
            r#","options":[{"text":"Merge now","next":"Green, base-current, and the keeper holds the slot."},{"text":"Tuesday board slot","next":"PR 351 lands first, then 289 boards once."},{"text":"Hold for dispatch review","next":"Wait for the approve due 2026-11-23."}],"context":{"recommendation":{"option":1,"why":"Green, base-current, and the keeper holds the slot."}},"subject":"pr-379-merge""#),
        ask(40 * 60, "q-demo-0007", "Send the old-product balance to the archive?", "The old product's balance sheet has no reader.", "gus", "", ""),
        ask(30 * 60, "q-demo-0006", "May a PR merge when no CI run is green?", "A PR with every run cancelled reads not red.", "sol", "", ""),
        answer(9 * 60, "q-demo-0007", "archived to attic/"),
        answer(3 * 60, "q-demo-0006", "no, hold and watch"),
    ];
    match std::fs::write(root.join(".fno/questions.jsonl"), rows.join("\n") + "\n") {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno mux app shot: the question seed failed to write: {e}");
            false
        }
    }
}

/// The turn that leaves an ask-the-user call open: the agent's lead-in
/// text, then an `AskUserQuestion` tool use with no result after it. With
/// `long`, the first option is long enough to wrap.
fn ask_rows(long: bool) -> String {
    let first = if long {
        "Stop hook only: post the all-stop through the target stop hook when the loop ends, so the announcement lands in this session's transcript and nowhere else. (Recommended)"
    } else {
        "Stop hook only: post the all-stop when this session's loop ends (Recommended)"
    };
    let input = serde_json::json!({"questions": [{
        "header": "Land",
        "question": "Where should the all-stop announcement land?",
        "multiSelect": false,
        "options": [
            {"label": first, "description": "Posts once at loop end, in this session's transcript. The HQ feed stays quiet."},
            {"label": "HQ feed only: broadcast the all-stop to every agent on the fleet", "description": "Every agent on the fleet reads it at once. This session's transcript carries no line."},
            {"label": "Both: the stop hook post at loop end and the HQ feed broadcast", "description": "The transcript and the fleet both carry it. The announcement lands twice."}
        ]
    }]});
    let text = serde_json::json!({
        "parentUuid": null, "isSidechain": false, "type": "assistant", "uuid": "a3",
        "message": {"id": "m3", "role": "assistant", "content": [{"type": "text",
            "text": "The stop hook reads the intent tag, but the all-stop branch returns before the announcement fires. Pick where it lands and I will wire it."}]},
        "sessionId": "00000000-0000-4000-8000-000000000001"
    });
    let call = serde_json::json!({
        "parentUuid": null, "isSidechain": false, "type": "assistant", "uuid": "a4",
        "message": {"id": "m4", "role": "assistant", "content": [{"type": "tool_use",
            "id": "toolu_ask", "name": "AskUserQuestion", "input": input}]},
        "sessionId": "00000000-0000-4000-8000-000000000001"
    });
    format!("{text}\n{call}\n")
}

/// The raw row a finished background task leaves in a claude transcript:
/// a plain user row whose text is a task-notification block, which the
/// chat folds to its summary line.
fn notice_row() -> String {
    let text = "<task-notification>\n<task-id>bhd3bt724</task-id>\n<output-file>/tmp/fno-shot-out</output-file>\n<status>completed</status>\n<summary>Background command \"cargo build\" completed (exit code 0)</summary>\n</task-notification>";
    let row = serde_json::json!({
        "parentUuid": null, "isSidechain": false, "type": "user", "uuid": "u3",
        "message": {"role": "user", "content": text},
        "sessionId": "00000000-0000-4000-8000-000000000001"
    });
    format!("{row}\n")
}

/// A claude-shaped transcript in the world's projects dir, so the chat
/// view renders a conversation. The FILE is the contract: rows carry
/// type + message.content like the real transcripts the server reads.
fn seed_transcript(
    root: &Path,
    ask: Option<&str>,
    notice: bool,
    chat_harness: Option<&str>,
) -> bool {
    // The dir name is the project slug of the world children's cwd
    // (world_cmd pins them to code/checkout); that is the only name the
    // newest-lookup can find.
    let dir = root
        .join("transcripts")
        .join(crate::ui::transcript_tail::claude_project_slug(
            &root.join("code/checkout"),
        ));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("fno mux app shot: the transcript seed failed to create its dir: {e}");
        return false;
    }
    let session = DEMO_CHAT_SESSION;
    let rows = concat!(
        r#"{"parentUuid":null,"isSidechain":false,"type":"user","uuid":"u1","message":{"role":"user","content":"What does the shot door build?"},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
        r#"{"parentUuid":null,"isSidechain":false,"type":"assistant","uuid":"a1","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"It builds a throwaway mux world, seeds it, opens a one-percent-alpha window above every normal window, and hands the buffer to the capture tool."}]},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
        r#"{"parentUuid":null,"isSidechain":false,"type":"user","uuid":"u2","message":{"role":"user","content":"And the offscreen proof?"},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
        r#"{"parentUuid":null,"isSidechain":false,"type":"assistant","uuid":"a2","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"Frontmost identical across the three reads, no keystrokes, no Dock bounce, and the frame lands. The window composites invisible the whole time."}]},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
        r#"{"parentUuid":null,"isSidechain":false,"type":"assistant","uuid":"a3","message":{"id":"m3","role":"assistant","content":[{"type":"thinking","thinking":"The fold needs a row that carries text, so the chevron has something to open and the body holds this sentence."},{"type":"text","text":"The thinking row above carries text, so its fold opens."}]},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
        r#"{"parentUuid":null,"isSidechain":false,"type":"assistant","uuid":"a4","message":{"id":"m4","role":"assistant","content":[{"type":"redacted_thinking"},{"type":"text","text":"A redacted block carries no text, so no fold paints at all."}]},"sessionId":"00000000-0000-4000-8000-000000000001"}"#,
        "\n",
    );
    let rows = match ask {
        Some(kind) => format!("{rows}{}", ask_rows(kind == "overflow")),
        None => rows.to_string(),
    };
    let rows = if notice {
        format!("{rows}{}", notice_row())
    } else {
        rows
    };
    if let Err(e) = std::fs::write(dir.join(format!("{session}.jsonl")), rows) {
        eprintln!("fno mux app shot: the transcript seed failed to write: {e}");
        return false;
    }
    chat_harness.is_none_or(|harness| seed_chat_harness(root, harness))
}

fn seed_chat_harness(root: &Path, harness: &str) -> bool {
    use serde_json::json;
    let (dir, filename, rows) = match harness {
        "footnote" => {
            let records = [
                (
                    "header",
                    json!({"session_id": DEMO_PI_SESSION, "harness": "footnote", "cwd": "/demo"}),
                ),
                (
                    "user_input",
                    json!({"text": "Review the demo notes.", "origin": "operator"}),
                ),
                (
                    "model_response",
                    json!({"content": [
                        {"type": "thinking", "thinking": "Read the notes before drawing a conclusion."},
                        {"type": "text", "text": "I will check the demo notes and the missing file."}
                    ]}),
                ),
                (
                    "tool_call",
                    json!({"tool_call_uid": "read-notes", "name": "Read", "input": {"file_path": "notes.txt"}}),
                ),
                (
                    "tool_result",
                    json!({"tool_call_uid": "read-notes", "is_error": false, "model_text": "The demo notes are ready for review."}),
                ),
                (
                    "tool_call",
                    json!({"tool_call_uid": "read-missing", "name": "Read", "input": {"file_path": "missing.txt"}}),
                ),
                (
                    "tool_result",
                    json!({"tool_call_uid": "read-missing", "is_error": true, "model_text": "File not found: missing.txt"}),
                ),
                ("terminal", json!({"state": "done"})),
            ];
            let rows = records
                .into_iter()
                .enumerate()
                .map(|(seq, (kind, data))| {
                    json!({"v": 1, "seq": seq, "id": format!("demo-{seq}"),
                    "ts": "2026-11-08T00:00:00.000Z", "session_id": DEMO_PI_SESSION,
                    "type": kind, "data": data})
                    .to_string()
                        + "\n"
                })
                .collect::<String>();
            (
                root.join(".fno/sessions/demo"),
                format!("{DEMO_PI_SESSION}.jsonl"),
                rows,
            )
        }
        "agy" => return seed_agy(root),
        _ => return seed_pi_family(root, harness),
    };
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(filename), rows)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno mux app shot: the {harness} transcript seed failed: {e}");
            false
        }
    }
}

/// An agy conversation in the world's own HOME: a message, thinking, a
/// reply, one tool that works and one that fails.
fn seed_agy(root: &Path) -> bool {
    let dir = root
        .join(".gemini/antigravity-cli/brain")
        .join(DEMO_PI_SESSION)
        .join(".system_generated/logs");
    let rows = concat!(
        r#"{"step_index":0,"type":"USER_INPUT","status":"DONE","created_at":"2026-11-24T10:00:00Z","content":"<USER_REQUEST>\nReview the demo notes and the changelog.\n</USER_REQUEST>"}"#,
        "\n",
        r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-24T10:00:02Z","thinking":"Read both files before drawing a conclusion.","content":"I will read the notes and the changelog.","tool_calls":[{"name":"view_file","args":{"AbsolutePath":"/shot/notes.txt"}},{"name":"view_file","args":{"AbsolutePath":"/shot/CHANGELOG.md"}}]}"#,
        "\n",
        r#"{"step_index":2,"type":"VIEW_FILE","status":"DONE","created_at":"2026-11-24T10:00:03Z","content":"The demo notes are ready for review."}"#,
        "\n",
        r#"{"step_index":3,"type":"ERROR_MESSAGE","status":"DONE","created_at":"2026-11-24T10:00:03Z","content":"File not found: /shot/CHANGELOG.md"}"#,
        "\n",
        r#"{"step_index":4,"type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-24T10:00:05Z","content":"The notes are ready. There is **no changelog** yet, so add one before release."}"#,
        "\n",
    );
    match std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join("transcript_full.jsonl"), rows))
    {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno mux app shot: the agy transcript seed failed: {e}");
            false
        }
    }
}

/// A pi or omp session file in the world's own HOME, where the server's
/// transcript scan looks. omp writes a title slot before the header.
fn seed_pi_family(root: &Path, harness: &str) -> bool {
    let dir = root
        .join(format!(".{harness}/agent/sessions"))
        .join("--shot--");
    let lead = if harness == "omp" {
        "{\"title\":\"shot\"}\n"
    } else {
        ""
    };
    let rows = format!(
        "{lead}{}",
        concat!(
            r#"{"type":"session","version":3,"id":"00000000-0000-4000-8000-000000000002","timestamp":"2026-11-24T10:00:00.000Z","cwd":"/shot"}"#,
            "\n",
            r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2026-11-24T10:00:01.000Z","message":{"role":"user","content":"Which files does the shot door touch?"}}"#,
            "\n",
            r#"{"type":"message","id":"e2","parentId":"e1","timestamp":"2026-11-24T10:00:02.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"List the two files first."},{"type":"text","text":"Two files. I will read them."},{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls crates/fno/src/mux"}}]}}"#,
            "\n",
            r#"{"type":"message","id":"e3","parentId":"e2","timestamp":"2026-11-24T10:00:03.000Z","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{"type":"text","text":"app_cli.rs\nserver.rs"}],"isError":false}}"#,
            "\n",
            r#"{"type":"message","id":"e4","parentId":"e3","timestamp":"2026-11-24T10:00:04.000Z","message":{"role":"assistant","content":[{"type":"text","text":"The door lives in app_cli.rs. The server it shoots lives in server.rs."}]}}"#,
            "\n",
        )
    );
    let file = dir.join(format!("2026-11-24T10-00-00-000Z_{DEMO_PI_SESSION}.jsonl"));
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(file, rows)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno mux app shot: the {harness} transcript seed failed: {e}");
            false
        }
    }
}

/// The shot world's empty directory tree and config, rooted under /tmp.
/// macOS hands getcwd the physical path (/private/tmp), and the chat pin
/// slugs that cwd to find the seed, so the root comes back canonical or
/// every pin lands one symlink off the seed.
fn shot_world(front: &Path) -> Option<ShotWorld> {
    let root = std::path::Path::new("/tmp").join(format!("fno-shot-world-{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    let mut world = ShotWorld::new(root, front);
    for dir in [
        "mux",
        ".fno/agents",
        "code/checkout",
        "claimroot/.fno/claims",
        "transcripts",
    ] {
        if let Err(e) = std::fs::create_dir_all(world.root.join(dir)) {
            eprintln!("fno mux app shot: the world dir failed: {e}");
            return None;
        }
    }
    world.root = std::fs::canonicalize(&world.root).unwrap_or_else(|_| world.root.clone());
    if !seed_world_config(&world.root) {
        return None;
    }
    Some(world)
}

/// The binary `shot` runs: an explicit `--bin` must name a file (it never
/// falls through to another binary), else the shared lookup order. Prints
/// the refusal and returns `None` when nothing answers.
fn shot_bin(flag: Option<&str>) -> Option<PathBuf> {
    if let Some(f) = flag {
        if !Path::new(f).is_file() {
            eprintln!("fno mux app shot: --bin {f} is not a file");
            return None;
        }
    }
    let bin = resolve_app_bin(flag.map(Path::new));
    if bin.is_none() {
        missing_binary();
    }
    bin
}

/// `mux app shot`: one offscreen demo frame as a png, from a world this
/// door builds, seeds, shoots and tears down. The world never touches
/// the caller's own state: its own HOME, mux dir, agents home and graph
/// store, all under /tmp (a socket path must stay under 104 bytes on
/// macOS), and every child strips the caller's identity keys.
fn shot(args: &crate::cli_args::AppShotArgs) -> i32 {
    let (out, theme, find, mode, ask) = (
        args.out.as_str(),
        args.theme.as_str(),
        args.find.as_deref(),
        args.mode,
        args.ask.as_deref(),
    );
    if !require_macos("shot") {
        return 2;
    }
    let Some(bin) = shot_bin(args.bin.as_deref()) else {
        return 127;
    };
    let Ok(front) = std::env::current_exe() else {
        eprintln!("fno mux app shot: the front door's own path is unreadable");
        return 1;
    };
    // Absolutize the out path before the app chdirs into its theme pin:
    // a relative --out would resolve inside the pin dir and die with it.
    let out_abs = std::path::absolute(out).unwrap_or_else(|_| PathBuf::from(out));
    let Some(mut world) = shot_world(&front) else {
        return 1;
    };
    let mut server_cmd = world_cmd(&world.root, &front);
    server_cmd
        .env("SHELL", "/bin/sh")
        .env("PS1", "demo$ ")
        .args(["mux", "server", "--server", "default"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    world.server = match server_cmd.spawn() {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!("fno mux app shot: the world server failed to start: {e}");
            return 1;
        }
    };
    if !wait_for_socket(&world.root.join("mux/default.sock")) {
        eprintln!("fno mux app shot: the world server never opened its socket");
        return 1;
    }
    let Some(first_node) = seed_world(&world.root, &front) else {
        return 1;
    };
    // The transcript lands first: the adopt seed reads it as evidence.
    let transcript = seed_transcript(&world.root, ask, args.notice, args.chat_harness.as_deref());
    let fleet = seed_fleet(&world.root, &front, &first_node);
    let question = seed_question(&world.root);
    if !(transcript && fleet && question) {
        return 1;
    }
    // The world is this door's own, so the shot may drive it: its attach
    // opens the world's one workspace, whose shell the overlays type into.
    let mut cmd = world_cmd(&world.root, &bin);
    cmd.arg("--shot")
        .arg("--shot-out")
        .arg(&out_abs)
        .arg("--shot-theme")
        .arg(theme)
        .args(["--session", "default", "--shot-own-world"]);
    if args.sheet {
        cmd.arg("--shot-sheet");
    }
    if args.cmd {
        cmd.arg("--shot-cmd");
    }
    if let Some(view) = mode {
        cmd.arg("--shot-mode").arg(view.as_spelling());
        if matches!(view, AppView::Chat) {
            // The seeded session id, not `newest`: newest resolves inside
            // the cwd's project dir, and the shot world's transcript lives
            // in its own demo-project root the pin cwd never matches.
            match args.chat_harness.as_deref() {
                Some(harness) => cmd
                    .arg("--chat")
                    .arg(format!("{harness}:{DEMO_PI_SESSION}")),
                None => cmd.arg("--chat").arg(DEMO_CHAT_SESSION),
            };
        }
    }
    for (flag, value) in [
        ("--shot-find", find),
        ("--shot-tap", args.tap.as_deref()),
        ("--shot-ui", args.ui.as_deref()),
        ("--shot-settings", args.settings.as_deref()),
        ("--shot-keys", args.keys.as_deref()),
        ("--shot-size", Some(args.size.as_str())),
        ("--shot-hq", args.hq.as_deref()),
        ("--shot-agents", args.agents.as_deref()),
        ("--shot-mail", args.mail.as_deref()),
    ] {
        if let Some(value) = value {
            cmd.arg(flag).arg(value);
        }
    }
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno mux app shot: {} failed to run: {e}", bin.display());
            1
        }
    }
}

/// The state file mirror: what the app writes on quit, typed so the door
/// prints a validated doc instead of echoing file bytes. Unknown or extra
/// fields stay out of the printed doc; `pinned` prints verbatim because
/// the session-key shape is the app crate's to evolve.
#[derive(serde::Deserialize, serde::Serialize)]
struct SavedStateMirror {
    version: u32,
    view: String,
    bounds: SavedBoundsMirror,
    #[serde(default)]
    pinned: Option<serde_json::Value>,
    agents_open: bool,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct SavedBoundsMirror {
    mode: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// `mux app state`: read the app's saved window state as JSON. A missing
/// or corrupt file prints a JSON null and exits 0, mirroring the app's
/// own read of damaged state (a damaged file opens the default window,
/// it never refuses to launch).
fn state(_json: bool) -> i32 {
    // The flag is accepted for script compatibility; JSON is the one
    // output shape either way.
    let Some(path) = crate::app_control::state_path() else {
        println!("null");
        return 0;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            println!("null");
            return 0;
        }
    };
    match serde_json::from_str::<SavedStateMirror>(&text) {
        Ok(s) => match serde_json::to_string_pretty(&s) {
            Ok(out) => {
                println!("{out}");
                0
            }
            Err(e) => {
                eprintln!("fno mux app state: encode failed: {e}");
                1
            }
        },
        Err(_) => {
            println!("null");
            0
        }
    }
}

/// `mux app close`: ask the running app to quit; exits 0 without
/// writing when none runs, so a stale Quit can never fire at the next
/// launch.
fn close(common: &crate::cli_args::MuxCommon) -> i32 {
    let session = session_or_default(common.server.as_ref());
    if running_app_pid(&session).is_none() {
        return 0;
    }
    match crate::app_control::append(&session, &crate::app_control::AppCommand::Quit) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fno mux app close: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_shot_seeds_reach_the_real_chat_readers() {
        use crate::chat_events::{ChatRoots, SessionReader};
        use crate::proto::chat_event::{ChatBody, SessionKey};
        let dir = tempfile::tempdir().unwrap();
        for harness in ["footnote"] {
            assert!(seed_transcript(dir.path(), None, false, Some(harness)));
            let roots = ChatRoots {
                transcripts: vec![dir.path().join(".fno/sessions")],
                opencode_stores: Vec::new(),
            };
            let key = SessionKey {
                harness: harness.into(),
                session_id: DEMO_PI_SESSION.into(),
                subagent: None,
            };
            let events = SessionReader::open(&key, &roots, 0)
                .unwrap()
                .poll()
                .unwrap();
            let bodies: Vec<_> = events.into_iter().map(|event| event.body).collect();

            assert!(bodies
                .iter()
                .any(|body| matches!(body, ChatBody::UserMessage { .. })));
            assert!(bodies
                .iter()
                .any(|body| matches!(body, ChatBody::TextDelta { .. })));
            assert!(bodies
                .iter()
                .any(|body| matches!(body, ChatBody::ThinkingDelta { .. })));
            assert_eq!(
                bodies
                    .iter()
                    .filter(|body| matches!(body, ChatBody::ToolCalled { .. }))
                    .count(),
                2
            );
            for expected in [true, false] {
                assert!(bodies.iter().any(
                    |body| matches!(body, ChatBody::ToolFinished { ok, .. } if *ok == expected)
                ));
            }
        }
    }

    #[test]
    fn notice_seed_ends_the_transcript_on_a_task_notification_row() {
        let root = std::env::temp_dir().join(format!("fno-notice-seed-{}", std::process::id()));
        assert!(seed_transcript(&root, None, true, None));
        let slug = crate::ui::transcript_tail::claude_project_slug(&root.join("code/checkout"));
        let file = root
            .join("transcripts")
            .join(slug)
            .join(format!("{DEMO_CHAT_SESSION}.jsonl"));
        let body = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_dir_all(&root).ok();
        let last: serde_json::Value = serde_json::from_str(body.lines().last().unwrap()).unwrap();
        assert_eq!(last.pointer("/type").and_then(|v| v.as_str()), Some("user"));
        let text = last
            .pointer("/message/content")
            .and_then(|v| v.as_str())
            .unwrap();
        assert!(text.starts_with("<task-notification>"), "{text}");
        assert!(text.contains("<summary>"), "{text}");
    }

    #[test]
    fn world_children_never_inherit_a_real_state_root() {
        let cmd = world_cmd(Path::new("/tmp/fno-world-probe"), Path::new("fno"));
        let envs: Vec<_> = cmd.get_envs().collect();
        for key in ["FNO_STATE_DIR", "FNO_HOME"] {
            assert!(
                envs.iter().any(|(k, v)| *k == key && v.is_none()),
                "{key} must be stripped from the world env"
            );
        }
    }

    #[test]
    fn keeper_listing_names_the_keeper_and_its_child_and_skips_gaps() {
        let listing = br#"[{"keeper_pid":10,"child_pid":11},{"keeper_pid":12,"child_pid":null},{"keeper_pid":13,"child_pid":14,"stale":"child pid 14 is gone"},{"socket":"x"}]"#;
        assert_eq!(keeper_pids(listing), vec![10, 11, 12, 13]);
        assert!(keeper_pids(b"not json").is_empty());
    }

    #[test]
    fn the_bin_flag_wins_over_the_env_override() {
        let flag = Path::new("/tmp/fno-app-flag-probe");
        assert_eq!(resolve_app_bin(Some(flag)), Some(flag.to_path_buf()));
    }

    #[test]
    fn session_resolution_prefers_flag_then_env_then_default() {
        // No env, no flag: the app's own default chain answers.
        unsafe { std::env::remove_var("FNO_SERVER") };
        assert_eq!(session_or_default(None), "default");
        assert_eq!(session_or_default(Some(&"demo".to_string())), "demo");
    }
}
