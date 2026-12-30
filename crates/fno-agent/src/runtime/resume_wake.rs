//! How a resume wake delivers, and when its receipt may say live.
//!
//! Split out of `client_commands.rs` : that file is over the 5,000-line
//! budget and shrink-only, and the wake-delivery + respawn-confirm question
//! outgrew living beside the argv parsers. Callers keep thin call sites in
//! `client_commands.rs`; the delivery and confirmation logic lives here.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::claude_ask::{read_state_json, ClaudeHome};
use crate::client_commands::{append_agents_event, trace_events_path};
use crate::daemon::PaneProbe;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;
use crate::state;
use crate::truth_probe::family1_truth_state;
use serde_json::Value;
use std::path::Path;

/// Acquire the `session:<uuid>` single-writer claim for an interactive dead-row
/// resume, anchored to THIS process. `exec` keeps the pid, so the claim is held
/// by the resumed claude and self-releases when the operator quits (no explicit
/// release). Two racing resumers both probe dead, but only one wins this atomic
/// claim; the loser gets `Err` and refuses instead of opening a second writer on
/// one transcript - the residual double-writer window the liveness probe alone
/// cannot close. `root` is `None` in prod (session: keys route to
/// `$FNO_CLAIMS_ROOT`/`$HOME`); tests inject a temp root.
/// How long the session single-writer claim guards a mux-pane relaunch.
/// The launching process exits once the pane is up, so the claim cannot ride
/// the holder pid the way the in-terminal exec's does (a PID-only claim goes
/// Stale the moment that pid dies, so a second resumer would steal it before
/// the resumed claude is probe-live). This TTL keeps the claim Live across
/// that launch-to-probe-live window; once claude is probe-live the truth probe
/// (not this claim) stops a second relaunch. Picked wide against slow startup;
/// after it expires, a crashed worker can be re-resumed rather than blocked.
#[cfg(test)]
pub(crate) const MUX_RESUME_CLAIM_TTL_MS: u64 = 120_000;

pub(crate) fn acquire_resume_session_claim(
    uuid: &str,
    root: Option<&Path>,
    ttl_ms: Option<u64>,
) -> Result<(), (i32, String)> {
    acquire_named_session_claim(&format!("session:{uuid}"), uuid, root, ttl_ms)
}

/// The single Rust owner of the attach key shared by the live and parked
/// Claude resume arms. Every caller goes through here so both arms contend
/// for one lock on one row.
pub(crate) fn resume_attach_claim_key(short_id: &str) -> String {
    format!("resume-attach:{short_id}")
}

/// Used directly by the dead-row `claude --resume` relaunch (keyed
/// `session:{uuid}`). The attach key (see `resume_attach_claim_key`) reaches
/// here from both the live and parked resume arms. The live and parked arms
/// use this key only when they are about to deliver a message.
/// Two different key prefixes by design: a live wake and a
/// dead relaunch are mutually exclusive outcomes of one truth-state read,
/// never racing each other for the same row, but two concurrent resumes
/// both landing on the SAME arm for the same row do race -- each key only
/// needs to guard against its own arm's double-writer.
pub(crate) fn acquire_named_session_claim(
    key: &str,
    label: &str,
    root: Option<&Path>,
    ttl_ms: Option<u64>,
) -> Result<(), (i32, String)> {
    use crate::claims::{acquire, AcquireOpts, AcquireOutcome};
    let holder = format!("resume:{}", std::process::id());
    let opts = AcquireOpts {
        root: root.map(Path::to_path_buf),
        reason: Some("interactive resume single-writer".to_string()),
        ttl_ms: ttl_ms.map(|t| t as i64),
        ..Default::default()
    };
    match acquire(key, &holder, opts) {
        AcquireOutcome::Acquired(_) => Ok(()),
        AcquireOutcome::HeldByOther { holder, pid, host } => Err((
            11,
            format!(
                "fno agent session resume: session {label} is held live by another writer \
                 ({holder}, pid={}, host={host}); not opening a second writer on one transcript.",
                // The Python twins print the bare pid / `None`, never `Some(n)`.
                pid.map(|p| p.to_string())
                    .unwrap_or_else(|| "None".to_string())
            ),
        )),
        AcquireOutcome::Error(e) => Err((
            12,
            format!("fno agent session resume: could not claim session {label}: {e}"),
        )),
    }
}

/// Default injected text when a live or parked resume has no `--message`.
pub(crate) const RESUME_WAKE_MESSAGE: &str = "continue";

thread_local! {
    /// The row of the message this thread's resume headed, until its exit.
    static HEADED: std::cell::RefCell<Option<crate::burn_watch::HeadedTurn>> =
        const { std::cell::RefCell::new(None) };
}

/// The message a resume delivers. One that names its sender (`--from-name`)
/// gets the mail header here, before any route types it, so no daemon arm
/// lands bare text that reads as the user's words. A message already queued
/// has its header on the queued copy.
pub(crate) fn headed_message(
    session_id: &str,
    message: Option<String>,
    already_queued: bool,
    from_name: Option<&str>,
) -> Result<Option<String>, i32> {
    use crate::mail_header::{classify, Framing};
    let Some(text) = message else {
        return Ok(None);
    };
    let Some(sender) = from_name.filter(|_| !already_queued && classify(&text) != Framing::Header)
    else {
        return Ok(Some(text));
    };
    match crate::burn_watch::HeadedTurn::new(session_id, sender, &text) {
        Ok(headed) => {
            let turn = headed.text().to_string();
            HEADED.set(Some(headed));
            Ok(Some(turn))
        }
        Err(why) => {
            eprintln!("fno agent session resume: the message was NOT delivered: {why}");
            Err(2)
        }
    }
}

/// Mark the headed message delivered when the resume exits 0.
pub fn settle_headed(code: i32) {
    if let Some(headed) = HEADED.take().filter(|_| code == 0) {
        headed.landed();
    }
}

/// Deliver a resume wake to a codex thread row over the app-server daemon
///. Exit 0 is a positive receipt: the daemon accepted the turn. An
/// `Err` maps to exit 16 carrying the reason token (`no-daemon`, `io-error`),
/// never an exec that may have done nothing under a captured stdin. A turn that
/// went out with no answer is possibly running, so it counts as accepted.
pub(crate) fn run_codex_thread_delivery(
    name: &str,
    session_id: &str,
    message: Option<&str>,
    cwd: &str,
    home: &AgentsHome,
    by_person: bool,
) -> i32 {
    let text = message.unwrap_or(RESUME_WAKE_MESSAGE).to_string();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fno agent session resume: codex daemon delivery failed: {e}");
            return 16;
        }
    };
    let session_id = session_id.to_string();
    let result = runtime.block_on(async {
        crate::codex_inject::deliver_via_codex_daemon(&session_id, &text).await
    });
    use crate::codex_inject::{ReviewStartError, TURN_UNACKED};
    let outcome = match &result {
        Ok(()) => format!("delivered to {name} over the codex daemon"),
        Err(_) => format!("the turn went to {name}, and codex did not answer. Do not resend it"),
    };
    match result {
        Ok(()) | Err(ReviewStartError::Reason(TURN_UNACKED)) => {
            let opened = crate::state::update_registry(&home.registry_json(), |registry| {
                match registry.find_by_session_mut("codex", &session_id) {
                    // Someone stopped the worker while this wake was on its way.
                    Some(row) if row.is_stopped_on_purpose() && !by_person => {}
                    Some(row) => row.mark_opened(),
                    None => {}
                }
            });
            if let Err(error) = opened {
                eprintln!("fno agent session resume: the row still reads stopped: {error}");
            }
            append_agents_event(
                &trace_events_path(home),
                "agent_resumed",
                &[
                    ("name", Value::String(name.to_string())),
                    ("provider", Value::String("codex".to_string())),
                    ("session_id", Value::String(session_id)),
                    ("cwd", Value::String(cwd.to_string())),
                ],
            );
            eprintln!("{outcome}");
            0
        }
        Err(reason) => {
            eprintln!("fno agent session resume: not delivered: {reason}");
            if matches!(
                reason,
                crate::codex_inject::ReviewStartError::Reason(crate::codex_inject::NO_PROFILE)
            ) {
                eprintln!("The sandbox setting of the thread was changed. `fno mail ask {name} \"...\"` opens it again with its recorded limits.");
            }
            if matches!(
                reason,
                crate::codex_inject::ReviewStartError::Reason("permission-denied")
            ) {
                eprintln!("Codex daemon socket access denied: run this resume command from a shell permitted to access the Codex app-server control socket");
            }
            16
        }
    }
}

/// How the wake route talks to the mux for its viewport attach. Shells out to
/// `fno` in production; tests feed the pane id and the lock screen in memory.
pub(crate) trait ViewportIo {
    fn launch(&self, argv: &[String]) -> std::io::Result<String>;
    fn screen(&self, server: &str, pane: &str) -> String;
    fn nap(&self, ms: u64);
}

