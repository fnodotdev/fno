//! The daemon and worker process entries, callable in process (wave 2 of the
//! one-binary fold). Each body moved verbatim out of its `[[bin]]`
//! target, so the argv contract, the SIGTERM unmask and the worker's SIGHUP
//! ignore are byte-for-byte what the bins ran. Two callers dispatch here:
//! fno's `main` for the nested `agent internal runtime` spellings and the
//! one-release `fno-agent-daemon` / `fno-agent-worker` argv[0] aliases, and
//! the bins themselves, which are thin mains until wave 4 retires them.
//! A lane owns its process: every refusal path exits the process directly,
//! exactly as the bin did.
//!
//! Daemon usage:
//! ```text
//! fno-agent-daemon                    # start (foreground); lazy-exits when idle
//! fno-agent-daemon --home <dir>       # name the home in argv; must agree with
//!                                      # FNO_AGENT_HOME or the daemon refuses
//! fno-agent-daemon --help             # usage on stdout, exit 0 (help walk)
//! ```
//! Any other daemon argv refuses (exit 2) before the runtime builds: the
//! daemon takes no subcommands, so a hook probe hop that fell back to
//! current_exe cannot boot a resident daemon wearing the hop's argv. The
//! client lazy-starts the daemon detached on first need; running it directly
//! is for debugging.
//!
//! Worker lanes, all caller-built (humans never type them):
//! - `--keeper` (alias `--pane`): owns a hosted child's pty master in its
//!   own process (setsid'd, SIGHUP-immune), so the child outlives whatever
//!   launched it and a fresh mux server re-adopts a pane instead of
//!   re-spawning it. This is the lane retired at G4 and restored once the
//!   crashes it predicted kept biting; the undo its deleted module doc
//!   named was the "supervisor fd-keeper".
//! - `--stream`: the claude stream-json adoption lane.
//! - `--store-keeper`: owns one graph file, serves reads and locked
//!   mutations over its own socket, and outlives the daemon the same way
//!   the pane keeper does.
//! - `--store-exec`: serves ONE store request on stdin/stdout and exits,
//!   so a client that must not leave a resident process behind (the leak
//!   shape recorded 2026-09-17: a keeper grows with requests served) still
//!   gets the full dispatch.
//! - `--law-exec` / `--law-exec-arg`: one law-door request on stdin or
//!   argv, the door's own answer and exit code out. The front's
//!   `fno inbox decisions` commands spawn these until the law lane folds
//!   onto the twin-pinned edge.
//! - `--mcp-exec`: the MCP channel family's process door: `send` routes
//!   one stdin envelope to a registered channel, `status` prints the
//!   sidecar status JSON, `serve` runs the per-session stdio channel
//!   server, `sidecar` runs the per-user sidecar daemon the client
//!   lazy-starts.
//! - `--paths-exec`: one `config paths` command argv, the command's code
//!   out.
//! - `--footnote-host <spec> <socket> <name>`: holds one fnh session open
//!   over ACP stdio and serves it on a unix socket.
//! - `--opencode-turn <spec>`: drives one opencode serve-thread turn over
//!   HTTP and answers its permission asks through the fnod ladder until
//!   the session goes idle.
//! - `--muse-host <spec> <socket> <name>`: the same for one Muse session
//!   over MSP (`muse serve`).
//!
//! The worker ignores SIGHUP so a stray hangup (e.g. the controlling
//! terminal going away) cannot take it - and therefore the PTY child -
//! down. Outlasting the daemon is the whole point.

use crate::daemon::{run, DaemonOptions};
use crate::paths::AgentsHome;
use crate::pid::Pid;
use crate::stream_worker::{self, SessionClaim, StreamWorkerConfig};
use std::path::PathBuf;
use std::time::Duration;

