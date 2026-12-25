//! The transcript tail reader behind the sideline's last-msg column.
//!
//! One question: what did this session last SAY? A registry row carries only
//! `last_message_at`; the text lives in the harness's transcript file, and
//! every harness lays those down differently. The reader answers in layers,
//! each harness-blind:
//!
//! 1. A row that names its own transcript (`log_path`) is read directly.
//! 2. Everything else goes through ONE shape-tolerant filename scan over the
//!    known transcript roots (claude projects dirs, isolated accounts, the
//!    codex sessions tree), matching a `.jsonl` stem that IS or ENDS in a
//!    wanted session uuid at up to three directory levels.
//!
//! Pure over the parsed text, batch-wide single scan, blocking I/O: callers
//! run it off the UI loop and degrade per-uuid, never fatally.

use crate::harness::{AsHarness, Harness};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Read the last `budget` bytes of `path` as a lossy UTF-8 string, dropping the
/// partial first line. Missing/unreadable -> None (caller degrades).
pub(crate) fn read_tail(path: &Path, budget: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(budget);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.take(budget).read_to_end(&mut buf).ok()?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        if let Some(nl) = text.find('\n') {
            text = text[nl + 1..].to_string();
        }
    }
    Some(text)
}

/// Env override for the claude transcript base dir, mirroring fno-agent'
/// `claude_drive::PROJECTS_DIR_ENV` so one variable redirects both crates.
pub const CLAUDE_PROJECTS_DIR_ENV: &str = "FNO_CLAUDE_PROJECTS_DIR";

/// A transcript's newest turns are its last few KB; the extended table wants one
/// line, so this is deliberately far smaller than the events budget.
const TRANSCRIPT_TAIL_BYTES: u64 = 64 * 1024;

/// Cap on a composed tail. The table truncates to its column anyway; this keeps
/// a pathological single-line turn from riding the wire at full length.
const TAIL_MAX_CHARS: usize = 160;

#[cfg(test)]
thread_local! {
    static TEST_PROJECTS_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Point this thread's transcript lookup at a scratch dir (test-only). A
/// thread-local, like the squad/view stores: this module's suite runs in
/// parallel, so a process-global env var would race across tests.
#[cfg(test)]
fn set_test_projects_dir(dir: Option<&Path>) {
    TEST_PROJECTS_DIR.with(|c| *c.borrow_mut() = dir.map(Path::to_path_buf));
}

/// The claude projects (transcript) base dir. Mirrors fno-agent'
/// `claude_drive::claude_projects_dir` - mirrored, not imported: the crates
/// share no types and the FILE is the contract (same rule as `roster_path`).
pub fn claude_projects_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = TEST_PROJECTS_DIR.with(|c| c.borrow().clone()) {
        return p;
    }
    if let Some(v) = std::env::var_os(CLAUDE_PROJECTS_DIR_ENV) {
        return PathBuf::from(v);
    }
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(v).join("projects");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude")
        .join("projects")
}

#[cfg(test)]
thread_local! {
    static TEST_SESSIONS_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Point this thread's sessions-tree lookup at a scratch dir (test-only),
/// mirroring `set_test_projects_dir`.
#[cfg(test)]
fn set_test_sessions_dir(dir: Option<&Path>) {
    TEST_SESSIONS_DIR.with(|c| *c.borrow_mut() = dir.map(Path::to_path_buf));
}

/// The codex sessions tree (`CODEX_HOME`, default `~/.codex`), whose
/// year/month/day layout holds rollout transcripts. Mirrored, not imported:
/// same rule as `claude_projects_dir` above.
fn codex_sessions_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = TEST_SESSIONS_DIR.with(|c| c.borrow().clone()) {
        return p;
    }
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".codex")
        })
        .join("sessions")
}

/// pi's sessions root: `$PI_CODING_AGENT_DIR/sessions`, else
/// `~/.pi/agent/sessions`. Files sit at `<encoded cwd>/<ts>_<uuid>.jsonl`.
fn pi_sessions_dir() -> PathBuf {
    pi_family_sessions_dir(".pi")
}

/// omp's sessions root, same layout under `~/.omp/agent/sessions`. Mirrors
/// `fno-agent`'s `spawn::omp::sessions_dir` (not importable: no crate edge).
/// With `PI_CODING_AGENT_DIR` set both roots are one dir, and the file's
/// name cannot say which harness wrote it.
fn omp_sessions_dir() -> PathBuf {
    pi_family_sessions_dir(".omp")
}

fn pi_family_sessions_dir(home_dir: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("sessions");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(home_dir)
        .join("agent")
        .join("sessions")
}

/// The store a transcript path lives in, and its path relative to that
/// store's root. The pair travels in a transfer bundle, so the receiving
/// machine rebuilds the same location under its own root.
pub fn classify_transcript_path(path: &Path) -> Option<(&'static str, PathBuf)> {
    let claude = claude_projects_dir();
    if let Ok(rel) = path.strip_prefix(&claude) {
        return Some(("claude", rel.to_path_buf()));
    }
    let codex = codex_sessions_dir();
    if let Ok(rel) = path.strip_prefix(&codex) {
        return Some(("codex", rel.to_path_buf()));
    }
    None
}

/// The local root of one transcript store, named the way
/// `classify_transcript_path` names it. A store this machine does not run
/// returns None.
pub fn transcript_store_root(store: &str) -> Option<PathBuf> {
    match store.as_harness() {
        Harness::Claude => Some(claude_projects_dir()),
        Harness::Codex => Some(codex_sessions_dir()),
        _ => None,
    }
}

