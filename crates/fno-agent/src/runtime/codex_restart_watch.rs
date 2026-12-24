//! The codex-restart watch arm: start a bounded codex pane again after the
//! shared codex server restarted.
//!
//! codex saves only the name of a permission profile with a thread. A pane's
//! client never sends the definition again, so after a restart it says that the
//! conversation is unavailable and refuses each submit. No key and no slash
//! command brings it back. A new client can attach, because
//! `fno agent session resume` loads the thread with its definition first.
//!
//! The new client starts in a tab of its own. When its composer shows, it takes
//! the seat of the stopped pane, and the text that a person left there goes with
//! it. Until then the stopped pane stays, so a failed resume loses nothing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::codex_inject::{CodexDaemonAdapter, PaneClient};
use crate::harness::Harness;
use crate::paths::AgentsHome;
use crate::state::RegistryEntry;

pub const CODEX_RESTART_WATCH_INTERVAL_S: u64 = 30;

/// codex needs a moment to reconnect and to print its notice. After this, a
/// pane without the notice is one that works.
const SETTLE: Duration = Duration::from_secs(120);
/// Resumes tried for one pane and one server start.
const TRIES: u32 = 3;
/// Half seconds that a new client gets to show its composer.
const READY_POLLS: u32 = 60;

/// Runs `fno` with these arguments and this input. `None` when it failed.
type Fno<'a> = &'a dyn Fn(&[&str], Option<&str>) -> Option<String>;

/// The mux server that holds the pane of a row.
struct Mux<'a> {
    fno: Fno<'a>,
    session: &'a str,
}

impl Mux<'_> {
    fn pane(&self, act: &str, args: &[&str]) -> Option<String> {
        self.pane_with(act, args, None)
    }

    fn pane_with(&self, act: &str, args: &[&str], input: Option<&str>) -> Option<String> {
        let mut argv = vec!["mux", "pane", act, "--server", self.session];
        argv.extend(args);
        (self.fno)(&argv, input)
    }

    fn read(&self, pane: u64) -> Option<String> {
        self.pane("read", &[&pane.to_string()])
    }

    fn child(&self, pane: u64) -> Option<u32> {
        #[derive(serde::Deserialize)]
        struct Pane {
            pane_id: u64,
            child_pid: Option<u32>,
        }
        let panes: Vec<Pane> = serde_json::from_str(&self.pane("ls", &["--json"])?).ok()?;
        panes.iter().find(|p| p.pane_id == pane)?.child_pid
    }

    fn draft(&self, pane: u64) -> Option<String> {
        composer(&self.read(pane)?)
    }
}

/// What one look at a pane says.
#[derive(Debug, PartialEq, Eq)]
enum Look {
    /// Nothing to do here.
    Works,
    /// Not known yet: codex gave no answer, or the notice is not there yet.
    Unclear,
    /// A person types in the stopped pane, or has a menu open there.
    Typing,
    Relaunched,
    /// The resume did not show a composer. The stopped pane is as it was.
    Failed,
}

/// What codex writes under its composer in a stopped pane.
const HINTS: [&str; 3] = ["? for shortcuts", "← for agents", " to view"];

/// The rows of codex's composer, the last block on the screen that starts with
/// `›`. codex draws a rule above and below it, or only shades it when it knows
/// the colors of the terminal. Then a hint under it is the one thing to cut: an
/// unknown one stays in the text, and nothing that a person typed gets lost.
fn composer_rows(screen: &str) -> Option<Vec<&str>> {
    let rows: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let start = rows.iter().rposition(|row| row.starts_with('›'))?;
    let is_rule = |row: &&str| row.starts_with("───");
    let mut block: Vec<&str> = rows.into_iter().skip(start).collect();
    if let Some(end) = block.iter().position(is_rule) {
        block.truncate(end);
    } else {
        // A menu takes the place of the composer and marks a row with `›` too.
        // Its last row names the keys.
        let last = block.iter().skip(1).rfind(|row| !row.is_empty());
        let is_key = |word: &str| ["enter", "esc"].contains(&word.to_lowercase().as_str());
        let mut words = last.into_iter().flat_map(|row| row.split([' ', '/']));
        if words.any(is_key) {
            return None;
        }
        let below = |row: &&str| row.is_empty() || HINTS.iter().any(|hint| row.contains(hint));
        while block.len() > 1 && block.last().is_some_and(below) {
            block.pop();
        }
    }
    let typed = |row: &&str| row.is_empty() || row.starts_with("  ");
    block.iter().skip(1).all(typed).then_some(block)
}