/// The daemon entry: same argv, same refusals, same signals as the bin.
pub fn daemon_main(args: Vec<String>) {
    nano_zone_off();
    crate::chokepoint_events::install();
    // `version [--json]`: report the baked-in build rev so `fno doctor update` can
    // verify this bin is the SAME build as its triad siblings, not just present.
    // Execs cheaply and returns without touching a running daemon or the runtime.
    if matches!(
        args.first().map(String::as_str),
        Some("version" | "-V" | "--version")
    ) {
        crate::version::print_version(crate::json_output::requested(&args));
        return;
    }

    // `--help` answers with usage on stdout and exit 0. The runtime lane is a
    // menu leaf now (`fno agent internal runtime daemon`), and the help walk
    // holds every listed leaf to answer --help with exit 0; every other argv
    // still refuses below, before the runtime builds.
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("usage: fno-agent-daemon [--home <dir>] | version [--json]");
        println!(
            "       fno agent internal runtime daemon  (the same entry, in process from the fno image)"
        );
        std::process::exit(0);
    }

    // Any argv the daemon does not own is a caller that resolved this binary
    // by mistake (a hook probe hop execed `fno-agent-daemon pr-worktree`;
    // the old silent ignore booted a full resident daemon with that argv).
    // Refuse before the runtime builds, with the usage beside the cause.
    let (home_arg, unknown) = parse_daemon_args(&args);
    if let Some(bad) = unknown {
        eprintln!("usage: fno-agent-daemon [--home <dir>] | version [--json]");
        eprintln!(
            "fno-agent-daemon: unknown argument {bad:?}; the daemon takes no subcommands \
             (client doors live in fno-agent) - refusing to start"
        );
        std::process::exit(2);
    }

    // A hold is a clean exit: launchd's KeepAlive relaunches only a failed one.
    if let Some(hold) = crate::hold_marker::read_hold(&crate::paths::AgentsHome::from_env()) {
        eprintln!("fno-agent-daemon: not starting; {}", hold.refusal());
        return;
    }

    // Debug breadcrumbs: with `debug = true` the start names the log.
    crate::runtime::daemon_debug::startup(crate::paths::AgentsHome::from_env().root());

    // Test harnesses may launch children with SIGTERM blocked. The daemon owns
    // its SIGTERM listener below, so do not inherit a mask that makes graceful
    // shutdown permanently pending.
    #[cfg(unix)]
    // SAFETY: set is a stack-local zeroed sigset_t that only sigemptyset,
    // sigaddset and pthread_sigmask touch; no pointer escapes the block.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
    }

    // SIGHUP, SIGINT and SIGQUIT have no graceful arm and kill the process
    // with no trace. Name the signal on stderr, then die the way the default
    // action would. SIGKILL cannot be caught; SIGTERM logs from the loop.
    #[cfg(unix)]
    // SAFETY: libc::signal installs log_fatal_signal, an extern "C" fn with
    // no captures; the double cast matches the sighandler_t ABI.
    unsafe {
        for sig in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT] {
            libc::signal(sig, log_fatal_signal as *const () as libc::sighandler_t);
        }
    }

    // Env mutation is only sound while the process is single-threaded: fill
    // the build-dir env before the runtime below spawns threads, so the heal
    // lane's `fno doctor update` and every other child inherits it even when
    // the daemon's parent passed no value. Only a footnote-checkout cwd
    // earns the fill; a daemon started from a foreign repo keeps its
    // children's build env untouched (the install path re-resolves its own
    // value). The daemon starts no sccache server: the rustc wrapper's own
    // client does, with the fleet cache env the wrapper exports.
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    crate::cargo_build_dirs::fill_build_dir_env(&cwd);
    crate::cargo_build_dirs::fill_sccache_env(&cwd);

    // A failed daemon must surface a non-zero exit and a clear stderr line; it
    // must never panic silently (Silent-Failure-Hunter posture).
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fno-agent-daemon: cannot build tokio runtime: {e}");
            std::process::exit(1);
        }
    };

    // `--home <path>`: names the home in argv so a stray daemon can be
    // attributed in ps. The env stays the resolution source; a --home that
    // DISAGREES with the env is a daemon about to serve a home nobody expects,
    // so refuse it loudly rather than silently prefer one. No --home keeps the
    // env-only behavior (a daemon started by hand for debugging).
    if let Some(home_arg) = home_arg {
        let env_home = AgentsHome::from_env();
        if !crate::paths::same_path(std::path::Path::new(&home_arg), env_home.root()) {
            eprintln!(
                "fno-agent-daemon: --home {} disagrees with FNO_AGENT_HOME {}; refusing to start",
                home_arg,
                env_home.root().display()
            );
            std::process::exit(2);
        }
    }

    if let Some((owner_pid, owner_birth, owner_session)) = crate::test_run::daemon_owner_from_env()
    {
        if !crate::test_run::owner_alive(owner_pid, owner_birth) {
            eprintln!(
                "fno-agent-daemon: declared owner pid={owner_pid} birth={owner_birth} is not alive; refusing to start"
            );
            std::process::exit(3);
        }
        let armed = crate::test_run::spawn_owner_watchdog(
            owner_pid,
            owner_birth,
            "fno-daemon-owner",
            move || {
                if let Some(owner_session) = owner_session {
                    eprintln!(
                        "fno-agent-daemon: owner_reaped owner_pid={owner_pid} owner_birth={owner_birth} owner_session={owner_session}"
                    );
                } else {
                    eprintln!(
                        "fno-agent-daemon: test_owner_reaped owner_pid={owner_pid} owner_birth={owner_birth}"
                    );
                }
                // SIGTERM to self enters the existing graceful shutdown arm.
                Pid::current().signal(libc::SIGTERM);
            },
        );
        if !armed {
            eprintln!("fno-agent-daemon: refusing to start without an owner watchdog");
            std::process::exit(3);
        }
    } else if crate::process_owner::OWNER_LEASE_KEYS
        .iter()
        .any(|key| std::env::var_os(key).is_some())
    {
        eprintln!("fno-agent-daemon: refusing incomplete FNO_OWNER_* lease");
        std::process::exit(3);
    }

    let mut home = AgentsHome::from_env();
    let mut opts = DaemonOptions::default();
    // Allow an idle-exit override (seconds) via env for tests / tuning.
    if let Ok(s) = std::env::var("FNO_AGENT_IDLE_EXIT_SECS") {
        if let Ok(secs) = s.parse::<u64>() {
            opts.idle_exit = Duration::from_secs(secs);
        }
    }
    // Retirement sweep config: resolve config.agents.retire_grace_s
    // and reap-receipt retention (env > FNO_CONFIG > project > global >
    // defaults) at sweep time -- the idle tick reads opts.agents_config_cwd
    // (the anchor pinned below), not a pre-resolved Duration. A
    // global ~/.fno knob is read via the global fallback regardless.
    // Pin the daemon's cwd for life, before any child can inherit it. The
    // daemon keeps whoever lazy-started it as its cwd; when that dir is a
    // worktree the merge reaper later deletes it, and every child spawned
    // without an explicit cwd then fails: roster reads exit 1 and
    // reconcile-style runs hit FileNotFoundError in os.getcwd, each cured
    // only by a manual restart. The canonical checkout is never reaped, so
    // anchor there; outside any repo, the agents home.
    let launch_dir = std::env::current_dir().ok();
    // A relative FNO_AGENT_HOME resolves against the launch cwd. Absolutize
    // it BEFORE the chdir below, or the daemon would bind its socket under
    // the anchor while the client still waits under the launch dir.
    home = AgentsHome::at(absolutize_home(launch_dir.as_deref(), home.root()));
    if let Err(error) = crate::role_migration::run() {
        eprintln!("role migration: {error}");
        std::process::exit(2);
    }
    let _ = home.ensure_root();
    let anchor = daemon_anchor(launch_dir.as_deref(), home.root());
    match std::env::set_current_dir(&anchor) {
        Ok(()) => opts.agents_config_cwd = anchor,
        Err(e) => {
            eprintln!("fno-agent-daemon: cannot enter {}: {e}", anchor.display());
        }
    }
    // Badge -> OS notification knobs: config.mux.notify_on_blocked
    // (default ON) / notify_on_done (default OFF), read from the same cwd.
    opts.notify_on_blocked =
        crate::agents_config::notify_on_blocked_enabled(&opts.agents_config_cwd);
    opts.notify_on_done = crate::agents_config::notify_on_done_enabled(&opts.agents_config_cwd);
    // Opt out of the startup reconcile sweep for the fastest cold start
    // (Architecture B, plan). Any non-empty value disables it.
    if std::env::var("FNO_AGENT_NO_STARTUP_RECONCILE")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        opts.reconcile_on_start = false;
    }

    // State-root migration: move the layout-table entries into their
    // subfolders BEFORE the daemon opens a store. Best effort; a refusal
    // retries on the daemon's reclaim lane.
    crate::state_layout::run_at_daemon_start(&home);

    let outcome = rt.block_on(run(home, opts));

    // Bound the wind-down instead of letting `rt` drop at the end of `main`.
    // Dropping a runtime WAITS for every already-started `spawn_blocking` task,
    // and the sweeps are exactly that: a gc sweep over a large roster shells one
    // child per row and runs for minutes. So a plain drop kept the process alive
    // long after SIGTERM had been received and `daemon_exited {"clean": true}`
    // had been written -- an event log claiming an exit that had not happened,
    // which is a worse signal for the watchdog than a slow exit. The sweeps own
    // nothing that must survive: each is a read plus an advisory-locked write
    // that either landed or did not, and the next daemon redoes it.
    rt.shutdown_timeout(std::time::Duration::from_secs(5));

    if let Err(e) = outcome {
        eprintln!("fno-agent-daemon: {e}");
        std::process::exit(1);
    }
}