/// A uuid safe to use as a path component. Registry content is untrusted and
/// lands in a path join, so anything but the transcript filename shape is
/// refused before it can escape the projects dir.
pub fn transcript_uuid_shaped(uuid: &str) -> bool {
    !uuid.is_empty() && uuid.len() <= 64 && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Locate the transcripts for `uuids` in ONE pass over the transcript roots.
///
/// The cwd-derived directory name is not a usable key: a worktree session's
/// registry `cwd` and the dir claude encoded from its own launch cwd disagree
/// for most live rows, so deriving the path would silently blank the column. The
/// filename carries the uuid, so scan for it - but scan ONCE for the whole batch. A
/// per-uuid scan re-walks every project dir (hundreds of them) per row, which
/// turns a fixed ~60ms tick cost into a per-row one.
///
/// The match is filename-shape tolerant up to `TRANSCRIPT_SCAN_DEPTH` directory
/// levels: claude lands exactly at `{uuid}.jsonl` one level down, while a codex
/// rollout sits three levels down as `rollout-<timestamp>-{uuid}.jsonl`. Both
/// are matched without naming either harness: a file whose `.jsonl` stem IS a
/// wanted uuid, or whose stem ENDS in one, matches. The uuid's fixed 36-char
/// width makes the suffix window exact, so a longer hex tail cannot read as a
/// uuid match.
pub(crate) fn find_transcripts(uuids: &[&str]) -> HashMap<String, PathBuf> {
    find_transcripts_in(&transcript_roots(), uuids)
}

/// [`find_transcripts`] over explicit roots.
pub(crate) fn find_transcripts_in(roots: &[PathBuf], uuids: &[&str]) -> HashMap<String, PathBuf> {
    let wanted: HashSet<&str> = uuids
        .iter()
        .filter(|u| transcript_uuid_shaped(u))
        .copied()
        .collect();
    let mut out = HashMap::new();
    if wanted.is_empty() {
        return out;
    }
    for root in roots {
        scan_transcript_dir(root, 0, &wanted, &mut out);
        if out.len() == wanted.len() {
            break; // every wanted transcript found; skip the rest
        }
    }
    out
}

/// The uuid suffix window: standard claude/codex session ids are 36 chars
/// (8-4-4-4-12). Any future harness rolling its transcripts under a prefix
/// with the same uuid shape matches; one with a different id shape is
/// expected to name its own `log_path` instead (the direct read above).
const UUID_LEN: usize = 36;

/// Deepest directory level (below a root) a transcript may sit at: claude's
/// `projects/<proj>/` is one, codex's `sessions/<year>/<month>/<day>/` is
/// three. Both covered without naming either harness.
const TRANSCRIPT_SCAN_DEPTH: usize = 3;

/// A directory named like a session id is never entered. Claude keeps one
/// beside each `{uuid}.jsonl` for subagent and tool sidecars, and those
/// folders outnumber the project dirs several times over, while no session
/// transcript lives inside one (subagent paths derive from the parent's).
/// Codex date folders and pi cwd folders never carry this shape.
fn session_sidecar_dir(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|n| n.len() == UUID_LEN && transcript_uuid_shaped(n))
}

fn scan_transcript_dir(
    dir: &Path,
    depth: usize,
    wanted: &HashSet<&str>,
    out: &mut HashMap<String, PathBuf>,
) {
    if depth > TRANSCRIPT_SCAN_DEPTH || out.len() == wanted.len() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return; // an absent/unreadable dir degrades to no tails, never fatal
    };
    for e in entries.flatten() {
        match e.file_type() {
            Ok(ft) if ft.is_dir() => {
                if !session_sidecar_dir(&e.file_name()) {
                    scan_transcript_dir(&e.path(), depth + 1, wanted, out);
                }
            }
            Ok(_) => {
                let name = e.file_name();
                let Some(name) = name.to_str() else { continue };
                let Some(stem) = name.strip_suffix(".jsonl") else {
                    continue;
                };
                let uuid = if wanted.contains(stem) {
                    stem
                } else if stem.len() > UUID_LEN {
                    &stem[stem.len() - UUID_LEN..]
                } else {
                    continue;
                };
                if wanted.contains(uuid) {
                    out.insert(uuid.to_string(), e.path());
                }
            }
            Err(_) => continue,
        }
        if out.len() == wanted.len() {
            return; // every wanted transcript found; skip the rest
        }
    }
}

/// Every directory that can hold a session transcript.
///
/// The ambient root first, then each ISOLATED account's `<config_dir>/projects`.
/// An isolated account relocates its whole config dir (`CLAUDE_CONFIG_DIR`), so
/// a worker launched under one writes its transcript there and not under the
/// server's own `~/.claude` - searching only the ambient root left the tail
/// column permanently empty for every such worker. Same account set the roster
/// union already reads, so the two agree on which accounts exist.
///
/// The codex sessions tree rides behind them: a codex rollout is findable by
/// uuid there and nowhere else. An absent tree degrades to no scan (the reader
/// below checks readability per root).
///
/// A test override replaces the whole list: a scratch dir is the only root.
pub(crate) fn transcript_roots() -> Vec<PathBuf> {
    #[cfg(test)]
    {
        // Either override replaces the WHOLE list: a scratch dir is the
        // only root, and the real codex tree stays out of the scan.
        if let Some(p) = TEST_SESSIONS_DIR.with(|c| c.borrow().clone()) {
            return vec![p];
        }
        if let Some(p) = TEST_PROJECTS_DIR.with(|c| c.borrow().clone()) {
            return vec![p];
        }
    }
    let mut roots = claude_roots();
    roots.push(codex_sessions_dir());
    let (pi, omp) = (pi_sessions_dir(), omp_sessions_dir());
    roots.push(pi.clone());
    if omp != pi {
        roots.push(omp);
    }
    roots.push(fno_agent::footnote_harness::transcript::sessions_root());
    roots
}