/// The text in codex's composer, as it was typed. `None` when the screen shows
/// no composer. codex marks rows that do not fit with an arrow, and a note
/// stands for them.
fn composer(screen: &str) -> Option<String> {
    // No row says how wide the pane is. The notice of codex fills one.
    let width = screen.lines().map(|row| row.trim_end().chars().count());
    let room = width.max()?.saturating_sub(3);
    let mut text = String::new();
    let mut last = None;
    for row in composer_rows(screen)? {
        let mark = if last.is_none() { "› " } else { "  " };
        let mut row = row.strip_prefix(mark).unwrap_or_default();
        if let Some(above) = row.strip_suffix('↑') {
            text.push_str("[lost when Codex restarted: the rows above]\n");
            row = above.trim_end();
        }
        let below = row.strip_suffix('↓');
        row = below.map_or(row, str::trim_end);
        if let Some(last) = last {
            text.push_str(joint(last, row, room));
        }
        text.push_str(row);
        if below.is_some() {
            text.push_str("\n[lost when Codex restarted: the rows below]");
        }
        last = Some(row);
    }
    let contract = crate::harness_capabilities::HarnessContract::packaged().ok()?;
    let empty = &contract.capabilities("codex").ok()?.composer_empty_marker;
    if empty.as_ref() == Some(&text) {
        text.clear();
    }
    Some(text)
}

/// What stood between two rows: codex wraps at `room` columns, after a space or
/// a hyphen, or inside a word that is longer than a row.
fn joint(row: &str, next: &str, room: usize) -> &'static str {
    let len = row.chars().count();
    let cut = |c: char| c == ' ' || c == '-';
    let word = next.split_inclusive(cut).next().unwrap_or(next).trim_end();
    let gap = usize::from(!row.ends_with('-'));
    if row.is_empty() || word.is_empty() || len + gap + word.chars().count() <= room {
        "\n"
    } else if gap == 0 || (len >= room && !row.contains(' ')) {
        ""
    } else {
        " "
    }
}

/// codex shows a pasted block or an image as a marker and keeps the content
/// itself, so that content is gone with the old client.
fn name_what_is_lost(draft: &str) -> String {
    static MARKER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let marker = MARKER.get_or_init(|| {
        regex::Regex::new(r"\[((?:Pasted Content|Image)[^\]]*)\]").expect("a static pattern")
    });
    let lost = "[lost when Codex restarted: $1]";
    marker.replace_all(draft, lost).into_owned()
}

/// codex's own words in a pane that takes no more input. A narrow pane wraps
/// them.
fn says_stopped(screen: &str) -> bool {
    let words: Vec<&str> = screen.split_whitespace().collect();
    let text = words.join(" ");
    text.contains("conversation is unavailable") || text.contains("is read-only or unavailable")
}