/// The worker entry: every lane, refusal and signal posture of the bin.
pub fn worker_main(args: Vec<String>) {
    // Defensively ignore SIGHUP (both lanes): the worker must outlive the daemon
    // and any terminal disconnect (the child's survival depends on this process
    // living). SAFETY: SIG_IGN for SIGHUP is a standard, async-signal-safe call.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }

    // `version [--json]`: report the baked-in build rev so `fno doctor update` can
    // verify this bin is the SAME build as its triad siblings. Checked BEFORE
    // the --stream gate so `version` is not rejected as "not --stream".
    if matches!(
        args.first().map(String::as_str),
        Some("version" | "-V" | "--version")
    ) {
        crate::version::print_version(crate::json_output::requested(&args));
        return;
    }

    // `--help` answers with the lane catalog on stdout and exit 0: the worker
    // lane is a menu leaf now (`fno agent internal runtime worker`), and the
    // help walk holds every listed leaf to answer --help with exit 0. A call
    // with no lane still refuses on stderr below.
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!(
            "fno-agent-worker: pass a lane: --keeper (alias --pane), --stream \
             (claude stream-json adoption), --store-keeper (graph store), \
             --store-exec (one store request), --law-exec (one decision request on \
             stdin), or --law-exec-arg <request> (one decision request by argv, \
             stdin inherited), --paths-exec <command> [args...] (one paths \
             command, e.g. emit-shell), --footnote-host <spec> <socket> <name> \
             (one footnote thread session), or --muse-host <spec> <socket> <name> \
             (one muse thread session)"
        );
        std::process::exit(0);
    }

    // Four lanes: `--keeper` (the keeper: pty master ownership outlives the
    // mux server; `--pane` is the alias its call sites spell it by),
    // `--stream` (claude stream-json adoption, launched by the daemon's
    // spawn_claude_stream_lane), `--store-keeper` (the resident graph
    // store), and `--store-exec` (one store request, then exit).
    // Everything else refuses, truthfully.
    if args.iter().any(|a| a == "--store-keeper") {
        if let Err(msg) = store_keeper_lane(&args) {
            eprintln!("fno-agent-worker: {msg}");
            std::process::exit(2);
        }
        return;
    }
    if args.iter().any(|a| a == "--store-exec") {
        if let Err(msg) = store_exec_lane(&args) {
            eprintln!("fno-agent-worker: {msg}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--law-exec") {
        law_exec_lane();
        return;
    }
    // The MCP channel family's process door: send | status | serve |
    // sidecar. The front's `fno agent mcp` route and the client's
    // lazy-start build this argv; humans type `fno agent mcp send`.
    // Callers build this argv; humans never type it.
    if args.iter().any(|a| a == "--mcp-exec") {
        std::process::exit(crate::mcp::run_mcp_exec(&args));
    }
    if let Some(idx) = args.iter().position(|a| a == "--law-exec-arg") {
        let request = args
            .get(idx + 1)
            .map(|s| s.clone())
            .unwrap_or_else(|| "fno-agent-worker: --law-exec-arg needs a request".to_string());
        if args.get(idx + 1).is_none() {
            eprintln!("{request}");
            std::process::exit(2);
        }
        // The request rides argv so stdin stays INHERITED: the retract door
        // proves the operator by the real terminal fd, which a piped stdin
        // can never be.
        std::process::exit(crate::law_match::run_law_match_str(&request));
    }
    if args.iter().any(|a| a == "--keeper" || a == "--pane") {
        if let Err(msg) = pane_keeper_lane(&args) {
            eprintln!("fno-agent-worker: {msg}");
            std::process::exit(2);
        }
        return;
    }
    if let Some(idx) = args.iter().position(|a| a == "--footnote-host") {
        let [spec, socket, name] =
            [1, 2, 3].map(|i| args.get(idx + i).cloned().unwrap_or_default());
        if let Some(cwd) = spec_cwd(&spec) {
            crate::cargo_build_dirs::fill_pane_env(&cwd);
        }
        std::process::exit(crate::footnote_harness::thread::run_host(
            PathBuf::from(spec).as_path(),
            PathBuf::from(socket).as_path(),
            &name,
        ));
    }
    if let Some(idx) = args.iter().position(|a| a == "--opencode-turn") {
        let spec = args.get(idx + 1).cloned().unwrap_or_default();
        if let Some(cwd) = spec_cwd(&spec) {
            crate::cargo_build_dirs::fill_pane_env(&cwd);
        }
        std::process::exit(crate::opencode_turn::run(PathBuf::from(spec).as_path()));
    }
    if let Some(idx) = args.iter().position(|a| a == "--muse-host") {
        let [spec, socket, name] =
            [1, 2, 3].map(|i| args.get(idx + i).cloned().unwrap_or_default());
        if let Some(cwd) = spec_cwd(&spec) {
            crate::cargo_build_dirs::fill_pane_env(&cwd);
        }
        std::process::exit(crate::muse::host::run_host(
            PathBuf::from(spec).as_path(),
            PathBuf::from(socket).as_path(),
            &name,
        ));
    }
    if let Some(idx) = args.iter().position(|a| a == "--paths-exec") {
        let rest: Vec<String> = args[idx + 1..].to_vec();
        std::process::exit(crate::paths_cli::run(&rest));
    }
    if !args.iter().any(|a| a == "--stream") {
        eprintln!(
            "fno-agent-worker: pass a lane: --keeper (alias --pane), --stream \
             (claude stream-json adoption), --store-keeper (graph store), \
             --store-exec (one store request), --law-exec (one decision request on \
             stdin), or --law-exec-arg <request> (one decision request by argv, \
             stdin inherited), --paths-exec <command> [args...] (one paths \
             command, e.g. emit-shell), --footnote-host <spec> <socket> <name> \
             (one footnote thread session), or --muse-host <spec> <socket> <name> \
             (one muse thread session)"
        );
        std::process::exit(2);
    }
    run_stream_lane(args);
}

/// Set on the re-exec'd image so it drops both variables and never re-execs.
#[cfg(target_os = "macos")]
const REEXEC: &str = "FNO_DAEMON_NANO_REEXEC";

/// libmalloc's nano zone serves blocks of 256 bytes and less, and keeps every
/// page it freed resident until the kernel needs it. Bursts of small JSON
/// nodes held `ps` rss at 3 to 11 GB while phys_footprint read 0.2 to 1.8 GB,
/// and `malloc_zone_pressure_relief` returns none of those pages. libmalloc
/// reads `MallocNanoZone` once, at process start, so the daemon re-execs
/// itself once with the zone off. The second image drops the variable again,
/// so the workers and tools it spawns start with the default. A value the
/// operator set is left alone.
#[cfg(target_os = "macos")]
fn nano_zone_off() {
    use std::os::unix::process::CommandExt;
    // Runs first in main, before any thread exists, so env writes are sound.
    if std::env::var_os(REEXEC).is_some() {
        std::env::remove_var(REEXEC);
        std::env::remove_var("MallocNanoZone");
        return;
    }
    if std::env::var_os("MallocNanoZone").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut argv = std::env::args_os();
    let mut cmd = std::process::Command::new(exe);
    if let Some(arg0) = argv.next() {
        cmd.arg0(arg0);
    }
    let error = cmd
        .args(argv)
        .env("MallocNanoZone", "0")
        .env(REEXEC, "1")
        .exec();
    eprintln!(
        "fno-agent-daemon: re-exec with the nano zone off failed ({error}); running with it on"
    );
}

#[cfg(not(target_os = "macos"))]
fn nano_zone_off() {}

/// One walk over the daemon's argv: the `--home` value when present, and the
/// first argument the daemon does not own. `version` and its spellings are
/// matched earlier and never reach here. A dangling `--home` stays legal
/// (env-only start, as before). The flag and its value travel through the
/// same walk, so the gate's accept set and the home extract cannot drift.
fn parse_daemon_args(args: &[String]) -> (Option<String>, Option<&str>) {
    let mut home = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--home" {
            home = it.next().cloned();
            continue;
        }
        if let Some(v) = a.strip_prefix("--home=") {
            home = Some(v.to_string());
            continue;
        }
        return (home, Some(a));
    }
    (home, None)
}