/// The claude transcript roots: the ambient projects dir first, then each
/// isolated account's, never the codex tree. [`transcript_roots`] appends
/// the codex tree behind these.
fn claude_roots() -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(p) = TEST_PROJECTS_DIR.with(|c| c.borrow().clone()) {
        return vec![p];
    }
    let mut roots = vec![claude_projects_dir()];
    roots.extend(
        crate::agents_view::isolated_account_dirs()
            .into_iter()
            .map(|(_, dir)| dir.join("projects")),
    );
    roots
}

/// The newest session id a harness has on disk: the session that started
/// most recently wins. `--chat <harness>:newest` resolves through this.
/// Claude scopes to the caller's project dir (its name maps every
/// non-alphanumeric char to `-`), so a busy worker session in another repo
/// never wins;
/// codex rollouts carry no per-project tree, so its arm walks the whole
/// sessions tree. Claude lands a bare `<uuid>.jsonl`; codex lands
/// `rollout-<timestamp>-<uuid>.jsonl`, so the trailing [`UUID_LEN`]
/// characters carry the id for both. An unreadable tree degrades to None.
pub fn newest_transcript(harness: &str) -> Option<String> {
    match harness {
        "claude" => newest_claude_in_project(&claude_project_slug(&std::env::current_dir().ok()?)),
        "codex" => newest_in(&[codex_sessions_dir()], |stem| {
            if !stem.starts_with("rollout-") || stem.len() < UUID_LEN {
                return None;
            }
            // A get() that answers None on a non-boundary keeps a hostile
            // multibyte filename from panicking the slice.
            let uuid = stem.get(stem.len() - UUID_LEN..)?;
            transcript_uuid_shaped(uuid).then(|| uuid.to_string())
        }),
        // `<ts>_<uuid>`: the trailing UUID_LEN chars carry the id.
        "pi" => newest_in(&[pi_sessions_dir()], pi_family_id),
        "omp" => newest_in(&[omp_sessions_dir()], pi_family_id),
        "footnote" | "fnh" => newest_in(
            &[fno_agent::footnote_harness::transcript::sessions_root()],
            |stem| transcript_uuid_shaped(stem).then(|| stem.to_string()),
        ),
        _ => None,
    }
}

fn pi_family_id(stem: &str) -> Option<String> {
    let uuid = stem.get(stem.len().checked_sub(UUID_LEN)?..)?;
    transcript_uuid_shaped(uuid).then(|| uuid.to_string())
}

/// The newest claude transcript in the project dir `slug` names, across
/// every claude root. Split from [`newest_transcript`] so a test can name
/// the slug: the process cwd is global and a test must not chdir.
fn newest_claude_in_project(slug: &str) -> Option<String> {
    let roots: Vec<PathBuf> = claude_roots().iter().map(|r| r.join(slug)).collect();
    newest_in(&roots, |stem| {
        (stem.len() == UUID_LEN && transcript_uuid_shaped(stem)).then(|| stem.to_string())
    })
}

/// Claude encodes a project's cwd into its dir name by mapping every
/// character outside a-zA-Z0-9 to `-` (read from the installed bundle's
/// slug function). A cwd whose slug runs past 200 characters gets a hash
/// suffix there that this walk does not replicate; such a cwd resolves no
/// project dir and the pin names the miss.
pub(crate) fn claude_project_slug(cwd: &Path) -> String {
    let mut s = String::new();
    for c in cwd.to_string_lossy().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else {
            // One dash per UTF-16 code unit, what claude's regex sees.
            s.push('-');
            if c.len_utf16() == 2 {
                s.push('-');
            }
        }
    }
    s
}

/// The harness whose transcript carries `id`: a `rollout-` stem is codex,
/// any other transcript claude names. An id no transcript carries has no
/// answer, and the caller falls back with the server's NotFound as the truth.
pub fn harness_of_session(id: &str) -> Option<&'static str> {
    let found = find_transcripts(&[id]);
    let path = found.get(id)?;
    // pi and omp files share one name shape, so the root that holds the
    // file names the harness.
    if path.starts_with(omp_sessions_dir()) {
        return Some("omp");
    }
    if path.starts_with(pi_sessions_dir()) {
        return Some("pi");
    }
    if path.starts_with(fno_agent::footnote_harness::transcript::sessions_root()) {
        return Some("footnote");
    }
    let stem = path.file_stem()?.to_str()?;
    Some(if stem.starts_with("rollout-") {
        "codex"
    } else {
        "claude"
    })
}

/// The newest id `pick` accepts among the `.jsonl` files under `roots`, by
/// file creation time (mtime as the fallback), to [`TRANSCRIPT_SCAN_DEPTH`]
/// levels.
fn newest_in(roots: &[PathBuf], pick: fn(&str) -> Option<String>) -> Option<String> {
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for root in roots {
        newest_under(root, 0, pick, &mut best);
    }
    best.map(|(_, id)| id)
}