/// The production mux transport.
pub(crate) struct ShellViewportIo;

impl ViewportIo for ShellViewportIo {
    fn launch(&self, argv: &[String]) -> std::io::Result<String> {
        // `fno mux pane run` prints the new pane id alone on stdout.
        let out = std::process::Command::new(crate::scrape::fno_bin())
            .args(argv)
            .output_bounded(LOCAL_SECS)?;
        if !out.status.success() {
            return Err(std::io::Error::other(format!(
                "pane run exited {}",
                out.status
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn screen(&self, server: &str, pane: &str) -> String {
        std::process::Command::new(crate::scrape::fno_bin())
            .args([
                "mux", "pane", "read", "--server", server, "--lines", "40", pane,
            ])
            .output_bounded(LOCAL_SECS)
            .map(|o| {
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
            })
            .unwrap_or_default()
            .to_lowercase()
    }

    fn nap(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// The codex resume arm for rows whose thread is reachable over the app-server
/// a thread row delivers directly, and a pane row whose pane is dead
/// but whose thread is loaded in the app-server gets the message over
/// `turn/start` and attaches a `--remote unix://` viewport. `None` means this
/// route does not answer and the caller's claim / pane / exec paths run
/// unchanged - a live pane, a dead pane whose thread is not loaded and no
/// daemon can be ensured, and any unmeasurable verdict all fall through.
#[allow(clippy::too_many_arguments)]
pub(crate) fn codex_resume_route(
    name: &str,
    entry: &Value,
    session_id: &str,
    message: Option<&str>,
    cwd: &str,
    row_name: &str,
    identity: &[String],
    home: &AgentsHome,
    probe: &dyn Fn(&str, u64) -> PaneProbe,
    loaded: &dyn Fn() -> Result<Vec<String>, &'static str>,
    io: &dyn ViewportIo,
    ensure_daemon: &dyn Fn() -> bool,
    by_person: bool,
) -> Option<i32> {
    if entry
        .get("harness")
        .and_then(Value::as_str)
        .map(Harness::parse)
        != Some(Harness::Codex)
    {
        return None;
    }
    // A thread row delivers over the daemon, never a terminal exec:
    // `codex resume <id>` needs a tty and a headless caller has none. After a
    // reboot the daemon is down too, so a failed delivery gets one ensure +
    // retry before the caller's failure stands.
    if entry.get("substrate").and_then(Value::as_str) == Some("thread") {
        let mut code = run_codex_thread_delivery(name, session_id, message, cwd, home, by_person);
        if code != 0 && ensure_daemon() {
            code = run_codex_thread_delivery(name, session_id, message, cwd, home, by_person);
        }
        return Some(code);
    }
    let mux = entry.get("mux").and_then(|m| {
        Some(state::MuxRef {
            session: m.get("session")?.as_str()?.to_string(),
            pane_id: m.get("pane_id")?.as_u64()?,
        })
    });
    let mut route = None;
    if mux.is_some() {
        let verdict =
            crate::lane_heal::heal_dead_pane_binding(home, session_id, false, probe, loaded);
        // Falling through would start a terminal resume beside a child that
        // can still run.
        if verdict.reason == Some("mux-probe-unknown") {
            let held = mux.as_ref().map(|m| {
                let what = crate::daemon::orphaned_pane_child(&m.session, m.pane_id).map_or_else(
                    || "the mux does not answer for it".to_string(),
                    |(_, held)| held,
                );
                format!(
                    "pane {}:{} is not proven gone: {what}",
                    m.session, m.pane_id
                )
            });
            eprintln!(
                "fno agent session resume: {name}: {}. No second writer is started. \
                 Try again when the mux answers. Then check the process \
                 (`fno mux pane keeper list`, `ps`). Only after that check: \
                 `fno agent session rm {name}` ends the worker and clears the row, \
                 and `--force` drops the row when rm refuses.",
                held.unwrap_or_default()
            );
            return Some(13);
        }
        if verdict.verdict == "dead-pane-loaded"
            || (verdict.verdict == "dead-pane" && ensure_daemon())
        {
            // The not-loaded arm is the reboot gap: the daemon boot (or the
            // wake's own inject) resumes the thread from its rollout, a
            // promoted row's turn re-asserts the recorded full-access policy,
            // and the viewport keeps the row on the mux - the terminal-exec
            // fallback would strand the thread outside the daemon with the
            // rollout's narrowed sandbox.
            route = Some(wake_loaded_thread(
                name,
                session_id,
                message,
                cwd,
                row_name,
                identity,
                home,
                &mux.unwrap(),
                io,
                probe,
                loaded,
                by_person,
            ));
        }
    }
    route
}

/// The message goes over the daemon (carrying the writable-roots grant from
/// [`crate::codex_inject`]); then the viewport attaches through the declared
/// `interactive_attach` form - `codex resume <id> --remote unix://` behind the
/// daemon `pre_exec`, with NO `-c` token, because a client `-c` grant both
/// fails under `--remote` (pane 2205) and is redundant once the turn carries
/// the policy (pane 2206, measured 2026-09-14).
#[allow(clippy::too_many_arguments)]
fn wake_loaded_thread(
    name: &str,
    session_id: &str,
    message: Option<&str>,
    cwd: &str,
    row_name: &str,
    identity: &[String],
    home: &AgentsHome,
    mux: &state::MuxRef,
    io: &dyn ViewportIo,
    probe: &dyn Fn(&str, u64) -> PaneProbe,
    loaded: &dyn Fn() -> Result<Vec<String>, &'static str>,
    by_person: bool,
) -> i32 {
    let code = run_codex_thread_delivery(name, session_id, message, cwd, home, by_person);
    if code != 0 {
        return code;
    }
    let argv = match crate::harness_capabilities::render_session_argv_with_ids(
        "codex",
        "interactive_attach",
        Some(session_id),
        None,
    ) {
        Ok(argv) => argv,
        Err(err) => {
            eprintln!(
                "fno agent session resume: {name}: delivered over the codex daemon, \
                     but the viewport attach form is unavailable ({err}); the row \
                     stays bound to the thread lane"
            );
            return finish_on_the_thread_lane(home, session_id, probe, loaded);
        }
    };
    let run_argv =
        crate::pane_relaunch::mux_pane_run_argv(&mux.session, cwd, &argv, identity, Some(row_name));
    let pane = match io.launch(&run_argv) {
        Ok(out) => out,
        Err(err) => {
            eprintln!(
                "fno agent session resume: {name}: delivered over the codex daemon, but \
                 the viewport pane launch failed ({err}); the row rebinds to the \
                 thread lane so sends still land"
            );
            return finish_on_the_thread_lane(home, session_id, probe, loaded);
        }
    };
    if pane.parse::<u64>().is_err() {
        eprintln!(
            "fno agent session resume: {name}: delivered over the codex daemon, but the \
             viewport launch printed {pane:?}, not a pane id; the row rebinds to \
             the thread lane so sends still land"
        );
        return finish_on_the_thread_lane(home, session_id, probe, loaded);
    }
    // Poll the new pane for the app-server lock screen within a 5s budget.
    for _ in 0..10 {
        io.nap(500);
        if io
            .screen(&mux.session, &pane)
            .contains("open in another app")
        {
            println!(
                "fno agent session resume: {name}: the message was delivered, but codex \
                 says the viewport is locked by another app (pane {pane}); the \
                 row rebinds to the thread lane so sends still land"
            );
            return finish_on_the_thread_lane(home, session_id, probe, loaded);
        }
    }
    // Rebind the row to the pane it made, only while the dead ref still
    // stands - a concurrent resume wins and this call stands down.
    let mut rebound = false;
    let _ =
        state::update_registry(&home.registry_json(), |r| {
            let Some(target) = r.entries.iter_mut().find(|e| {
                e.name == row_name && e.harness_session_id.as_deref() == Some(session_id)
            }) else {
                return;
            };
            let Some(current) = target.mux.as_ref() else {
                return;
            };
            if current.session != mux.session || current.pane_id != mux.pane_id {
                return;
            }
            target.mux = Some(state::MuxRef {
                session: mux.session.clone(),
                pane_id: pane.parse::<u64>().unwrap_or(mux.pane_id),
            });
            target.pid = None;
            target.pid_start_time = None;
            rebound = true;
        });
    if !rebound {
        eprintln!(
            "fno agent session resume: {name}: delivered over the codex daemon, but the \
             row changed under this resume; it rebinds to the thread lane"
        );
        return finish_on_the_thread_lane(home, session_id, probe, loaded);
    }
    append_agents_event(
        &trace_events_path(home),
        "agent_resumed",
        &[
            ("name", Value::String(name.to_string())),
            ("provider", Value::String("codex".to_string())),
            ("session_id", Value::String(session_id.to_string())),
            ("cwd", Value::String(cwd.to_string())),
        ],
    );
    println!(
        "fno agent session resume: {name} delivered over the codex daemon; viewport \
         pane {pane} attached with --remote unix://"
    );
    0
}

/// The production wake route: the real pane probe, the real loaded-thread
/// read, the real mux shell-out. The seams in [`codex_resume_route`] stay for
/// tests.
#[allow(clippy::too_many_arguments)]
pub(crate) fn codex_resume_wake_route(
    name: &str,
    entry: &Value,
    session_id: &str,
    message: Option<&str>,
    cwd: &str,
    row_name: &str,
    identity: &[String],
    home: &AgentsHome,
    by_person: bool,
) -> Option<i32> {
    let loaded = || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "io-error")?;
        let threads = rt.block_on(crate::codex_inject::discover_loaded_threads())?;
        Ok(threads.into_iter().map(|t| t.session_id).collect())
    };
    // Positive health, then boot: the socket file outlives the daemon, so a
    // probe alone cannot prove the wake can reach the thread. Only the
    // not-loaded arms consult this - a loaded thread already answers.
    let ensure_daemon = || {
        let sock = crate::codex_inject::codex_app_server_socket_path();
        crate::codex_inject::probe_codex_app_server(&sock)
            || (crate::codex_inject::ensure_codex_daemon().is_ok()
                && crate::codex_inject::probe_codex_app_server(&sock))
    };
    codex_resume_route(
        name,
        entry,
        session_id,
        message,
        cwd,
        row_name,
        identity,
        home,
        &crate::daemon::run_mux_pane_probe,
        &loaded,
        &ShellViewportIo,
        &ensure_daemon,
        by_person,
    )
}

/// The delivered-but-not-rebound floor: rebind the row to the thread lane so
/// later sends still land, and exit 0 - the message WAS delivered.
fn finish_on_the_thread_lane(
    home: &AgentsHome,
    session_id: &str,
    probe: &dyn Fn(&str, u64) -> PaneProbe,
    loaded: &dyn Fn() -> Result<Vec<String>, &'static str>,
) -> i32 {
    let verdict = crate::lane_heal::heal_dead_pane_binding(home, session_id, true, probe, loaded);
    if verdict.verdict != "rebound-thread" {
        eprintln!(
            "fno agent session resume: thread-lane rebind read {} ({:?}); the row is \
             left as it stands",
            verdict.verdict, verdict.reason
        );
    }
    0
}

/// Run a respawn plan as a child and confirm it actually revived the row.
///
/// `claude respawn` exits as soon as the job is relaunched, so this command must
/// NOT exec it (the exec convention the other arms use): the operator's shell
/// would come back with nothing to show. And exit 0 is not proof - the
/// receipt-can-lie shape `fno agent session rm` already shipped once. The
/// confirmation is the positive marker: `jobs/<short>/state.json` re-read
/// after the respawn with an `updated_at` newer than the pre-respawn read.
/// The state WORD is not evidence - the wake lane's confirm primitive exists
/// because `working -> working` read the same for a landed and an unlanded
/// message.
/// The copy short id inside the measured copy notice: `started a copy as
/// <short>.` None when the output does not carry one.
fn copy_short_from_notice(text: &str) -> Option<String> {
    const MARKER: &str = "started a copy as ";
    let idx = text.find(MARKER)? + MARKER.len();
    let short: String = text[idx..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    (short.len() == 8).then_some(short)
}

pub(crate) fn run_and_confirm_respawn(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    command: &str,
    event_kind: &str,
    home: &AgentsHome,
) -> i32 {
    run_and_confirm_respawn_with_truth(
        plan,
        name,
        command,
        event_kind,
        home,
        ClaudeHome::from_env(),
        family1_truth_state,
        std::thread::sleep,
    )
}

/// The dead arm with a message: relaunch the session, then deliver the text
/// through the parked route's content-confirmed inject, so a `respawned`
/// receipt cannot read as delivered while the nudge text never reached the
/// transcript. With no message it is `run_and_confirm_respawn` exactly.
pub(crate) fn respawn_and_deliver(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    message: Option<&str>,
    from_name: Option<&str>,
    home: &AgentsHome,
) -> i32 {
    deliver_after(plan, name, message, from_name, home, |plan, name| {
        run_and_confirm_respawn(plan, name, "resume", "agent_resumed", home)
    })
}

/// Deliver `message` to a session its caller just relaunched and confirmed.
pub(crate) fn deliver_to_relaunched(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    message: &str,
    from_name: Option<&str>,
    home: &AgentsHome,
) -> i32 {
    deliver_after(plan, name, Some(message), from_name, home, |_, _| 0)
}

fn deliver_after(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    message: Option<&str>,
    from_name: Option<&str>,
    home: &AgentsHome,
    respawn: impl Fn(&crate::reentry::ReentryPlan, &str) -> i32,
) -> i32 {
    respawn_and_deliver_with(
        plan,
        name,
        message,
        from_name,
        home,
        respawn,
        |uuid, wrapped| {
            crate::mail_inject::deliver_via_control_sock(
                uuid,
                wrapped,
                crate::mail_inject::DEFAULT_ATTEMPTS,
                crate::mail_inject::DEFAULT_INTERVAL_MS,
                crate::mail_inject::default_enter_delay_ms(
                    crate::mail_inject::MailInjectHarness::Claude,
                ),
            )
            .map_err(|e| e.to_string())
        },
        std::thread::sleep,
    )
}

/// The seam: same steps as [`respawn_and_deliver`], with the relaunch, the
/// inject and the sleep injected so tests run on literal rows.
pub(crate) fn respawn_and_deliver_with<F, I, S>(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    message: Option<&str>,
    from_name: Option<&str>,
    home: &AgentsHome,
    respawn: F,
    inject: I,
    sleep_fn: S,
) -> i32
where
    F: Fn(&crate::reentry::ReentryPlan, &str) -> i32,
    I: FnMut(&str, &str) -> Result<(), String>,
    S: Fn(std::time::Duration),
{
    let Some(message) = message else {
        return respawn(plan, name);
    };
    let sender = resume_sender_name(home, from_name);
    let code = respawn(plan, name);
    if code != 0 {
        return code;
    }
    // Wrap BEFORE the claim: a forged container must refuse without
    // touching the session.
    let framed = if is_own_mail_turn(message, crate::chats::message_sender) {
        Ok(message.to_string())
    } else {
        crate::claude_ask::build_cross_session_container(message, &sender)
    };
    let wrapped = match framed {
        Ok(w) => w,
        Err(reason) => {
            eprintln!("fno agent session resume: {reason}");
            return 2;
        }
    };
    match deliver_after_claim_with(
        home,
        name,
        "claude",
        &plan.cwd,
        &plan.short_id,
        &plan.session_id,
        &wrapped,
        true,
        None,
        None,
        inject,
        sleep_fn,
    ) {
        Ok(()) => 0,
        Err(DeliveryRefusal::Claim { code, msg }) => {
            eprintln!("{msg}");
            code
        }
        Err(DeliveryRefusal::Inject { reason }) => {
            eprintln!(
                "fno agent session resume: respawned {name}, but the message was NOT delivered ({reason})."
            );
            16
        }
    }
}

/// Flip the row a revive just brought back to Live, matching on name AND
/// session id. Returns whether a row matched.
fn mark_revived_live(
    home: &AgentsHome,
    row_name: &str,
    session_id: &str,
) -> Result<bool, crate::state::StateError> {
    crate::state::update_registry(&home.registry_json(), |reg| {
        let mut flipped = false;
        for entry in reg.entries.iter_mut() {
            if entry.name == row_name && entry.harness_session_id.as_deref() == Some(session_id) {
                entry.status = crate::AgentStatus::Live;
                entry.exited_at = None;
                flipped = true;
            }
        }
        flipped
    })
}

pub(crate) fn run_and_confirm_respawn_with_truth<F, S>(
    plan: &crate::reentry::ReentryPlan,
    name: &str,
    command_name: &str,
    event_kind: &str,
    home: &AgentsHome,
    claude_home: ClaudeHome,
    truth_fn: F,
    sleep_fn: S,
) -> i32
where
    F: Fn(&str) -> Option<String>,
    S: Fn(std::time::Duration),
{
    let jobs_dir = claude_home.jobs_dir_for(&plan.short_id);
    let bg_resume = plan.mechanism == "bg-resume";
    // A bg resume relaunches a session whose job dir is typically GONE, so
    // its confirmation is the state file appearing after the launch, not a
    // stamp advancing. The respawn arm keeps the advance proof.
    let before_updated_at = if bg_resume {
        None
    } else {
        read_state_json(&jobs_dir).ok().and_then(|s| s.updated_at)
    };

    let mut command = std::process::Command::new(&plan.argv[0]);
    command.args(&plan.argv[1..]).current_dir(&plan.cwd);
    // Identity first, so a plan env entry can still override it: the
    // resumed serving process inherits none of the env the original spawn
    // carried (measured: FNO_AGENT_SELF absent from the resumed process),
    // so this stamp is the only carrier of the fno name.
    crate::claims::stamp_command_env(
        &mut command,
        Some(&plan.name),
        "claude",
        Some(&plan.session_id),
    );
    crate::spawn::git_identity::stamp(&mut command);
    if let Some(node) = plan.node.as_deref().filter(|n| !n.is_empty()) {
        command.env("FNO_NODE", node);
    }
    for (key, value) in &plan.env {
        command.env(key, value);
    }
    // This relaunch can lazily birth the claude supervisor; make sure a clean
    // one is up first. The client drops only its route keys, so the
    // identity stamp above stays the only carrier of the fno name.
    crate::claude_supervisor::strip_route_carriers(&mut command);
    if let crate::claude_supervisor::BirthVerdict::Refuse(_) =
        crate::claude_supervisor::guard_birth_for_plan(&plan.env)
    {
        return crate::claude_supervisor::BIRTH_REFUSED_EXIT;
    }
    if bg_resume {
        // The background session may keep the pipes: they get one second
        // after the exit, and the exit status still decides.
        let out = match fno_proto::capture::settled(
            command.output_bounded_after(LOCAL_SECS, std::time::Duration::from_secs(1)),
        ) {
            Ok(o) => o,
            Err(e) => {
                eprintln!(
                    "fno agent {command_name}: failed to run {}: {e}",
                    plan.argv[0]
                );
                return 1;
            }
        };
        if !out.status.success() {
            eprintln!(
                "fno agent {command_name}: {} for {name} exited {}",
                plan.argv.join(" "),
                out.status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            );
            return 1;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}{stderr}");
        // A live session answers the bg resume with a COPY under a NEW id
        // (measured notice: `started a copy as <short>.`); a plain
        // `backgrounded` line naming a DIFFERENT job id is the same fact.
        let observed = crate::claude_ask::parse_short_id(&combined).ok();
        let copy_short = copy_short_from_notice(&combined).or(observed);
        let copy = combined.contains("started a copy as ")
            || copy_short.as_deref().is_some_and(|s| s != plan.short_id);
        if copy {
            if let Some(short) = copy_short
                .as_deref()
                .filter(|s| *s != plan.short_id.as_str())
            {
                // A stopped copy is still a saved job and lists as a Stopped
                // row forever, so the refusal removes it too; a caller that
                // retries the resume would otherwise leave one per attempt.
                for action in ["stop", "rm"] {
                    let mut clear = std::process::Command::new("claude");
                    clear.args([action, short]).current_dir(&plan.cwd);
                    for (key, value) in &plan.env {
                        clear.env(key, value);
                    }
                    clear.status().ok();
                }
            }
            eprintln!(
                "fno agent {command_name}: refused: session {} is already running, so the \
                 relaunch started a COPY instead of continuing it and the copy was \
                 stopped and removed. Reach the live original with `fno agent session attach {name}`.",
                plan.session_id
            );
            return crate::reentry::REENTRY_REFUSED_EXIT;
        }
    } else {
        let status = match command.status() {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "fno agent {command_name}: failed to run {}: {e}",
                    plan.argv[0]
                );
                return 1;
            }
        };
        if !status.success() {
            eprintln!(
                "fno agent {command_name}: {} for {name} exited {}",
                plan.argv.join(" "),
                status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            );
            return 1;
        }
    }

    let confirmed = if bg_resume {
        read_state_json(&jobs_dir).is_ok()
    } else {
        match (before_updated_at, read_state_json(&jobs_dir)) {
            (Some(before), Ok(s)) => s.updated_at.as_deref().is_some_and(|a| a > before.as_str()),
            // No readable BEFORE stamp (the file the resolver just proved exists
            // did not parse): an AFTER read carrying any stamp is the evidence
            // left, and it is still content, never an exit code.
            (None, Ok(s)) => s.updated_at.is_some(),
            (_, Err(_)) => false,
        }
    };
    if !confirmed {
        eprintln!(
            "fno agent {command_name}: respawn for {name} reported success but {} did not \
             advance; the row is NOT confirmed back in agent view. Check \
             `claude agents` before retrying.",
            jobs_dir.join("state.json").display()
        );
        return 16;
    }

    // `updated_at` advancing proves the job relaunched, never that
    // the worker is answering - the same receipt-can-lie shape the node
    // recorded (`is live again` printed, then truth read stalled). The
    // receipt may say live only when the truth probe agrees, within a
    // bounded window: a relaunched worker takes seconds to reach its first
    // live state.
    const TRUTH_POLLS: u32 = 10;
    const TRUTH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
    let is_live = |state: &str| matches!(state, "working" | "watching" | "your-move");
    let mut last_state = "unknown".to_string();
    let mut live = false;
    for attempt in 0..TRUTH_POLLS {
        if attempt > 0 {
            sleep_fn(TRUTH_INTERVAL);
        }
        if let Some(state) = truth_fn(&plan.session_id) {
            if is_live(&state) {
                live = true;
                last_state = state;
                break;
            }
            last_state = state;
        }
        // Second witness, bg-resume only: claude's own roster. The fno
        // daemon's truth view lags a same-id relaunch (its exit record
        // outranks the new process until reconcile re-adopts), while a
        // roster row with a hosted process behind it IS the session's own
        // account of being back under the same id. A stale pre-death row
        // (`blocked`, no pid) must not confirm a relaunch. A `working` row
        // with no pid yet still confirms: the job state file was already
        // re-created above (the relaunch's own mechanical proof), and a
        // fresh roster row publishes its pid a beat after its state.
        if plan.mechanism == "bg-resume" {
            let roster = crate::claude_roster::read_all_agents_fresh();
            if let Some(row) = roster.find(&plan.short_id) {
                if row.has_live_process(roster.carries_pids())
                    || row.state.as_deref() == Some("working")
                {
                    live = true;
                    last_state = format!("roster:{}", row.state.as_deref().unwrap_or("present"));
                    break;
                }
            }
        }
    }
    if !live {
        eprintln!(
            "fno agent {command_name}: respawned {name}, but truth reads \
             {last_state}; not confirmed live."
        );
        return 16;
    }

    // The row still reads dead/exited while its session is demonstrably
    // live again. Flip it under the registry lock, matching on name AND
    // session id; the binding fields stay untouched so mail and attach keep
    // resolving the same session.
    let flip = mark_revived_live(home, &plan.name, &plan.session_id);
    match flip {
        Ok(true) => {}
        Ok(false) => {
            eprintln!(
                "fno agent {command_name}: {name} is live, but no registry row carries \
                 session {}; the row was removed while the relaunch ran.",
                plan.session_id
            );
            return 16;
        }
        Err(e) => {
            eprintln!("fno agent {command_name}: registry flip failed: {e}");
            return 16;
        }
    }

    append_agents_event(
        &trace_events_path(home),
        event_kind,
        &[
            ("name", Value::String(name.to_string())),
            ("provider", Value::String("claude".to_string())),
            ("session_id", Value::String(plan.session_id.clone())),
            ("cwd", Value::String(plan.cwd.clone())),
        ],
    );
    eprintln!(
        "{name} is live again under {} (same session id).",
        plan.session_id
    );
    eprintln!("`fno agent session attach {name}` to drop in.");
    0
}

/// True iff `s` is a lowercase `8-4-4-4-12` hex UUID (the shape `claude --resume`
/// accepts). Guards the dead-arm argv so a malformed/empty recorded uuid can
/// never reach `claude --resume` (Failure Modes / Boundaries); the parked
/// route reuses it for the same reason before it addresses a session.
pub(crate) fn is_uuid_shaped(s: &str) -> bool {
    let groups = [8usize, 4, 4, 4, 12];
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == groups.len()
        && parts.iter().zip(groups).all(|(p, n)| {
            p.len() == n
                && p.chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        })
}

/// The relaunch `Command` for a reentry plan: identity stamps and the plan's
/// env. One builder so the dead-arm confirm and the parked route's revive
/// stamp the same identity and env on every launch shape.
fn relaunch_command(plan: &crate::reentry::ReentryPlan) -> std::process::Command {
    let mut command = std::process::Command::new(&plan.argv[0]);
    command.args(&plan.argv[1..]).current_dir(&plan.cwd);
    // Identity first, so a plan env entry can still override it: the
    // resumed serving process inherits none of the env the original spawn
    // carried (measured: FNO_AGENT_SELF absent from the resumed process),
    // so this stamp is the only carrier of the fno name.
    crate::claims::stamp_command_env(
        &mut command,
        Some(&plan.name),
        "claude",
        Some(&plan.session_id),
    );
    crate::spawn::git_identity::stamp(&mut command);
    if let Some(node) = plan.node.as_deref().filter(|n| !n.is_empty()) {
        command.env("FNO_NODE", node);
    }
    for (key, value) in &plan.env {
        command.env(key, value);
    }
    crate::claude_supervisor::strip_route_carriers(&mut command);
    command
}

fn with_supervisor_guard_then_relaunch<T>(
    plan: &crate::reentry::ReentryPlan,
    guard: impl FnOnce(&crate::reentry::ReentryPlan) -> crate::claude_supervisor::BirthVerdict,
    relaunch: impl FnOnce() -> T,
) -> Result<T, (i32, String)> {
    match guard(plan) {
        crate::claude_supervisor::BirthVerdict::Refuse(reason) => {
            Err((crate::claude_supervisor::BIRTH_REFUSED_EXIT, reason))
        }
        _ => Ok(relaunch()),
    }
}

/// True when a reentry mechanism returns to the shell, so a delivery can
/// follow it. `respawn` restarts the saved job. `bg-resume` is what
/// `resolve_reentry` returns once the daemon reaper has taken
/// `jobs/<short>/state.json`, and `claude --bg --resume` brings that row back
/// under the SAME id. `resume` is the mux arm: it opens a FOREGROUND session
/// on a pane and would hang this command, so it can never precede a delivery.
fn mechanism_can_revive(mechanism: &str) -> bool {
    matches!(mechanism, "respawn" | "bg-resume")
}

/// True when the claude daemon roster still lists a worker for the session.
fn daemon_roster_has_worker(session_uuid: &str) -> bool {
    crate::claude_roster::ClaudeRoster::load_default()
        .map(|roster| roster.find(session_uuid).is_some())
        .unwrap_or(false)
}

/// The lowercased `claude agents` state for one short id, or `None` when the
/// snapshot does not list the row (a down daemon reads as unlisted, so the
/// caller keeps today's path instead of guessing).
///
/// Ambient by design, not by oversight. A row launched under an isolated
/// `CLAUDE_CONFIG_DIR` is absent from this read, so it never reaches the
/// parked arm and keeps the path it had before. The union reader would
/// classify it, but the revive and the control-socket delivery below it are
/// ambient too (`mail_inject` and the ask lane share that), so classifying a
/// row this lane cannot then reach would respawn it in the WRONG account
/// namespace. Carrying the account through state, worker lookup and
/// injection is the port that fixes it, and it is the whole lane's work.
fn parked_roster_state(short_id: &str) -> Option<String> {
    crate::claude_roster::read_all_agents()
        .find(short_id)
        .and_then(|row| row.state.clone())
        .map(|s| s.to_ascii_lowercase())
}

/// The sender name a resume delivery carries: a caller-passed `--from-name`
/// wins; otherwise the caller's own session id's first 8 characters;
/// otherwise `unknown`, with the remedy on stderr. A daemon-spawned resume
/// with no session identity still delivers, under a name that claims no
/// authority.
fn resume_sender_name(home: &AgentsHome, from_name: Option<&str>) -> String {
    crate::system_sender::stamp_or_unknown(from_name, || {
        let get = |k: &str| std::env::var(k).ok();
        crate::spawn_context::resolve_self_identity(&get, None, None, home)
            .session_id
            .map(|id| id.chars().take(8).collect())
    })
}

/// True when `message` is the wake's own mail turn: `mail send` hands the
/// wake its delivered text, a header line the store backs, then the body.
/// That turn is framed already, and the container's forgery check would
/// refuse the header it carries, so a backed single-header turn goes through
/// as is. Everything else, an unbacked header or a second header or tag in
/// the body included, takes the container and its refusal.
fn is_own_mail_turn(message: &str, lookup: impl Fn(&str) -> Option<String>) -> bool {
    use crate::mail_header::{body_holds_header_line, classify, verified_sender, Framing};
    let head = message.trim_start();
    let rest = head.split_once('\n').map_or("", |(_, rest)| rest);
    classify(head) == Framing::Header
        && verified_sender(head, lookup).is_some()
        && !body_holds_header_line(rest)
        && !crate::mail_inject::contains_fno_mail_tag_anywhere(head)
}

/// Bring a parked session whose daemon worker is gone back up, then wait for
/// it to reappear on the roster. Every failure prints its own line naming the
/// step and returns the exit code it maps to.
fn revive_parked_claude_session(
    home: &AgentsHome,
    name: &str,
    row_name: &str,
    session_id: &str,
    short_id: &str,
    session_uuid: &str,
    cwd: &str,
) -> Result<(), (i32, String)> {
    // A revive brings the session back from down: the same second-writer
    // gate the relaunch arm runs, before anything launches.
    if let Some(code) = crate::resume_gate::gate_and_reserve(home, row_name, session_id, "claude") {
        return Err((code, "node-held".to_string()));
    }
    if let Err((code, msg)) = acquire_resume_session_claim(session_uuid, None, None) {
        eprintln!("{msg}");
        return Err((code, "claim-held".to_string()));
    }
    let plan = match crate::reentry::resolve_reentry(
        &home.registry_json(),
        row_name,
        crate::reentry::ReentryTransition::Resume,
        None,
        Some(cwd),
        Some(home),
    ) {
        Ok(plan) => plan,
        Err(reason) => {
            eprintln!("fno agent session resume: refused: {reason}");
            return Err((crate::reentry::REENTRY_REFUSED_EXIT, "reentry".to_string()));
        }
    };
    if !mechanism_can_revive(&plan.mechanism) {
        eprintln!(
            "fno agent session resume: {name} ({short}) comes back on a foreground pane \
             ({mechanism}), so the message was NOT delivered. Run fno agent session resume {name} \
             without -m first, then send it again.",
            short = short_id,
            mechanism = plan.mechanism
        );
        return Err((16, "no-saved-job".to_string()));
    }
    let status = match with_supervisor_guard_then_relaunch(
        &plan,
        |plan| crate::claude_supervisor::guard_birth_for_plan(&plan.env),
        || relaunch_command(&plan).status(),
    ) {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            eprintln!("fno agent session resume: failed to plan argv run: {e}");
            return Err((16, "launch-failed".to_string()));
        }
        Err(e) => {
            if e.0 == crate::claude_supervisor::BIRTH_REFUSED_EXIT {
                return Err(e);
            }
            eprintln!("fno agent session resume: failed to plan argv run: {e:?}");
            return Err((16, "launch-failed".to_string()));
        }
    };
    if !status.success() {
        eprintln!(
            "fno agent session resume: {} for {name} exited {}; the message was NOT delivered.",
            plan.argv.join(" "),
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string())
        );
        return Err((16, "respawn-exited".to_string()));
    }
    for attempt in 0..15u32 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        if daemon_roster_has_worker(session_uuid) {
            return Ok(());
        }
    }
    eprintln!(
        "fno agent session resume: respawned {name}, but it did not come back on the claude daemon \
         roster within 15s. The message was NOT delivered."
    );
    Err((16, "no-roster-worker".to_string()))
}

/// Deliver `resume <name> -m` to a claude row that `claude agents` lists as
/// parked (`blocked`, `done`, `stopped`, `failed`). `None` means "not this
/// arm" and the caller keeps today's path; `Some(code)` is the exit code.
/// The harness state decides, not the transcript truth, so this serves the
/// live arm and the dead arm alike.
pub(crate) fn parked_claude_route(
    harness: &str,
    entry: &Value,
    name: &str,
    row_name: &str,
    cwd: &str,
    message: Option<&str>,
    from_name: Option<&str>,
    home: &AgentsHome,
) -> Option<i32> {
    // Mirror `_with`'s own applicability gate (harness, a real message, a
    // claude short id and a UUID-shaped session) before resolving a sender:
    // a row this route would not take anyway must read None ("not this
    // arm").
    if harness.as_harness() != Harness::Claude || message.is_none() {
        return None;
    }
    let short_id = entry.get("short_id").and_then(Value::as_str).unwrap_or("");
    if short_id.is_empty() {
        return None;
    }
    let session_uuid = full_session_id(entry);
    if session_uuid.is_empty() {
        return None;
    }
    // `_with`'s own roster-state gate (1): a row the snapshot does not list,
    // or lists working/busy, is not this route's to take - it keeps today's
    // path (live-attach), which never needed a sender. Only a row ALREADY
    // blocked/done/stopped/failed reaches the point where a sender matters.
    let Some(state) = parked_roster_state(short_id) else {
        return None;
    };
    if !matches!(state.as_str(), "blocked" | "done" | "stopped" | "failed") {
        return None;
    }
    let from = resume_sender_name(home, from_name);
    let rulings = crate::decision_index::default_store_live()
        .map(|index| index.rows)
        .unwrap_or_default();
    parked_claude_route_with(
        harness,
        entry,
        name,
        cwd,
        message,
        &from,
        home,
        None,
        &rulings,
        parked_roster_state,
        |_, uuid| daemon_roster_has_worker(uuid),
        |short, uuid| {
            revive_parked_claude_session(
                home,
                name,
                row_name,
                crate::client_commands::resume_session_id(entry, harness),
                short,
                uuid,
                cwd,
            )
        },
        |uuid, wrapped| {
            crate::mail_inject::deliver_via_control_sock(
                uuid,
                wrapped,
                crate::mail_inject::DEFAULT_ATTEMPTS,
                crate::mail_inject::DEFAULT_INTERVAL_MS,
                crate::mail_inject::default_enter_delay_ms(
                    crate::mail_inject::MailInjectHarness::Claude,
                ),
            )
            .map_err(|e| e.to_string())
        },
        std::thread::sleep,
    )
}

fn deliver_working_mail(
    name: &str,
    short_id: &str,
    message: &str,
    from_name: Option<&str>,
    mut run_mail: impl FnMut(&[String]) -> (i32, String, String),
) -> i32 {
    // The send door heads the body and writes the row itself.
    drop(HEADED.take());
    let body = crate::mail_header::display_body(message);
    let mut argv: Vec<String> = ["fno", "mail", "send", name, "--body", &body]
        .iter()
        .map(|part| part.to_string())
        .collect();
    if let Some(arm) = from_name {
        argv.push("--from-name".into());
        argv.push(arm.to_string());
    }
    let (code, stdout, stderr) = run_mail(&argv);
    if code != 0 {
        eprint!("{stderr}");
        print!("{stdout}");
        return code;
    }
    let receipt = crate::mail_inject::mail_send_receipt(&stdout);
    if crate::mail_inject::mail_send_accepted(code, &stdout) {
        println!("fno agent session resume: '{name}' ({short_id}) is 'Working'; delivered live: {receipt}");
        0
    } else {
        eprintln!(
            "fno agent session resume: '{name}' ({short_id}) is 'Working'; the message was NOT delivered live. {receipt}. It lands at the session's next turn boundary. Do not resend it."
        );
        16
    }
}

fn claude_live_mail_runner(argv: &[String]) -> (i32, String, String) {
    match std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output_bounded(LOCAL_SECS)
    {
        Ok(output) => (
            output.status.code().unwrap_or(1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ),
        Err(error) => (1, String::new(), error.to_string()),
    }
}

/// The full session id a claude row records, "" when it records none.
/// `claude_session_uuid` never serializes, so a typed row carries only
/// `harness_session_id`; the short id is never an answer here.
pub(crate) fn full_session_id(entry: &Value) -> &str {
    ["claude_session_uuid", "harness_session_id"]
        .into_iter()
        .filter_map(|key| entry.get(key).and_then(Value::as_str))
        .map(str::trim)
        .find(|id| is_uuid_shaped(id))
        .unwrap_or("")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn claude_live_route(
    entry: &Value,
    name: &str,
    row_name: &str,
    cwd: &str,
    message: Option<&str>,
    message_already_queued: bool,
    from_name: Option<&str>,
    reentry_plan: Option<&crate::reentry::ReentryPlan>,
    home: &AgentsHome,
) -> i32 {
    claude_live_route_with(
        entry,
        name,
        row_name,
        cwd,
        message,
        message_already_queued,
        from_name,
        reentry_plan,
        home,
        None,
        crate::claude_roster::read_all_agents_in,
        |daemon_dir, projects_base, session, wrapped| {
            crate::mail_inject::deliver_via_control_sock_in(
                daemon_dir,
                projects_base,
                session,
                wrapped,
                crate::mail_inject::DEFAULT_ATTEMPTS,
                crate::mail_inject::DEFAULT_INTERVAL_MS,
                crate::mail_inject::default_enter_delay_ms(
                    crate::mail_inject::MailInjectHarness::Claude,
                ),
            )
            .map_err(|reason| reason.to_string())
        },
        claude_live_mail_runner,
    )
}

#[allow(clippy::too_many_arguments)]
fn claude_live_route_with<F, I, M>(
    entry: &Value,
    name: &str,
    row_name: &str,
    cwd: &str,
    message: Option<&str>,
    message_already_queued: bool,
    from_name: Option<&str>,
    reentry_plan: Option<&crate::reentry::ReentryPlan>,
    home: &AgentsHome,
    claims_root: Option<&Path>,
    read_roster: F,
    mut inject: I,
    mut run_mail: M,
) -> i32
where
    F: Fn(Option<&Path>) -> crate::claude_roster::ClaudeAgentsSnapshot,
    I: FnMut(&Path, &Path, &str, &str) -> Result<(), String>,
    M: FnMut(&[String]) -> (i32, String, String),
{
    let short_id = entry.get("short_id").and_then(Value::as_str).unwrap_or("");
    if short_id.is_empty() {
        eprintln!("fno agent session resume: claude row {name} has no short id");
        return 16;
    }
    let session_uuid = full_session_id(entry);
    if session_uuid.is_empty() {
        eprintln!("fno agent session resume: no valid claude session id for {name} ({short_id})");
        return 16;
    }
    let config_dir = reentry_plan
        .and_then(|plan| plan.env.get("CLAUDE_CONFIG_DIR"))
        .map(Path::new);
    let pins = plan_pins(reentry_plan);
    let pins = (pins.0.as_deref(), pins.1.as_deref());
    let snapshot = read_roster(config_dir);
    let Some(row) = snapshot.find(short_id) else {
        // A known roster that lacks the row is affirmative death no process
        // answered: the live-wake route got here on a stale fno truth view.
        // Run the relaunch the refusal used to print. A failed or partial
        // read keeps the refusal, since absence there proves nothing.
        if snapshot.is_known() {
            let wake = if message_already_queued {
                None
            } else {
                message
            };
            return relaunch_exited_claude(
                home,
                name,
                row_name,
                short_id,
                session_uuid,
                cwd,
                wake,
                entry,
            );
        }
        return live_claude_missing_row(
            name,
            short_id,
            session_uuid,
            cwd,
            "the claude roster could not be read in full, so a missing row proves nothing",
            pins,
        );
    };
    let Some(state) = row.state.as_deref().filter(|state| !state.is_empty()) else {
        return live_claude_missing_row(
            name,
            short_id,
            session_uuid,
            cwd,
            "the roster row reports no state",
            pins,
        );
    };
    let state_lower = state.to_ascii_lowercase();
    if matches!(state_lower.as_str(), "working" | "busy") {
        if message_already_queued {
            eprintln!(
                "fno agent session resume: '{name}' ({short_id}) is 'Working'; \
                 the message is already queued and will not be resent."
            );
            return 16;
        }
        if let Some(message) = message {
            return deliver_working_mail(name, short_id, message, from_name, &mut run_mail);
        }
        let label = if state_lower == "working" {
            "Working"
        } else {
            "Busy"
        };
        println!("{name} ({short_id}): {label} -> {label}");
        return 0;
    }
    let message = if message_already_queued {
        None
    } else {
        message
    };
    if state_lower == "done" {
        if let Some(message) = message {
            eprintln!(
                "fno agent session resume: '{name}' ({short_id}) is '{state_lower}'; it was not woken and the message '{message}' was NOT delivered. Re-run without --message for a bare no-op resume, or `fno agent session attach {name}` to deliver it yourself."
            );
            return 16;
        }
        println!("{name} ({short_id}): Done -> Done");
        return 0;
    }

    let launch_account = reentry_plan
        .map(|plan| plan.launch_account.as_str())
        .filter(|account| !account.is_empty() && *account != "unknown")
        .or_else(|| {
            entry
                .get("launch_account")
                .and_then(Value::as_str)
                .filter(|account| !account.is_empty() && *account != "unknown")
        });
    let route_settings_path = reentry_plan
        .and_then(|plan| plan.route_settings_path.as_deref())
        .or_else(|| entry.get("route_settings_path").and_then(Value::as_str));
    let provider = entry.get("provider").and_then(Value::as_str).or_else(|| {
        reentry_plan.and_then(|plan| plan.env.get("FNO_ROUTE_PROVIDER").map(String::as_str))
    });
    let routed = route_settings_path.is_some_and(|path| !path.is_empty());
    let non_anthropic = provider.is_some_and(|value| !value.is_empty() && value != "anthropic");
    if launch_account.is_none() && (routed || non_anthropic) {
        let shape = if routed {
            "routed".to_string()
        } else {
            format!("on provider {provider:?}")
        };
        eprintln!(
            "fno agent session resume: agent '{row_name}' is {shape} and records no launch account; waking it would guess a namespace and bill the wrong account. Restamp the row or re-spawn the worker."
        );
        return 3;
    }

    let text = message.unwrap_or(RESUME_WAKE_MESSAGE);
    let sender = resume_sender_name(home, from_name);
    let framed = if is_own_mail_turn(text, crate::chats::message_sender) {
        Ok(text.to_string())
    } else {
        crate::claude_ask::build_cross_session_container(text, &sender)
    };
    let wrapped = match framed {
        Ok(wrapped) => wrapped,
        Err(reason) => {
            eprintln!("fno agent session resume: {reason}");
            return 2;
        }
    };
    let daemon_dir = crate::claude_roster::daemon_dir_in(config_dir);
    let projects_base = config_dir
        .map(|dir| dir.join("projects"))
        .unwrap_or_else(crate::claude_drive::claude_projects_dir);
    let state_label = display_roster_state(&state_lower);
    let mut inject_with_roots =
        |session: &str, wrapped: &str| inject(&daemon_dir, &projects_base, session, wrapped);
    match deliver_after_claim_with(
        home,
        name,
        "claude",
        cwd,
        short_id,
        session_uuid,
        &wrapped,
        false,
        Some(&state_label),
        claims_root,
        &mut inject_with_roots,
        |_| {},
    ) {
        Ok(()) => 0,
        Err(DeliveryRefusal::Claim { code, msg }) => {
            eprintln!("{msg}");
            code
        }
        Err(DeliveryRefusal::Inject { reason }) => {
            eprintln!(
                "fno agent session resume: '{name}' ({short_id}) is '{state_lower}'; the message was NOT delivered ({reason})."
            );
            16
        }
    }
}

fn display_roster_state(state: &str) -> String {
    let mut chars = state.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// The transcript id a relaunch continues: the recorded uuid when shaped,
/// else the newest transcript file whose name starts with the short id.
/// `None` means no transcript exists to seed from.
fn exited_relaunch_transcript(
    claude_home: &ClaudeHome,
    short_id: &str,
    session_uuid: &str,
) -> Option<String> {
    if is_uuid_shaped(session_uuid) {
        return Some(session_uuid.to_string());
    }
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for projects in claude_home.project_dirs() {
        let Ok(per_project) = std::fs::read_dir(&projects) else {
            continue;
        };
        for slug in per_project.flatten() {
            let Ok(per_slug) = std::fs::read_dir(slug.path()) else {
                continue;
            };
            for f in per_slug.flatten() {
                let name = f.file_name();
                let lossy = name.to_string_lossy();
                let Some(stem) = lossy.strip_suffix(".jsonl") else {
                    continue;
                };
                if !stem.starts_with(short_id) {
                    continue;
                }
                let modified = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().map_or(true, |(t, _)| modified > *t) {
                    best = Some((modified, stem.to_string()));
                }
            }
        }
    }
    best.map(|(_, uuid)| uuid)
}

fn transcript_exists(claude_home: &ClaudeHome, uuid: &str) -> bool {
    claude_home.project_dirs().iter().any(|projects| {
        std::fs::read_dir(projects)
            .map(|per_project| {
                per_project
                    .flatten()
                    .any(|slug| slug.path().join(format!("{uuid}.jsonl")).is_file())
            })
            .unwrap_or(false)
    })
}

/// The newest `custom-title` the user set on this transcript (what claude
/// shows as the session name), or `None` when it has none.
fn transcript_custom_title(claude_home: &ClaudeHome, uuid: &str) -> Option<String> {
    let file = claude_home.project_dirs().iter().find_map(|projects| {
        std::fs::read_dir(projects)
            .ok()?
            .flatten()
            .find_map(|slug| {
                let path = slug.path().join(format!("{uuid}.jsonl"));
                path.is_file().then_some(path)
            })
    })?;
    crate::claude_drive::newest_custom_title(&file)
}

/// The row name a relaunch gives the session. A row that carries a real name
/// keeps it. An adopted row is named by its short id, which says nothing, so
/// it takes the name the user gave the conversation in the harness.
fn relaunch_name(
    home: &AgentsHome,
    claude_home: &ClaudeHome,
    row_name: &str,
    short_id: &str,
    uuid: &str,
) -> String {
    if row_name != short_id && row_name != uuid {
        return row_name.to_string();
    }
    if let Some(carried) = crate::wake_name::lookup_beside(&home.registry_json(), uuid) {
        if !crate::wake_name::is_session_id_name(&carried.name, uuid) {
            return carried.name;
        }
    }
    transcript_custom_title(claude_home, uuid)
        .filter(|title| crate::wake_name::spawn_safe_name(title))
        .unwrap_or_else(|| row_name.to_string())
}

/// The exited-row relaunch: a full, warning-free roster that lacks
/// the row is affirmative death no process answered, and the recovery is one
/// command, claude's own `--bg --resume` (the spawn command's resume axis is
/// retired). Run it as a child in the session's cwd, which keys the
/// transcript, and let its exit answer; the resumed session adopts its own
/// fleet row at SessionStart. Refuse only when no transcript exists to seed
/// from. A wake message seeds the fork as its opening prompt.
///
/// The launch is the row's own re-entry plan, so the recorded route and
/// account ride it. A plan that cannot be built refuses: a bare
/// `claude --bg --resume` comes back on the account default model while the
/// row still names its route.
#[allow(clippy::too_many_arguments)]
pub(crate) fn relaunch_exited_claude(
    home: &AgentsHome,
    name: &str,
    row_name: &str,
    short_id: &str,
    session_uuid: &str,
    cwd: &str,
    message: Option<&str>,
    entry: &Value,
) -> i32 {
    let rulings = crate::decision_index::default_store_live()
        .map(|index| index.rows)
        .unwrap_or_default();
    // The caller just read a full roster without this row, so the plan does
    // not ask again: a listed job is not what it relaunches.
    let unlisted = ClaudeHome::from_env()
        .with_listing(crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()));
    let plan = crate::state::load_registry(&home.registry_json())
        .map_err(|e| e.to_string())
        .and_then(|registry| {
            let plan = crate::reentry::resolve_reentry_with(
                &registry,
                row_name,
                crate::reentry::ReentryTransition::Resume,
                None,
                &crate::reentry::account_binding,
                &unlisted,
                Some(cwd),
            );
            if let Some(row) = registry.entries.iter().find(|row| row.name == row_name) {
                let seen = plan.as_ref().map_err(String::as_str);
                crate::claude_access::after_plan(home, row, seen);
            }
            plan
        });
    let plan = match plan {
        Ok(plan) => plan,
        Err(reason) => {
            eprintln!("fno agent session resume: refused: {reason}");
            return crate::reentry::REENTRY_REFUSED_EXIT;
        }
    };
    relaunch_exited_claude_with(
        home,
        name,
        row_name,
        short_id,
        session_uuid,
        cwd,
        message,
        &plan,
        entry,
        &rulings,
        &ClaudeHome::from_env(),
    )
}

/// The seam: the transcript home injected so tests run on a literal tree.
#[allow(clippy::too_many_arguments)]
pub(crate) fn relaunch_exited_claude_with(
    home: &AgentsHome,
    name: &str,
    row_name: &str,
    short_id: &str,
    session_uuid: &str,
    cwd: &str,
    message: Option<&str>,
    plan: &crate::reentry::ReentryPlan,
    entry: &Value,
    rulings: &[Value],
    claude_home: &ClaudeHome,
) -> i32 {
    let pins = plan_pins(Some(plan));
    let uuid = match exited_relaunch_transcript(claude_home, short_id, session_uuid) {
        Some(uuid) if transcript_exists(claude_home, &uuid) => uuid,
        _ => {
            return live_claude_missing_row(
                name,
                short_id,
                session_uuid,
                cwd,
                "no transcript exists to relaunch from",
                (pins.0.as_deref(), pins.1.as_deref()),
            );
        }
    };
    // A stale pid proves nothing: `--bg --resume` on a held session copies it.
    if claude_home.session_held(&uuid) {
        eprintln!(
            "fno agent session resume: a live claude process still holds {uuid}, so a relaunch \
             would start a copy of it; attach it with `claude attach {short_id}` or stop it first"
        );
        return crate::reentry::REENTRY_REFUSED_EXIT;
    }
    let spawn_name = relaunch_name(home, claude_home, row_name, short_id, &uuid);
    // The same reads the parked route's revive owes (the fleet spawn door and
    // the node's park ruling), before the launch and before any claim lands.
    if let Some(code) = crate::resume_gate::revive_admission_refusal(
        home,
        entry,
        row_name,
        session_uuid,
        cwd,
        rulings,
    ) {
        return code;
    }
    // A down-route launch refuses when another holder took the node or PR:
    // the same gate the dead arm runs before its relaunch.
    if let Some(code) = crate::resume_gate::gate_and_reserve(home, row_name, &uuid, "claude") {
        return code;
    }
    eprintln!(
        "fno agent session resume: no process answered for {name} ({short}); relaunching \
         the transcript on a thread",
        short = short_id
    );
    // The plan's own route, model, effort and permission mode, under the
    // name and the id this relaunch chose.
    let launch: Vec<String> = ["claude", "--bg", "--name", &spawn_name, "--resume", &uuid]
        .into_iter()
        .map(str::to_string)
        .collect();
    let planned = plan.argv.get(1..).unwrap_or_default();
    let argv = crate::relaunch_flags::with_saved_flags(launch, planned, true);
    let mut command = std::process::Command::new("claude");
    command.args(argv.iter().skip(1));
    if !cwd.is_empty() {
        command.current_dir(cwd);
    }
    crate::claims::stamp_command_env(&mut command, Some(&spawn_name), "claude", Some(&uuid));
    crate::spawn::git_identity::stamp(&mut command);
    command.envs(&plan.env);
    crate::claude_supervisor::strip_route_carriers(&mut command);
    if let crate::claude_supervisor::BirthVerdict::Refuse(_) =
        crate::claude_supervisor::guard_birth_for_plan(&plan.env)
    {
        return crate::claude_supervisor::BIRTH_REFUSED_EXIT;
    }
    if let Some(message) = message {
        command.arg(message);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno agent session resume: relaunch failed to run claude: {e}");
            1
        }
    }
}

/// Exit 16: no live process answered and fno could not relaunch the session
/// itself. The line names the cause in words and the hand-run relaunch; the
/// code is documented in `resume --help`. The pin suffix carries the row's
/// launch model/effort so the pasted command cannot silently migrate the
/// session onto the account default.
fn live_claude_missing_row(
    name: &str,
    short_id: &str,
    session_id: &str,
    cwd: &str,
    cause: &str,
    pins: (Option<&str>, Option<&str>),
) -> i32 {
    let cd = if cwd.is_empty() {
        String::new()
    } else {
        format!("cd {cwd} && ")
    };
    let pin_args = pin_suffix(pins);
    eprintln!(
        "fno agent session resume: {name} ({short_id}) has no live process, and fno could not relaunch it by itself: {cause}.\nRelaunch it by hand: {cd}claude --bg --name {name} --resume {session_id}{pin_args}"
    );
    16
}

/// ` --model <m> --effort <e>` for the pins a relaunch must carry, "" when
/// both are absent.
fn pin_suffix(pins: (Option<&str>, Option<&str>)) -> String {
    let mut out = String::new();
    if let Some(model) = pins.0.filter(|m| !m.trim().is_empty()) {
        out.push_str(&format!(" --model {model}"));
    }
    if let Some(effort) = pins.1.filter(|e| !e.trim().is_empty()) {
        out.push_str(&format!(" --effort {effort}"));
    }
    out
}

/// The model/effort a re-entry plan pins on a relaunch, read back the same
/// way [`crate::reentry::ReentryPlan::carry_pins`] reads them. A plan that
/// names none carries nothing.
fn plan_pins(plan: Option<&crate::reentry::ReentryPlan>) -> (Option<String>, Option<String>) {
    let value_after = |flag: &str| -> Option<String> {
        plan.and_then(|p| {
            p.argv
                .iter()
                .position(|t| t == flag)
                .and_then(|i| p.argv.get(i + 1))
                .cloned()
        })
    };
    (value_after("--model"), value_after("--effort"))
}

/// What a delivery after the attach claim can be refused with: the
/// single-writer claim held (its own message names it), or the inject
/// missed after its retry.
enum DeliveryRefusal {
    Claim { code: i32, msg: String },
    Inject { reason: String },
}

/// Steps 5 to 7 of the parked route, shared with the dead arm's delivery:
/// the single-writer attach claim, the inject with one retry for a late
/// control.sock, the `agent_resumed` event and the delivered line. The
/// caller owns its own refusal line on `Err`.
#[allow(clippy::too_many_arguments)]
fn deliver_after_claim_with<I, S>(
    home: &AgentsHome,
    name: &str,
    harness: &str,
    cwd: &str,
    short_id: &str,
    session_uuid: &str,
    wrapped: &str,
    revived: bool,
    live_state: Option<&str>,
    claims_root: Option<&Path>,
    mut inject: I,
    sleep_fn: S,
) -> Result<(), DeliveryRefusal>
where
    I: FnMut(&str, &str) -> Result<(), String>,
    S: Fn(std::time::Duration),
{
    // The same single-writer key shared by both Claude resume arms, so two
    // attempts cannot type into one session at once.
    if let Err((code, msg)) = acquire_named_session_claim(
        &resume_attach_claim_key(short_id),
        short_id,
        claims_root,
        None,
    ) {
        return Err(DeliveryRefusal::Claim { code, msg });
    }
    let mut outcome = inject(session_uuid, wrapped);
    if let Err(reason) = &outcome {
        if revived && matches!(reason.as_str(), "not-injectable" | "attach-failed") {
            // A respawned worker binds its control.sock late; give it one
            // more beat before reporting the miss.
            sleep_fn(std::time::Duration::from_secs(1));
            outcome = inject(session_uuid, wrapped);
        }
    }
    match outcome {
        Ok(()) => {
            append_agents_event(
                &trace_events_path(home),
                "agent_resumed",
                &[
                    ("name", Value::String(name.to_string())),
                    ("provider", Value::String(harness.to_string())),
                    ("session_id", Value::String(session_uuid.to_string())),
                    ("cwd", Value::String(cwd.to_string())),
                ],
            );
            if let Some(state) = live_state {
                println!("{name} ({short}): {state} -> delivered", short = short_id);
            } else {
                eprintln!(
                    "fno agent session resume: {}delivered the message to {name} ({short}); the transcript shows it.",
                    if revived { "revived and " } else { "" },
                    short = short_id
                );
            }
            Ok(())
        }
        Err(reason) => Err(DeliveryRefusal::Inject { reason }),
    }
}

/// The seam: same steps as [`parked_claude_route`], with the roster state,
/// the worker lookup, the revive, the inject and the sleep injected so the
/// tests run on literal rows with no process env.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parked_claude_route_with<F, G, H, I, S>(
    harness: &str,
    entry: &Value,
    name: &str,
    cwd: &str,
    message: Option<&str>,
    from: &str,
    home: &AgentsHome,
    claims_root: Option<&Path>,
    rulings: &[Value],
    roster_state: F,
    roster_worker: G,
    revive: H,
    inject: I,
    sleep_fn: S,
) -> Option<i32>
where
    F: Fn(&str) -> Option<String>,
    G: Fn(&str, &str) -> bool,
    H: Fn(&str, &str) -> Result<(), (i32, String)>,
    I: Fn(&str, &str) -> Result<(), String>,
    S: Fn(std::time::Duration),
{
    if harness.as_harness() != Harness::Claude {
        return None;
    }
    let message = message?;
    let short_id = entry.get("short_id").and_then(Value::as_str).unwrap_or("");
    if short_id.is_empty() {
        return None;
    }
    let session_uuid = entry
        .get("claude_session_uuid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !is_uuid_shaped(session_uuid) {
        return None;
    }
    // 1. The harness state decides, not the transcript truth: a row the
    // snapshot does not list, or lists working/busy, keeps today's path.
    let state = roster_state(short_id)?;
    if !matches!(state.as_str(), "blocked" | "done" | "stopped" | "failed") {
        return None;
    }
    // 3. Wrap BEFORE any claim or revive: a forged container must refuse
    // without touching the session.
    let framed = if is_own_mail_turn(message, crate::chats::message_sender) {
        Ok(message.to_string())
    } else {
        crate::claude_ask::build_cross_session_container(message, from)
    };
    let wrapped = match framed {
        Ok(w) => w,
        Err(reason) => {
            eprintln!("fno agent session resume: {reason}");
            return Some(2);
        }
    };
    // 4. Revive only when the daemon roster lost the worker. The revive is
    // spawn-shaped: before it launches, the admission door reads the fleet
    // breaker's spawns scope and the node's park ruling. The read runs
    // before any claim is acquired, so a refusal leaves nothing lingering.
    let mut revived = false;
    if !roster_worker(short_id, session_uuid) {
        if let Some(code) = crate::resume_gate::revive_admission_refusal(
            home,
            entry,
            name,
            session_uuid,
            cwd,
            rulings,
        ) {
            return Some(code);
        }
        if let Err((code, _)) = revive(short_id, session_uuid) {
            return Some(code);
        }
        // The registry must read what the revive just made true.
        let row_name = entry["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        if !matches!(mark_revived_live(home, row_name, session_uuid), Ok(true)) {
            eprintln!(
                "fno agent session resume: revived {name}, but no registry row carries \
                 session {session_uuid}; the row still reads its old status."
            );
        }
        revived = true;
    }
    // 5 to 7: the claim, the inject with one retry, the event and the
    // delivered line are shared with the dead arm's delivery.
    match deliver_after_claim_with(
        home,
        name,
        harness,
        cwd,
        short_id,
        session_uuid,
        &wrapped,
        revived,
        None,
        claims_root,
        inject,
        sleep_fn,
    ) {
        Ok(()) => Some(0),
        Err(DeliveryRefusal::Claim { code, msg }) => {
            eprintln!("{msg}");
            Some(code)
        }
        Err(DeliveryRefusal::Inject { reason }) => {
            eprintln!(
                "fno agent session resume: {name} ({short}) is {state}; the message was NOT delivered ({reason}).",
                short = short_id
            );
            Some(16)
        }
    }
}

#[cfg(test)]
#[path = "resume_wake_tests.rs"]
mod tests;