/// The dir the daemon runs in for life. A worktree gets reaped under a live
/// daemon; its canonical checkout does not. Outside a repo, or when the
/// launch dir cannot be read, the agents home is the anchor.
fn daemon_anchor(launch: Option<&std::path::Path>, home: &std::path::Path) -> std::path::PathBuf {
    if let Some(root) = launch.and_then(crate::paths::canonical_repo_root) {
        return root;
    }
    if home.is_absolute() {
        home.to_path_buf()
    } else {
        launch.unwrap_or(std::path::Path::new(".")).to_path_buf()
    }
}

/// Absolute form of the agents home, resolved against the launch cwd. A
/// relative home must be pinned before the daemon enters its anchor, or
/// every later home path would resolve against the anchor instead and split
/// daemon and client onto two different homes.
fn absolutize_home(launch: Option<&std::path::Path>, home: &std::path::Path) -> std::path::PathBuf {
    if home.is_absolute() {
        return home.to_path_buf();
    }
    launch.unwrap_or(std::path::Path::new(".")).join(home)
}

/// Async-signal-safe: one `write(2)` of a fixed line, then the default action.
#[cfg(unix)]
extern "C" fn log_fatal_signal(sig: libc::c_int) {
    let line: &[u8] = match sig {
        libc::SIGHUP => b"fno-agent-daemon: exiting reason=sighup\n",
        libc::SIGINT => b"fno-agent-daemon: exiting reason=sigint\n",
        _ => b"fno-agent-daemon: exiting reason=sigquit\n",
    };
    // SAFETY: async-signal-safe calls only: write(2) of a 'static literal to
    // fd 2, then restore the default action and re-raise the same signal.
    unsafe {
        libc::write(2, line.as_ptr().cast(), line.len());
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// `--store-keeper` entrypoint: parse, then run the store keeper to
/// completion. A normal lifecycle (Shutdown frame) ends inside with exit(0).
fn store_keeper_lane(args: &[String]) -> Result<(), String> {
    let cfg = crate::graph_keeper::parse_store_keeper_args(args)?;
    crate::graph_keeper::run(cfg)
}

/// `--store-exec` entrypoint: parse, serve one request, exit. A failed
/// request still prints its reply envelope, then exits 1 (the reply is the
/// completion record; the exit code is for the shell, the stdout is for the
/// client).
fn store_exec_lane(args: &[String]) -> Result<(), String> {
    let cfg = crate::store_exec::parse_store_exec_args(args)?;
    crate::store_exec::run_exec(cfg)
}

/// `--law-exec` entrypoint: one law-door request on stdin, the door's own
/// stdout and exit code out. The front's `fno inbox decisions` commands spawn this
/// lane; the child reads stdin to EOF and answers, so write-then-read
/// cannot deadlock.
fn law_exec_lane() {
    use std::io::Read;

    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("fno-agent-worker: --law-exec could not read stdin");
        std::process::exit(2);
    }
    std::process::exit(crate::law_match::run_law_match_str(&input));
}

/// `--keeper` / `--pane` entrypoint: parse, settle the build env for the
/// pane's own repo (before any thread starts, so the env write is sound),
/// then run the keeper; every hosted harness child inherits the posture.
fn pane_keeper_lane(args: &[String]) -> Result<(), String> {
    let cfg = crate::pane_keeper::parse_pane_args(args)?;
    crate::cargo_build_dirs::fill_pane_env(&cfg.cwd);
    crate::pane_keeper::run(cfg)
}

/// The spec file's `cwd`, for the host lanes' pane env posture: both host
/// specs carry the session's work dir, so the lane keys the posture on the
/// real repo without an argv change. An unreadable spec keeps today's
/// behavior (the daemon's env inherits untouched).
fn spec_cwd(spec: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(spec).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(PathBuf::from(value.get("cwd")?.as_str()?))
}

/// `fno-agent-worker --stream` entrypoint: the claude stream-json host lane.
/// Usage (the daemon builds this argv; humans never type it):
/// ```text
/// fno-agent-worker --stream --short-id sw1 --home /path/.fno/agents \
///     --cwd /work [--session-uuid <uuid>] [--holder <claim-holder>] \
///     -- claude -p --resume <uuid> --input-format stream-json ...
/// ```
fn run_stream_lane(args: Vec<String>) {
    let cfg = match parse_stream_args(args) {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("fno-agent-worker: {msg}");
            std::process::exit(2);
        }
    };
    // The daemon always passes --cwd, so the pane env posture keys on the
    // session's real repo: a foreign-repo adoption gets the scrub instead of
    // the daemon's fleet fill.
    crate::cargo_build_dirs::fill_pane_env(&cfg.cwd);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fno-agent-worker: cannot build runtime: {e}");
            std::process::exit(1);
        }
    };
    match rt.block_on(stream_worker::run(cfg)) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("fno-agent-worker: {e}");
            std::process::exit(1);
        }
    }
}