fn newest_under(
    dir: &Path,
    depth: usize,
    pick: fn(&str) -> Option<String>,
    best: &mut Option<(std::time::SystemTime, String)>,
) {
    if depth > TRANSCRIPT_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return; // an absent/unreadable dir degrades to no newest, never fatal
    };
    for e in entries.flatten() {
        match e.file_type() {
            Ok(ft) if ft.is_dir() => newest_under(&e.path(), depth + 1, pick, best),
            Ok(_) => {
                let name = e.file_name();
                let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
                    continue;
                };
                let Some(id) = pick(stem) else {
                    continue;
                };
                // Creation time ranks: a still-writing session holds the
                // newest mtime forever. No birth time falls back to mtime.
                let Ok(rank) = e
                    .metadata()
                    .and_then(|m| m.created().or_else(|_| m.modified()))
                else {
                    continue;
                };
                if best.as_ref().is_none_or(|(at, _)| rank > *at) {
                    *best = Some((rank, id));
                }
            }
            Err(_) => continue,
        }
    }
}

/// The first non-empty line of one prose chunk, control-stripped and capped:
/// the display shape every harness's assistant text rides to the wire.
fn tail_line(chunk: &str) -> Option<String> {
    let Some(first) = chunk.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return None;
    };
    // A transcript is UNTRUSTED text that the client paints into the
    // terminal a character at a time, so an ESC sequence in an assistant
    // message would be replayed as terminal control rather than shown;
    // a tab or CR merely wrecks the table's column alignment. Strip
    // before the wire, matching `sanitize_name` / `sanitize_mail_text`
    // on the server side. The cap applies AFTER stripping, so control
    // padding cannot smuggle extra visible width past it.
    let clean: String = first
        .chars()
        .filter(|c| !c.is_control())
        .take(TAIL_MAX_CHARS)
        .collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_string())
}

/// The assistant prose texts of one transcript row: claude writes the block
/// list at the top level (`message.content`, tagged `text`); codex nests it
/// under `payload` (`response_item` message rows, tagged `output_text`).
/// Empty for a row that is not an assistant prose turn - tool output,
/// reasoning, and codex's encrypted internal `agent_message` rows (no role)
/// all fall out here.
fn prose_texts(val: &serde_json::Value) -> Vec<&str> {
    let (container, tag) = match val.get("type").and_then(|v| v.as_str()) {
        Some("assistant") => (val.get("message"), "text"),
        Some("response_item")
            if val.pointer("/payload/role").and_then(|v| v.as_str()) == Some("assistant")
                && val.pointer("/payload/type").and_then(|v| v.as_str()) == Some("message") =>
        {
            (val.get("payload"), "output_text")
        }
        _ => return Vec::new(),
    };
    let Some(blocks) = container
        .and_then(|c| c.get("content"))
        .and_then(|c| c.as_array())
    else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(|v| v.as_str()) == Some(tag))
        .filter_map(|b| b.get("text").and_then(|v| v.as_str()))
        .collect()
}

/// The most recent assistant text in a transcript tail, as one display line.
///
/// Pure over the tail text so the scan is testable without a transcript. Walks
/// backward to the newest row carrying assistant prose and takes its first
/// non-empty line: a turn whose content is all tool-use has no prose to show,
/// so it is skipped rather than rendered as an empty cell that reads like "no
/// activity". A codex rollout whose window holds no prose still carries its
/// last `task_complete` event - the summary codex's own status line shows -
/// which answers only after every prose row has failed to qualify. Returns
/// `None` when nothing qualifies - the caller renders an empty cell, never a
/// placeholder.
pub(crate) fn compose_tail(text: &str) -> Option<String> {
    let mut codex_summary: Option<String> = None;
    for line in text.lines().rev() {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue; // a torn or alien line is skipped, never fatal
        };
        if let Some(tail) = prose_texts(&val).into_iter().find_map(tail_line) {
            return Some(tail);
        }
        if val.get("type").and_then(|v| v.as_str()) == Some("event_msg")
            && val.pointer("/payload/type").and_then(|v| v.as_str()) == Some("task_complete")
            && codex_summary.is_none()
        {
            codex_summary = val
                .pointer("/payload/last_agent_message")
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
    }
    codex_summary.as_deref().and_then(tail_line)
}

/// The most recent assistant line per session, for the extended table's
/// tail column: `{session_uuid: tail}`.
///
/// Each key is `(uuid, log_path)`: a row that names its own transcript is read
/// DIRECTLY (a rollout lives outside every claude projects dir, and a third
/// harness will name a third layout), and only the rest go to the one
/// filename-shape glob. A row whose log_path read yields no prose still joins
/// the glob, so a missing or tee-shaped file degrades instead of blanking.
///
/// A uuid with no transcript, or a transcript with no assistant prose, is simply
/// ABSENT from the map - the row then renders an empty cell (data honesty: never
/// a fabricated or placeholder value). Every failure degrades per-uuid and
/// recovers on the next tick (AC6-FR); nothing here can fail the batch.
///
/// Blocking I/O. Callers run it off the UI loop, gated on the row set moving.
pub fn session_tails(keys: &[(String, Option<String>)]) -> HashMap<String, String> {
    // The stateless front: the root walk runs on every call, which is the
    // documented contract of this fn and what a one-shot caller wants.
    TailReader::with_rescan_every(std::time::Duration::ZERO).tails(keys)
}