/// Look at the pane of `row`, and start its client again when it stopped.
fn look_at(
    row: &RegistryEntry,
    fno: Fno,
    client: &dyn Fn(&str, Option<u64>) -> PaneClient,
    rebind: &dyn Fn(&str, &str, u64, u32) -> bool,
    nap: &dyn Fn(Duration),
) -> Look {
    let (Some(seat), Some(thread)) = (&row.mux, row.harness_session_id.as_deref()) else {
        return Look::Works;
    };
    let session = seat.session.as_str();
    let (mux, pane) = (Mux { fno, session }, seat.pane_id);
    let Some(child) = mux.child(pane) else {
        return Look::Works;
    };
    match client(thread, crate::process_probe::process_start_time(child)) {
        // A person answers there, and a resume would load the thread anew.
        PaneClient::Takes | PaneClient::NoProfile => return Look::Works,
        PaneClient::Silent => return Look::Unclear,
        PaneClient::Unsure | PaneClient::Stopped => {}
    }
    // A person can open another conversation in this pane, and that one works.
    let Some(stopped) = mux.read(pane).filter(|screen| says_stopped(screen)) else {
        return Look::Unclear;
    };
    let Some(draft) = composer(&stopped) else {
        return Look::Typing;
    };
    nap(Duration::from_secs(1));
    if mux.draft(pane).as_ref() != Some(&draft) {
        return Look::Typing;
    }
    let Some(new) = start_client(row, &mux, pane, thread) else {
        return Look::Failed;
    };
    let new_child = mux.child(new).filter(|_| shows_composer(&mux, new, nap));
    let look = match new_child {
        None => Look::Failed,
        Some(_) if mux.draft(pane).as_ref() != Some(&draft) => Look::Typing,
        Some(_) => {
            let (old, new, old_child) = (pane.to_string(), new.to_string(), child.to_string());
            let swap = [
                old.as_str(),
                "--seat-to",
                &new,
                "--expect-child-pid",
                &old_child,
            ];
            // An answer that got lost says nothing, so the old pane decides.
            if mux.pane("kill", &swap).is_some() || mux.child(pane) != Some(child) {
                Look::Relaunched
            } else {
                Look::Failed
            }
        }
    };
    let (Look::Relaunched, Some(new_child)) = (&look, new_child) else {
        mux.pane("kill", &[&new.to_string()]);
        return look;
    };
    if !rebind(thread, session, new, new_child) {
        eprintln!(
            "codex restart watch: {}: the row keeps its old pane",
            row.name
        );
    }
    if !draft.is_empty() && !put_back(&mux, new, &draft) {
        eprintln!(
            "codex restart watch: {}: the draft did not go back",
            row.name
        );
    }
    look
}

/// Type `draft` as a paste, so that a row break is no Enter. Nobody sent this
/// text, so it goes over stdin and not into an argument that `ps` shows. The
/// audit row of this source keeps no copy of it.
fn put_back(mux: &Mux, pane: u64, draft: &str) -> bool {
    let paste = format!("\x1b[200~{}\x1b[201~", name_what_is_lost(draft));
    let pane = pane.to_string();
    let send = [
        pane.as_str(),
        "--raw",
        "--source",
        "codex-restart",
        "--stdin",
    ];
    mux.pane_with("send", &send, Some(&paste)).is_some()
}

/// `fno agent session resume` in a new tab of the workspace of `pane`. Returns
/// the new pane.
fn start_client(row: &RegistryEntry, mux: &Mux, pane: u64, thread: &str) -> Option<u64> {
    let node = row.node.as_deref();
    let name = row.name.as_str();
    let identity =
        crate::pane_relaunch::mesh_identity_assignments(name, row.harness_name(), node).ok()?;
    let binary = crate::pane_stop::fno_program();
    let pane = pane.to_string();
    let mut run = vec!["--at", &pane, "--tab", "new", "--cwd", &row.cwd];
    run.extend(["--fno-id", thread, "--", "env"]);
    run.extend(identity.iter().map(String::as_str));
    run.extend([binary.to_str()?, "agent", "session", "resume", name]);
    let said = mux.pane("run", &run)?;
    said.lines().find_map(|line| line.trim().parse().ok())
}

/// Whether the client shows its composer, twice in a row: a resume that fails
/// draws one first and then ends.
fn shows_composer(mux: &Mux, pane: u64, nap: &dyn Fn(Duration)) -> bool {
    let mut seen = 0;
    for _ in 0..READY_POLLS {
        nap(Duration::from_millis(500));
        let Some(screen) = mux.read(pane) else {
            return false;
        };
        let ready = !screen.contains("Resuming session") && composer(&screen).is_some();
        seen = if ready { seen + 1 } else { 0 };
        if seen == 2 {
            return true;
        }
    }
    false
}