fn parse_stream_args(args: Vec<String>) -> Result<StreamWorkerConfig, String> {
    let mut short_id = None;
    let mut home = None;
    let mut cwd = None;
    let mut session_uuid = None;
    let mut holder = None;
    let mut argv: Vec<String> = Vec::new();

    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--stream" => {} // mode selector, consumed in main
            "--short-id" => short_id = it.next(),
            "--home" => home = it.next().map(PathBuf::from),
            "--cwd" => cwd = it.next().map(PathBuf::from),
            "--session-uuid" => session_uuid = it.next(),
            "--holder" => holder = it.next(),
            "--" => {
                argv.extend(it.by_ref());
                break;
            }
            other => return Err(format!("unknown arg: {other}")),
        }
    }

    let short_id = short_id.ok_or("missing --short-id")?;
    let home = home.ok_or("missing --home")?;
    let cwd = cwd.unwrap_or_else(std::env::temp_dir);
    if argv.is_empty() {
        return Err("missing provider argv after `--`".into());
    }

    // The claim uuid + holder travel as a pair: one without the other is
    // meaningless (and would silently skip the orphan-time release).
    let session_claim = match (session_uuid, holder) {
        (Some(u), Some(h)) => Some(SessionClaim {
            session_uuid: u,
            claim_holder: h,
        }),
        (None, None) => None,
        _ => return Err("--session-uuid and --holder must be given together".into()),
    };

    let mut cfg = StreamWorkerConfig::new(short_id, home, cwd, argv);
    cfg.session_claim = session_claim;
    Ok(cfg)
}

// The daemon anchor test moved here with its subject from src/bin/tests/ to
// stay beside the entry module it now exercises.
#[cfg(test)]
#[path = "tests/daemon_tests.rs"]
mod tests;