/// How often a repeated reader re-walks the transcript roots for uuids that
/// still have no cached path. A transcript file appears once and then only
/// grows, so discovery is rare and re-reading the KNOWN paths is the whole
/// steady-state cost; pacing the walk keeps a 1s viewer tick from re-walking
/// hundreds of project dirs per second (one such walk is ~60ms, and a single
/// unfindable uuid defeats the walk's early exit, so the fleet case always
/// pays it in full). A new session's column waits at most this long.
const TRANSCRIPT_RESCAN_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an id walks at the full cadence before it backs off. A session
/// that has not written its transcript yet usually does within this window.
const TRANSCRIPT_RESCAN_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// The slowest an id that stays missing is looked for again.
const TRANSCRIPT_RESCAN_MAX: std::time::Duration = std::time::Duration::from_secs(300);

/// How long an id missing for `missing_for` waits between walks: `base`
/// through the grace window, then half its missing age, capped. A ZERO base
/// is the one-shot front's walk-every-call contract and never backs off.
fn rescan_interval(
    base: std::time::Duration,
    missing_for: std::time::Duration,
) -> std::time::Duration {
    if base.is_zero() || missing_for < TRANSCRIPT_RESCAN_GRACE {
        return base;
    }
    (missing_for / 2).clamp(base, TRANSCRIPT_RESCAN_MAX.max(base))
}

/// A session-tails reader that remembers where each uuid's transcript lives.
///
/// The mux's 1s sideline tick calls [`TailReader::tails`] repeatedly with the
/// same rows. Content freshness is per call (: a transcript grows
/// independently of the registry, so cached paths are re-read every tick);
/// only DISCOVERY is paced - the filename walk runs when a uuid has no cached
/// path and the rescan clock is due for it. A uuid that stays missing backs
/// off ([`rescan_interval`]), so one dead row cannot re-walk the roots every
/// 10s forever, while a new uuid still walks at the full cadence. Entries for
/// uuids no longer in `keys` are dropped so a churning fleet cannot grow the
/// cache without bound.
pub(crate) struct TailReader {
    paths: HashMap<String, PathBuf>,
    /// When each uuid with no known path was first seen missing.
    missing_since: HashMap<String, std::time::Instant>,
    last_scan: Option<std::time::Instant>,
    rescan_every: std::time::Duration,
    /// Test-only: how many root walks this reader has performed.
    scans: u32,
}

impl TailReader {
    /// A paced reader: the default rescan cadence for a repeating viewer tick.
    pub(crate) fn new() -> Self {
        Self::with_rescan_every(TRANSCRIPT_RESCAN_EVERY)
    }

    /// A reader with an explicit rescan cadence (tests pin it at ZERO to force
    /// walks, or past heat-death to suppress them).
    pub(crate) fn with_rescan_every(rescan_every: std::time::Duration) -> Self {
        Self {
            paths: HashMap::new(),
            missing_since: HashMap::new(),
            last_scan: None,
            rescan_every,
            scans: 0,
        }
    }

    /// How many root walks this reader has run (test assertions).
    #[cfg(test)]
    pub(crate) fn scans(&self) -> u32 {
        self.scans
    }

    fn scan_due(&mut self, missing: &[&str]) -> bool {
        let now = std::time::Instant::now();
        for uuid in missing {
            self.missing_since.entry(uuid.to_string()).or_insert(now);
        }
        let due = self.last_scan.map_or(true, |t| {
            let since_scan = now.saturating_duration_since(t);
            missing.iter().any(|uuid| {
                let missing_for = self
                    .missing_since
                    .get(*uuid)
                    .map_or(std::time::Duration::ZERO, |s| {
                        now.saturating_duration_since(*s)
                    });
                since_scan >= rescan_interval(self.rescan_every, missing_for)
            })
        });
        if due {
            self.last_scan = Some(now);
            self.scans += 1;
        }
        due
    }