fn candidate(row: &RegistryEntry) -> bool {
    row.harness_kind() == Harness::Codex
        && row.mux.is_some()
        && crate::state::is_non_terminal(row.status)
}

/// The start of the codex server that the arm works on, and how far it is.
#[derive(Default)]
struct Watch {
    server: Option<(u32, u64)>,
    since: Option<Instant>,
    settled: bool,
    failures: HashMap<String, u32>,
}

impl Watch {
    /// Whether a pass is due for this server start. The first one that the arm
    /// sees counts too: an fno upgrade restarts this daemon and codex.
    fn due(&mut self, server: (u32, u64)) -> bool {
        if self.server != Some(server) {
            *self = Watch {
                server: Some(server),
                since: Some(Instant::now()),
                ..Watch::default()
            };
        }
        !self.settled
    }

    /// Take the looks of one pass. A person who types and a resume that can be
    /// tried again keep the pass open. What is unclear closes after [`SETTLE`].
    fn take(&mut self, looks: Vec<(String, Look)>) -> usize {
        let late = self.since.is_none_or(|since| since.elapsed() >= SETTLE);
        self.settled = late;
        let mut relaunched = 0;
        for (name, look) in looks {
            match look {
                Look::Works | Look::Unclear => {}
                Look::Relaunched => relaunched += 1,
                Look::Typing => self.settled = false,
                Look::Failed => {
                    let failures = self.failures.entry(name).or_default();
                    *failures += 1;
                    self.settled &= *failures >= TRIES;
                }
            }
        }
        relaunched
    }

    fn gave_up(&self, name: &str) -> bool {
        self.failures.get(name).is_some_and(|tries| *tries >= TRIES)
    }
}

fn run_fno(args: &[&str], input: Option<&str>) -> Option<String> {
    let run = crate::pane_stop::run_fno_with(args, input).ok()?;
    run.ok
        .then(|| String::from_utf8_lossy(&run.stdout).into_owned())
}

fn run_tick(home: &AgentsHome, watch: &Mutex<Watch>, journal: &crate::loop_runtime::Journal) {
    let tick = |acted: usize, skipped: Option<&str>, detail: Option<&str>| {
        crate::tick_ledger::emit_tick(
            journal,
            "codex_restart_watch",
            crate::tick_ledger::SCHED_DAEMON,
            acted as u64,
            skipped,
            detail,
            CODEX_RESTART_WATCH_INTERVAL_S,
        )
    };
    let Some(server) = CodexDaemonAdapter::from_environment().provider_pid_start() else {
        return tick(0, Some("the start of the codex server is unread"), None);
    };
    let mut watch = watch.lock().unwrap_or_else(|e| e.into_inner());
    if !watch.due(server) {
        return tick(0, None, Some("the codex server is the same"));
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return tick(0, Some("registry unread"), None);
    };
    let rebind = |thread: &str, session: &str, pane: u64, child: u32| {
        crate::pane_rebind::rebind_codex(home, thread, session, pane, child)
    };
    let mut looks = Vec::new();
    for row in registry.entries.iter().filter(|row| candidate(row)) {
        if watch.gave_up(&row.name) {
            continue;
        }
        let client = &crate::codex_inject::pane_client;
        let look = look_at(row, &run_fno, client, &rebind, &std::thread::sleep);
        looks.push((row.name.clone(), look));
    }
    let detail = format!("looked at {} codex pane(s)", looks.len());
    tick(watch.take(looks), None, Some(&detail));
}

/// The arm's tick site: cadence gate, one-in-flight gate, then the pass on the
/// blocking pool, one pane after the other.
pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    let interval = Duration::from_secs(CODEX_RESTART_WATCH_INTERVAL_S);
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < interval)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let watch = Arc::clone(&arm.watch);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "codex_restart_watch", interval);
        let journal = crate::loop_runtime::Journal::new_raw(
            home.events_jsonl(),
            crate::daemon::global_events_path(&home),
        );
        run_tick(&home, &watch, &journal);
    });
}

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    watch: Arc<Mutex<Watch>>,
}

#[cfg(test)]
#[path = "codex_restart_watch_tests.rs"]
mod tests;