    /// The raw tail TEXT per uuid, from one `read_tail` per path. The shared
    /// walk behind [`Self::tails`] and [`Self::tails_and_ctx`]: the prose tail
    /// and the context reading both come off the same bytes.
    fn texts(&mut self, keys: &[(String, Option<String>)]) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let mut missing: Vec<&str> = Vec::new();
        for (uuid, log_path) in keys {
            let direct = log_path
                .as_deref()
                .and_then(|p| read_tail(Path::new(p), TRANSCRIPT_TAIL_BYTES));
            if let Some(text) = direct {
                out.insert(uuid.clone(), text);
                continue;
            }
            if let Some(path) = self.paths.get(uuid).cloned() {
                // Known path: read it fresh every call. A readable file with
                // no prose means no cell this round, never a re-walk; an
                // UNREADABLE one drops the cache entry so the paced rescan
                // can re-resolve a transcript that moved.
                if let Some(text) = read_tail(&path, TRANSCRIPT_TAIL_BYTES) {
                    out.insert(uuid.clone(), text);
                    continue;
                }
                self.paths.remove(uuid);
            }
            missing.push(uuid.as_str());
        }
        if !missing.is_empty() && self.scan_due(&missing) {
            for (uuid, path) in find_transcripts(&missing) {
                self.paths.insert(uuid, path);
            }
            for uuid in &missing {
                if let Some(path) = self.paths.get(*uuid) {
                    if let Some(text) = read_tail(path, TRANSCRIPT_TAIL_BYTES) {
                        out.insert(uuid.to_string(), text);
                    }
                }
            }
        }
        self.paths.retain(|u, _| keys.iter().any(|(k, _)| k == u));
        let paths = &self.paths;
        self.missing_since
            .retain(|u, _| missing.contains(&u.as_str()) && !paths.contains_key(u));
        out
    }

    /// [`Self::texts`] filtered to composed prose tails.
    pub(crate) fn tails(&mut self, keys: &[(String, Option<String>)]) -> HashMap<String, String> {
        self.texts(keys)
            .into_iter()
            .filter_map(|(uuid, text)| compose_tail(&text).map(|tail| (uuid, tail)))
            .collect()
    }

    /// Prose tails AND context readings from ONE `read_tail` per path: the
    /// pane frame's `ctx` cell rides the same transcript pass the sideline's
    /// last-message column already runs.
    pub(crate) fn tails_and_ctx(
        &mut self,
        keys: &[(String, Option<String>)],
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        let texts = self.texts(keys);
        let mut tails = HashMap::new();
        let mut ctx = HashMap::new();
        for (uuid, text) in &texts {
            if let Some(tail) = compose_tail(text) {
                tails.insert(uuid.clone(), tail);
            }
            if let Some(c) = crate::context_used::from_tail(text) {
                ctx.insert(uuid.clone(), c);
            }
        }
        (tails, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One transcript line for an assistant turn carrying `blocks`.
    fn turn(blocks: &str) -> String {
        format!(r#"{{"type":"assistant","message":{{"content":[{blocks}]}}}}"#)
    }

    /// One codex rollout line for an assistant `response_item` message.
    fn codex_turn(text: &str) -> String {
        format!(
            r#"{{"type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{text}"}}]}}}}"#
        )
    }

    /// One codex rollout line for the turn-end summary event.
    fn codex_summary(text: &str) -> String {
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"task_complete","last_agent_message":"{text}"}}}}"#
        )
    }

    /// A scratch projects dir holding ONE transcript for `uuid` with `text`
    /// as its newest prose, plus the test hook pointing the reader at it.
    fn scratch(uuid: &str, text: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fno-tailreader-{}-{uuid}", std::process::id()));
        let proj = dir.join("-Users-someone-repo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join(format!("{uuid}.jsonl")),
            format!(
                "{}\n",
                turn(&format!(r#"{{"type":"text","text":"{text}"}}"#))
            ),
        )
        .unwrap();
        set_test_projects_dir(Some(&dir));
        dir
    }

    #[test]
    fn tail_reader_paces_the_discovery_walk() {
        let uuid = "346f5d0d-9840-473c-af21-eaf100ca9ec2";
        let dir = scratch(uuid, "hello");
        // Cadence past heat death: the walk runs once, then never again.
        let mut reader = TailReader::with_rescan_every(std::time::Duration::from_secs(86400));
        let keys = vec![(uuid.to_string(), None)];
        assert_eq!(
            reader.tails(&keys).get(uuid).map(String::as_str),
            Some("hello")
        );
        reader.tails(&keys);
        reader.tails(&keys);
        assert_eq!(reader.scans(), 1, "cached paths must not re-walk the roots");
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn tail_reader_backs_off_an_id_that_stays_missing() {
        let dir = scratch("346f5d0d-9840-473c-af21-eaf100ca9ec3", "present");
        let ago = |secs| std::time::Instant::now() - std::time::Duration::from_secs(secs);
        let mut reader = TailReader::with_rescan_every(TRANSCRIPT_RESCAN_EVERY);
        let dead = "ffffffff-0000-0000-0000-00000000dead".to_string();
        let mut keys = vec![(dead.clone(), None)];
        reader.tails(&keys);
        assert_eq!(reader.scans(), 1);
        // Missing for two minutes, last walk 15s ago: its interval is now a
        // minute, so the 10s cadence no longer walks for it.
        reader.missing_since.insert(dead.clone(), ago(120));
        reader.last_scan = Some(ago(15));
        reader.tails(&keys);
        assert_eq!(reader.scans(), 1, "a long-missing id must back off");
        // A new id still walks at the full cadence.
        keys.push(("ffffffff-0000-0000-0000-00000000f00d".to_string(), None));
        reader.tails(&keys);
        assert_eq!(reader.scans(), 2, "a new id must not wait out the backoff");
        assert_eq!(
            rescan_interval(
                TRANSCRIPT_RESCAN_EVERY,
                std::time::Duration::from_secs(3600)
            ),
            TRANSCRIPT_RESCAN_MAX
        );
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn tail_reader_re_resolves_a_moved_transcript() {
        // A cached path that stops reading (the file moved) must drop from
        // the cache and re-resolve on the next walk, not stay blank while
        // the uuid stays in keys.
        let uuid = "346f5d0d-9840-473c-af21-eaf100ca9ec6";
        let dir = scratch(uuid, "before move");
        let old_proj = dir.join("-Users-someone-repo");
        let mut reader = TailReader::with_rescan_every(std::time::Duration::from_secs(86400));
        let keys = vec![(uuid.to_string(), None)];
        assert_eq!(
            reader.tails(&keys).get(uuid).map(String::as_str),
            Some("before move")
        );
        // The transcript "moves": old path unreadable, same uuid under a new
        // project dir.
        let _ = std::fs::remove_dir_all(&old_proj);
        let new_proj = dir.join("-Users-someone-elsewhere");
        std::fs::create_dir_all(&new_proj).unwrap();
        std::fs::write(
            new_proj.join(format!("{uuid}.jsonl")),
            format!("{}\n", turn(r#"{"type":"text","text":"after move"}"#)),
        )
        .unwrap();
        // Paced reader: blank this tick (no walk due), recovered next walk.
        assert!(reader.tails(&keys).get(uuid).is_none());
        let mut fresh = TailReader::with_rescan_every(std::time::Duration::ZERO);
        assert_eq!(
            fresh.tails(&keys).get(uuid).map(String::as_str),
            Some("after move")
        );
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn compose_tail_takes_the_newest_assistant_prose_line() {
        let raw = [
            turn(r#"{"type":"text","text":"older turn"}"#),
            turn(r#"{"type":"text","text":"newest turn\nsecond line"}"#),
        ]
        .join("\n");
        // Newest wins, and only its FIRST line rides the wire (a table cell is
        // one line; wrapping is not an option in the sideline).
        assert_eq!(compose_tail(&raw).as_deref(), Some("newest turn"));
    }

    #[test]
    fn compose_tail_reads_the_codex_response_item_shape() {
        // Measured off a live rollout (2026-09-25): codex nests the same
        // block list under `payload`, tag `output_text`. The newest codex
        // prose row wins, claude rows around it still parse.
        let raw = [
            codex_turn("older codex line"),
            turn(r#"{"type":"text","text":"claude line"}"#),
            // The \n rides as a JSON escape: a raw newline inside the string
            // would tear the row and serde would skip the line whole.
            codex_turn("newest codex line\\nsecond"),
        ]
        .join("\n");
        assert_eq!(compose_tail(&raw).as_deref(), Some("newest codex line"));
    }
    #[test]
    fn compose_tail_prose_outranks_a_newer_codex_summary() {
        // The summary is a FALLBACK: any prose in the window wins, even when
        // the summary row sits after it.
        let raw = [
            codex_summary("fresh summary"),
            codex_turn("stale but real prose"),
        ]
        .join("\n");
        assert_eq!(compose_tail(&raw).as_deref(), Some("stale but real prose"));
    }

    #[test]
    fn compose_tail_ignores_the_encrypted_codex_agent_message_rows() {
        // The collab-mail rows carry `payload.type: agent_message` with
        // `input_text` + `encrypted_content` and NO role: never display prose.
        let raw = [
            r#"{"type":"response_item","payload":{"type":"agent_message","author":"/root/a","recipient":"/root","content":[{"type":"input_text","text":"Message Type: MESSAGE"}]}}"#.to_string(),
            codex_turn("the display line"),
        ]
        .join("\n");
        assert_eq!(compose_tail(&raw).as_deref(), Some("the display line"));
    }

    #[test]
    fn compose_tail_caps_visible_chars_after_stripping() {
        // The cap must apply to what RENDERS, so a line padded with control
        // characters cannot smuggle extra visible width past it.
        // `\u0007` here is a JSON escape in the fixture text, so the document
        // stays valid JSON and the control char appears after parsing.
        let noisy = format!("{}{}", "\\u0007".repeat(50), "y".repeat(TAIL_MAX_CHARS * 2));
        let got = compose_tail(&turn(&format!(r#"{{"type":"text","text":"{noisy}"}}"#))).unwrap();
        assert_eq!(got.chars().count(), TAIL_MAX_CHARS);
        assert!(got.chars().all(|c| c == 'y'));
    }
    #[test]
    fn transcript_uuid_shape_refuses_traversal() {
        // Registry content is untrusted and lands in a path join.
        assert!(!transcript_uuid_shaped("../../etc/passwd"));
        assert!(!transcript_uuid_shaped(""));
        assert!(!transcript_uuid_shaped("a/b"));
        assert!(transcript_uuid_shaped(
            "346f5d0d-9840-473c-af21-eaf100ca9ec2"
        ));
    }

    #[test]
    fn session_tails_reads_a_transcript_and_omits_the_absent() {
        let dir =
            std::env::temp_dir().join(format!("fno-transcripts-{}-batch", std::process::id()));
        let proj = dir.join("-Users-someone-repo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&proj).unwrap();
        let live = "346f5d0d-9840-473c-af21-eaf100ca9ec2";
        std::fs::write(
            proj.join(format!("{live}.jsonl")),
            format!(
                "{}\n{}\n",
                turn(r#"{"type":"text","text":"stale"}"#),
                turn(r#"{"type":"text","text":"latest line\nignored"}"#)
            ),
        )
        .unwrap();
        // A transcript inside a session's sidecar folder is never reached:
        // the walk does not enter a uuid-named dir.
        let absent = "ffffffff-0000-0000-0000-000000000000";
        let sidecar = proj.join(live);
        std::fs::create_dir_all(&sidecar).unwrap();
        std::fs::write(
            sidecar.join(format!("{absent}.jsonl")),
            format!("{}\n", turn(r#"{"type":"text","text":"hidden"}"#)),
        )
        .unwrap();
        set_test_projects_dir(Some(&dir));
        let got = session_tails(&[(live.to_string(), None), (absent.to_string(), None)]);
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.get(live).map(String::as_str), Some("latest line"));
        // Absent, not empty-string: the row renders no cell, never a placeholder.
        assert!(!got.contains_key(absent));
    }
    #[test]
    fn session_tails_prefixed_match_refuses_a_partial_uuid_suffix() {
        // The `-` separator in the prefixed match keeps a LONGER hex tail from
        // reading as the wanted uuid: a file whose suffix merely extends the
        // uuid must not satisfy it.
        let dir = std::env::temp_dir().join(format!("fno-logtail-{}-suffix", std::process::id()));
        let day = dir.join("2026").join("09").join("02");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&day).unwrap();
        let wanted = "01a0608a-1234-1234-1234-000000000003";
        std::fs::write(
            day.join(format!("rollout-2026-09-02T08-00-00-{wanted}aaaa.jsonl")),
            format!("{}\n", turn(r#"{"type":"text","text":"wrong row"}"#)),
        )
        .unwrap();
        set_test_sessions_dir(Some(&dir));
        let got = session_tails(&[(wanted.to_string(), None)]);
        set_test_sessions_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!got.contains_key(wanted));
    }

    #[test]
    fn compose_tail_skips_tool_only_turns_and_user_turns() {
        let raw = [
            turn(r#"{"type":"text","text":"real prose"}"#),
            turn(r#"{"type":"tool_use","name":"Bash","input":{}}"#),
            r#"{"type":"user","message":{"content":[{"type":"text","text":"operator"}]}}"#
                .to_string(),
        ]
        .join("\n");
        // A trailing tool-use turn has no prose to show; falling back to the
        // last real assistant line beats rendering a blank that reads as idle.
        assert_eq!(compose_tail(&raw).as_deref(), Some("real prose"));
    }

    #[test]
    fn compose_tail_degrades_on_torn_and_empty_input() {
        // A bounded tail read starts mid-file, so a partial leading line is the
        // normal case, not an error (AC6-FR: degrade, never blank the sideline).
        let raw = format!(
            "{{\"type\":\"assis\n{}",
            turn(r#"{"type":"text","text":"ok"}"#)
        );
        assert_eq!(compose_tail(&raw).as_deref(), Some("ok"));
        assert_eq!(compose_tail(""), None);
        assert_eq!(compose_tail("not json at all"), None);
        // Present but prose-free: no cell rather than an empty-string cell.
        assert_eq!(compose_tail(&turn(r#"{"type":"text","text":"   "}"#)), None);
    }

    #[test]
    fn compose_tail_strips_control_characters() {
        // A transcript is untrusted text that lands in the terminal one char at
        // a time, so an ESC sequence in an assistant message would be REPLAYED
        // as terminal control - cursor moves, colour changes, or worse. Tabs and
        // CRs merely wreck the table's column alignment. Same posture as
        // `sanitize_name` / `sanitize_mail_text` on the server side.
        let raw = turn(r#"{"type":"text","text":"safe \u001b[31mred\u001b[0m and\ttabbed"}"#);
        let got = compose_tail(&raw).unwrap();
        assert!(
            !got.chars().any(char::is_control),
            "control chars must not reach the wire: {got:?}"
        );
        assert!(got.contains("safe"), "visible text survives: {got:?}");
        assert!(got.contains("red"), "{got:?}");
    }

    /// Backdate a file's mtime so mtime ordering in a test is deterministic.
    fn backdate(path: &Path, secs_ago: u64) {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
        let f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        f.set_modified(t).unwrap();
    }

    /// One rollout under a scratch codex sessions tree, with the override
    /// pointing at it.
    fn scratch_rollout(id: &str, hour: u32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("2026").join("11").join("18");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join(format!("rollout-2026-11-18T{hour:02}-00-00-{id}.jsonl")),
            "{}\n",
        )
        .unwrap();
        set_test_sessions_dir(Some(dir.path()));
        dir
    }

    #[test]
    fn newest_transcript_picks_the_newest_file_each_shape_allows() {
        let old = "11111111-1111-4111-8111-111111111111";
        let new = "22222222-2222-4222-8222-222222222222";
        let dir = scratch_rollout(old, 7);
        // A real gap between the writes: a coarse birth-time clock can tie
        // two files written back to back, and an equal rank keeps the
        // walk's first file.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let new_path = dir
            .path()
            .join("2026/11/18")
            .join(format!("rollout-2026-11-18T08-00-00-{new}.jsonl"));
        std::fs::write(&new_path, "{}\n").unwrap();
        assert_eq!(newest_transcript("codex").as_deref(), Some(new));
        set_test_sessions_dir(None);
        drop(dir);

        // The claude arm: the cwd's project dir only, creation time ranks.
        // The busy session (older birth, fresh mtime) loses to the one that
        // started last, and another project's newest file never wins.
        let uuid = "33333333-3333-4333-8333-333333333333";
        let dir = scratch(uuid, "x");
        std::thread::sleep(std::time::Duration::from_millis(50));
        let proj = dir.join("-Users-someone-repo");
        let young = "44444444-4444-4444-8444-444444444444";
        std::fs::write(proj.join(format!("{young}.jsonl")), "{}\n").unwrap();
        let busy_path = proj.join(format!("{uuid}.jsonl"));
        backdate(&busy_path, 0);
        let other = dir.join("-Users-someone-other");
        std::fs::create_dir_all(&other).unwrap();
        let stray = "55555555-5555-4555-8555-555555555555";
        std::fs::write(other.join(format!("{stray}.jsonl")), "{}\n").unwrap();
        // The rank leg needs a birth time; an mtime-fallback fs ranks the
        // busy file first and the assertion would lie about the mechanism.
        if std::fs::metadata(proj.join(format!("{young}.jsonl")))
            .unwrap()
            .created()
            .is_ok()
        {
            assert_eq!(
                newest_claude_in_project("-Users-someone-repo").as_deref(),
                Some(young)
            );
        }
        assert_eq!(newest_transcript("unknown-harness"), None);
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn harness_of_session_names_the_transcript_shape() {
        let id = "55555555-5555-4555-8555-555555555555";
        let _dir = scratch_rollout(id, 9);
        assert_eq!(harness_of_session(id), Some("codex"));
        set_test_sessions_dir(None);

        let claude_id = "66666666-6666-4666-8666-666666666666";
        let dir = scratch(claude_id, "x");
        assert_eq!(harness_of_session(claude_id), Some("claude"));
        assert_eq!(
            harness_of_session("00000000-0000-4000-8000-000000000000"),
            None
        );
        set_test_projects_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
