//! The session panel at the window's right edge: the focused session's
//! repo, branch and host over a list of cards (Pull request, Changes,
//! Context, Outputs, Questions, and any installed view mod the user adds).
//! Each card is keyed by its id, so a later card joins the list without a
//! layout change. Chat, Terminal and the diff view mount it; ⌥⌘B folds it.

use fno::process_admission::std_output;
use std::collections::{HashMap, HashSet};
use std::process::Command as Proc;
use std::time::{Duration, Instant};

use gpui::{div, prelude::*, px, relative, rgb, Context, Div, ElementId, Stateful, Task};
use serde::{Deserialize, Serialize};

use super::link::Layout;
use super::palette::Palette;
use super::ui::{self, Role};
use super::window::{Action, MainView, Root};
use fno::app_api::mail_door::UnreadRow;
use fno::proto::chat_event::SessionKey;
use fno::proto::{AgentRow, Command};

/// The panel's one width, fixed until the pane edges learn to drag.
pub const WIDTH: f32 = 320.0;
/// How often an open panel re-reads the focused session's diff.
const REREAD: Duration = Duration::from_secs(10);
/// How often the panel checks whether its subject moved.
const TICK: Duration = Duration::from_secs(2);
/// The rows a list card shows before its "N more" line.
const TOP: usize = 3;

/// One card, by the id the list persists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Card {
    PullRequest,
    Changes,
    Context,
    Outputs,
    Questions,
    /// An installed view mod, by its `pack/id` target.
    View(String),
}

impl Card {
    fn from_id(id: &str) -> Card {
        match id {
            "fno.pr" => Card::PullRequest,
            "fno.changes" => Card::Changes,
            "fno.context" => Card::Context,
            "fno.outputs" => Card::Outputs,
            "fno.questions" => Card::Questions,
            other => Card::View(other.to_string()),
        }
    }
}

/// The default order. A Mail card joins once the app reads mail.
const DEFAULT_CARDS: [&str; 5] = [
    "fno.pr",
    "fno.changes",
    "fno.context",
    "fno.outputs",
    "fno.questions",
];

/// What survives a restart: open or folded, the card order, and which
/// cards sit folded to their header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub open: bool,
    pub cards: Vec<String>,
    pub folded: HashSet<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            open: true,
            cards: DEFAULT_CARDS.iter().map(|s| s.to_string()).collect(),
            folded: HashSet::new(),
        }
    }
}

/// One `git diff --numstat` read: the totals and each file's counts,
/// biggest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diffstat {
    pub added: u64,
    pub deleted: u64,
    pub files: Vec<(String, u64, u64)>,
}

/// Which pane the right side shows: the focused session's facts, or the
/// mail threads. The mode is runtime state; the session facts stay saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Session,
    Mail,
}

/// The panel's live state: the saved part plus the last diff read.
#[derive(Debug, Default)]
pub struct Panel {
    pub saved: Saved,
    /// Which pane the right side shows; the mail icon's click lands here.
    pub mode: Mode,
    /// The cwd the last read ran in and what it found.
    changes: Option<(String, Result<Diffstat, DiffFailed>)>,
    read_at: Option<Instant>,
    reading: bool,
    /// The "+ panel" list is open.
    adding: bool,
}

/// What a panel click, or ⌥⌘B, does.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelAct {
    /// Show or hide the whole panel.
    Toggle,
    Fold(String),
    Close(String),
    Add(String),
    ToggleAdd,
    /// Leave the Mail panel for the session cards.
    CloseMail,
    /// Open a URL or a file with the system handler.
    Open(String),
}

impl PanelAct {
    /// The stable control id the usage events arm records.
    pub fn click_id(&self) -> &'static str {
        match self {
            PanelAct::Toggle => "toggle_right_pane",
            PanelAct::Fold(_) => "session_panel_fold",
            PanelAct::Close(_) => "session_panel_close",
            PanelAct::Add(_) => "session_panel_add",
            PanelAct::ToggleAdd => "session_panel_add_list",
            PanelAct::CloseMail => "mail_panel_close",
            PanelAct::Open(_) => "session_panel_open",
        }
    }
}

/// The Mail panel: its title and close control over the unread threads. The
/// close control returns the pane to the session cards.
fn mail_panel(root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let header = div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .px_3()
        .pt_3()
        .pb_2()
        .child(ui::clamp("Mail", Role::Heading, &p))
        .child(
            div()
                .id("mail-panel-close")
                .px_2()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.hover)))
                .child(ui::text("×", Role::Meta, &p))
                .on_click(cx.listener(|root, _, _, cx| root.act_panel(PanelAct::CloseMail, cx))),
        );
    div()
        .id("mail-panel")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(mail_threads(root, cx))
}

/// The user's own bus name, the one `fno mail unread` reads by default.
const ME: &str = "fno";

/// Threads a section shows before the older ones drop.
const SECTION_CAP: usize = 20;

/// The panel's three sections, in the order it paints them.
pub(super) const SECTIONS: [&str; 3] = ["To you", "Focused agent", "Between agents"];

/// Each thread's newest row, sorted into [`SECTIONS`], newest first. `focused`
/// is the focused agent's name and session id; a bus address is either one or
/// a session handle that starts the id.
pub(super) fn mail_sections<'a>(
    rows: &'a [UnreadRow],
    focused: Option<(&str, Option<&str>)>,
) -> [Vec<&'a UnreadRow>; 3] {
    let is_focused = |addr: &str| {
        let addr = addr.trim_start_matches('@');
        focused.is_some_and(|(name, sid)| {
            addr == name
                || sid.is_some_and(|sid| addr == sid || (addr.len() >= 8 && sid.starts_with(addr)))
        })
    };
    let mut newest: Vec<&UnreadRow> = rows.iter().collect();
    newest.sort_by(|a, b| b.ts.cmp(&a.ts));
    let mut seen = std::collections::HashSet::new();
    let mut out: [Vec<&UnreadRow>; 3] = Default::default();
    for r in newest {
        if !seen.insert(r.thread.as_str()) {
            continue;
        }
        let at = if r.to == ME {
            0
        } else if is_focused(&r.to) || is_focused(&r.from) {
            1
        } else {
            2
        };
        if let Some(section) = out.get_mut(at) {
            if section.len() < SECTION_CAP {
                section.push(r);
            }
        }
    }
    out
}

/// The recent threads the poller carries, in three sections. A click on a row
/// opens its sender's pane.
fn mail_threads(root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let mut col = div()
        .id("mail-threads")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_3()
        .pb_3()
        .gap_2();
    let Some(rows) = root.mail_threads.as_ref() else {
        // Not read yet, or the last read broke: the next poll tries again.
        return col.child(ui::quiet("mail not loaded, retrying each minute", &p));
    };
    let focused = subject(root).map(|a| (a.name.as_str(), a.harness_session_id.as_deref()));
    for (title, threads) in SECTIONS.into_iter().zip(mail_sections(rows, focused)) {
        col = col.child(ui::role(div(), Role::Label, &p).child(title));
        if threads.is_empty() {
            col = col.child(ui::quiet("no mail", &p));
        }
        for r in threads {
            col = col.child(mail_row(r, p, cx));
        }
    }
    col
}

fn mail_row(r: &UnreadRow, p: Palette, cx: &mut Context<Root>) -> Stateful<Div> {
    let from = r.from.trim_start_matches('@').to_string();
    let who = if r.to == ME {
        r.from.clone()
    } else {
        format!("{} → {}", r.from, r.to)
    };
    div()
        .id(ElementId::NamedInteger("mail-row".into(), hash_id(&r.id)))
        .flex()
        .flex_row()
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .on_click(cx.listener(move |root, _, _, cx| {
            // A row opens the sender's agent row: by name, else by the
            // session handle mail addresses use.
            let pane = root
                .layout
                .agents
                .iter()
                .find(|a| {
                    a.name == from
                        || a.harness_session_id
                            .as_deref()
                            .is_some_and(|sid| sid.starts_with(&from))
                })
                .and_then(|a| a.pane_id);
            match pane {
                Some(id) => root.act(Action::Send(Command::FocusPane(id)), cx),
                None => root.say(format!("no pane for {from}: launch it from Workspaces"), cx),
            }
        }))
        .child(ui::clamp(
            format!("{who} · {}", super::chat::first_words(&r.body)),
            Role::Body,
            &p,
        ))
}

/// A small stable id from a msg id so a row's element id survives re-renders.
fn hash_id(id: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in id.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Whether the panel takes a column in this view.
pub fn mounted(root: &Root) -> bool {
    root.watching_host().is_none()
        && root.right.saved.open
        && matches!(
            root.main,
            MainView::Chat | MainView::Terminal | MainView::Diff
        )
}

/// The focused row's pane: its live directory and the machine its pty runs
/// on. A remote row or a row with no pane has neither.
fn pane_facts<'a>(layout: &'a Layout, a: &AgentRow) -> (Option<&'a str>, Option<&'a str>) {
    if a.remote.is_some() {
        return (None, None);
    }
    let Some(id) = a.pane_id else {
        return (None, None);
    };
    let pane = layout
        .squads
        .iter()
        .flat_map(|s| s.tabs.iter())
        .flat_map(|t| t.panes.iter())
        .find(|p| p.id == id);
    (
        pane.and_then(|p| p.cwd.as_deref()),
        pane.and_then(|p| p.host.as_deref()),
    )
}

fn subject(root: &Root) -> Option<&AgentRow> {
    let chat = root.chat.key.as_ref().map(|k| k.session_id.as_str());
    super::chat::focused_agent(&root.layout, root.main, chat)
}

/// Where a diff opens: the focused session's key and its pane's working
/// directory, the pair a read runs against and a send targets. None when
/// the focused pane has no session or no directory.
pub(crate) fn diff_target(root: &Root) -> Option<(SessionKey, String)> {
    let a = subject(root)?;
    let (cwd, _) = pane_facts(&root.layout, a);
    let cwd = cwd?.to_string();
    let key = SessionKey {
        harness: a.harness.clone().unwrap_or_default(),
        session_id: a.harness_session_id.clone()?,
        subagent: None,
    };
    Some((key, cwd))
}

/// The shot world's one row is its bare shell pane, which the server mints
/// harness-less, so the panel would read "no agent in this pane". A shot
/// seats the pinned demo session on it with fixed facts; the live app never
/// calls this.
pub(super) fn demo_seat(agents: &mut [AgentRow], session: &str) {
    if agents
        .iter()
        .any(|a| a.harness_session_id.as_deref() == Some(session))
    {
        return;
    }
    let Some(row) = agents.first_mut() else {
        return;
    };
    let base = row.cwd_base.clone().unwrap_or_else(|| "checkout".into());
    row.harness = Some("claude".into());
    row.harness_session_id = Some(session.to_string());
    row.context_used_pct = Some(62);
    row.context_tokens = Some((124_000, 200_000));
    if row.pr.is_none() {
        row.pr = Some(418);
    }
    row.subline = Some(format!("{} · {base}", super::shot::DEMO_BRANCH));
    row.cwd_base = Some(base);
}

/// Totals and per-file counts from `git diff --numstat` output. A binary
/// file's `-` counts read as zero.
pub fn parse_numstat(text: &str) -> Diffstat {
    let mut out = Diffstat::default();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let a = a.parse().unwrap_or(0);
        let d = d.parse().unwrap_or(0);
        out.added += a;
        out.deleted += d;
        out.files.push((path.to_string(), a, d));
    }
    out.files.sort_by(|x, y| (y.1 + y.2).cmp(&(x.1 + x.2)));
    out
}

/// Why the Changes card has no diff to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffFailed {
    /// The pane's directory is outside any git work tree: a fact, not an error.
    NotARepo,
    /// git ran and failed: its first stderr line.
    Git(String),
}

/// The diff of `cwd` against its merge base with the remote's default
/// branch, working tree included; against HEAD when no remote base reads.
fn read_changes(cwd: &str) -> Result<Diffstat, DiffFailed> {
    let git = |args: &[&str]| {
        std_output(fno_proto::git::git_at(cwd).args(args))
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if git(&["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return Err(DiffFailed::NotARepo);
    }
    let base = git(&["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .and_then(|up| git(&["merge-base", "HEAD", &up]))
        .unwrap_or_else(|| "HEAD".to_string());
    let out = std_output(fno_proto::git::git_at(cwd).args(["diff", "--numstat", &base]))
        .map_err(|e| DiffFailed::Git(e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().next().unwrap_or("git diff failed");
        return Err(DiffFailed::Git(line.to_string()));
    }
    Ok(parse_numstat(&String::from_utf8_lossy(&out.stdout)))
}

/// One file's diff: its path, whether git marked it binary, and the hunks
/// the unified read found. A rename-only or mode-only change carries no
/// hunks, like a binary file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

/// One hunk: where it starts in each file and the numbered lines it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u64,
    pub new_start: u64,
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk. `no` is the line's number in the new file for an
/// added or context line and in the old file for a deleted one, so a
/// comment names a number the agent's own reader shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Add { no: u64, text: String },
    Del { no: u64, text: String },
    Ctx { no: u64, text: String },
}

/// The full working diff of `cwd`, against the same base `read_changes`
/// uses, parsed into files, hunks and numbered lines. The same failures
/// apply: not a repo, or git's first stderr line.
pub fn read_diff(cwd: &str) -> Result<Vec<FileDiff>, DiffFailed> {
    let git = |args: &[&str]| {
        std_output(fno_proto::git::git_at(cwd).args(args))
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if git(&["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return Err(DiffFailed::NotARepo);
    }
    let base = git(&["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .and_then(|up| git(&["merge-base", "HEAD", &up]))
        .unwrap_or_else(|| "HEAD".to_string());
    let out = std_output(fno_proto::git::git_at(cwd).args(["diff", "-U3", &base]))
        .map_err(|e| DiffFailed::Git(e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().next().unwrap_or("git diff failed");
        return Err(DiffFailed::Git(line.to_string()));
    }
    Ok(parse_diff(&String::from_utf8_lossy(&out.stdout)))
}

/// Parse `git diff -U3` output into files, hunks and numbered lines. Pure,
/// so the tests carry it. A hunk takes only the marker lines its header
/// counts, so deleted content that begins `---` or `diff --git` cannot end
/// the hunk early or shift the numbers after it.
// Linear hunk-state parser; splitting it scatters one state machine
// across helpers.
#[allow(clippy::too_many_lines)]
pub fn parse_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut cur: Option<FileDiff> = None;
    let mut hunk: Option<Hunk> = None;
    // Body lines the open hunk still expects; 0 means no hunk is open.
    let mut owed: usize = 0;
    let mut old_no: u64 = 0;
    let mut new_no: u64 = 0;
    let mut old_path: Option<String> = None;

    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(h) = hunk.take() {
                if let Some(f) = cur.as_mut() {
                    f.hunks.push(h);
                }
            }
            let (old_start, new_start, count) = hunk_head(rest);
            old_no = old_start;
            new_no = new_start;
            owed = count;
            hunk = Some(Hunk {
                old_start,
                new_start,
                lines: Vec::new(),
            });
            continue;
        }
        let is_body = owed > 0
            && matches!(
                line.as_bytes().first(),
                Some(b' ') | Some(b'+') | Some(b'-') | Some(b'\\')
            );
        if is_body {
            let Some(h) = hunk.as_mut() else {
                owed = 0;
                continue;
            };
            // "\ No newline at end of file" names no line and owes no count.
            if line.starts_with('\\') {
                continue;
            }
            let Some(tag) = line.as_bytes().first() else {
                continue;
            };
            let Some(body) = line.get(1..) else {
                continue;
            };
            match *tag {
                b'+' => {
                    h.lines.push(DiffLine::Add {
                        no: new_no,
                        text: body.into(),
                    });
                    new_no += 1;
                }
                b'-' => {
                    h.lines.push(DiffLine::Del {
                        no: old_no,
                        text: body.into(),
                    });
                    old_no += 1;
                }
                _ => {
                    h.lines.push(DiffLine::Ctx {
                        no: new_no,
                        text: body.into(),
                    });
                    old_no += 1;
                    new_no += 1;
                }
            }
            owed -= 1;
            continue;
        }
        // Outside a hunk body: close the last one, then read file headers.
        if let Some(h) = hunk.take() {
            if let Some(f) = cur.as_mut() {
                f.hunks.push(h);
            }
        }
        owed = 0;
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            if let Some(f) = cur.take() {
                files.push(f);
            }
            cur = Some(FileDiff {
                path: diff_line_path(rest),
                binary: false,
                hunks: Vec::new(),
            });
            old_path = None;
            continue;
        }
        if let Some(f) = cur.as_mut() {
            if let Some(p) = line.strip_prefix("--- a/") {
                old_path = Some(tidy_path(p));
            } else if let Some(p) = line.strip_prefix("+++ ") {
                let p = tidy_path(p);
                if p == "/dev/null" {
                    if let Some(old) = old_path.take() {
                        f.path = old;
                    }
                } else {
                    f.path = p;
                }
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                f.binary = true;
            }
        }
    }
    if let Some(h) = hunk.take() {
        if let Some(f) = cur.as_mut() {
            f.hunks.push(h);
        }
    }
    if let Some(f) = cur.take() {
        files.push(f);
    }
    files
}

/// A hunk header's starts and its owed body lines, from the text after
/// `@@ `, like `-10,2 +10,2 @@ fn run() {`. A side writes its count bare
/// when it is 1 (`@@ -3 +3 @@`). An unreadable header starts nothing, so a
/// stray `@@` line cannot shift the numbers after it.
fn hunk_head(rest: &str) -> (u64, u64, usize) {
    let mut toks = rest.split_whitespace();
    let (Some(old), Some(new), Some(dash)) = (toks.next(), toks.next(), toks.next()) else {
        return (0, 0, 0);
    };
    if !old.starts_with('-') || !new.starts_with('+') || !dash.starts_with("@@") {
        return (0, 0, 0);
    }
    let (Some((old_start, old_n)), Some((new_start, new_n))) = (hunk_side(old), hunk_side(new))
    else {
        return (0, 0, 0);
    };
    (old_start, new_start, old_n.saturating_add(new_n))
}

/// One `@@` side: its start and its line count, 1 when the count is bare.
/// The caller has checked the sign byte.
fn hunk_side(tok: &str) -> Option<(u64, usize)> {
    let digits = &tok[1..];
    match digits.split_once(',') {
        Some((no, n)) => Some((no.parse().ok()?, n.parse().ok()?)),
        None => Some((digits.parse().ok()?, 1)),
    }
}

/// The path a `diff --git` line names on its b/ side. The header's own
/// guess keeps a binary entry, which prints no `+++` line, named.
fn diff_line_path(rest: &str) -> String {
    match rest.rsplit_once(" b/") {
        Some((_, path)) => path.to_string(),
        None => rest.to_string(),
    }
}

/// A header path: a trailing tab timestamp off, quotes off, the a/ or b/
/// prefix off.
fn tidy_path(p: &str) -> String {
    let p = p.split('\t').next().unwrap_or(p).trim();
    let p = p
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(p);
    p.strip_prefix("b/")
        .or_else(|| p.strip_prefix("a/"))
        .unwrap_or(p)
        .to_string()
}

/// The panel's one task: every tick it asks whether the subject's directory
/// moved or the last read aged out, and reads the diff off the UI thread.
/// It also asks the plugins thread for any view mod card not read yet.
pub fn start(cx: &mut Context<Root>) -> Task<()> {
    cx.spawn(async move |this, cx| loop {
        let want = this.update(cx, |root, _| {
            if root.watching_host().is_some() {
                return None;
            }
            let views: Vec<String> = root
                .right
                .saved
                .cards
                .iter()
                .filter(|id| matches!(Card::from_id(id), Card::View(_)))
                .cloned()
                .collect();
            for target in views {
                root.ext.want_panel_view(&target);
            }
            if !mounted(root) || root.right.reading {
                return None;
            }
            let cwd = subject(root)
                .and_then(|a| pane_facts(&root.layout, a).0)
                .map(str::to_string)?;
            let same = root.right.changes.as_ref().is_some_and(|(c, _)| *c == cwd);
            let fresh = root.right.read_at.is_some_and(|t| t.elapsed() < REREAD);
            if same && fresh {
                return None;
            }
            root.right.reading = true;
            Some(cwd)
        });
        let Ok(want) = want else { break };
        if let Some(cwd) = want {
            let read = {
                let cwd = cwd.clone();
                cx.background_executor()
                    .spawn(async move { read_changes(&cwd) })
                    .await
            };
            let landed = this.update(cx, |root, cx| {
                root.right.changes = Some((cwd, read));
                root.right.read_at = Some(Instant::now());
                root.right.reading = false;
                cx.notify();
            });
            if landed.is_err() {
                break;
            }
            continue;
        }
        cx.background_executor().timer(TICK).await;
    })
}

/// Apply one panel click.
pub fn act(root: &mut Root, act: PanelAct) {
    let saved = &mut root.right.saved;
    match act {
        PanelAct::Toggle => saved.open = !saved.open,
        PanelAct::Fold(id) => {
            if !saved.folded.remove(&id) {
                saved.folded.insert(id);
            }
        }
        PanelAct::Close(id) => saved.cards.retain(|c| *c != id),
        PanelAct::Add(id) => {
            if !saved.cards.contains(&id) {
                saved.cards.push(id);
            }
            root.right.adding = false;
        }
        PanelAct::ToggleAdd => root.right.adding = !root.right.adding,
        PanelAct::CloseMail => root.right.mode = Mode::Session,
        PanelAct::Open(target) => {
            // A short-lived `open`; waited on its own thread, so no zombie.
            std::thread::spawn(move || {
                if let Err(e) = Proc::new("open").arg(&target).status() {
                    eprintln!("fno-app: cannot open {target}: {e}");
                }
            });
        }
    }
}

/// The files the session wrote with its Write tool outside `cwd`, newest
/// first, each once. With no cwd known, every written path counts.
pub fn outputs(written: &[&str], cwd: Option<&str>) -> Vec<String> {
    let inside = |p: &str| {
        cwd.is_some_and(|c| {
            let c = c.trim_end_matches('/');
            p == c || p.starts_with(&format!("{c}/"))
        })
    };
    let mut seen = HashSet::new();
    written
        .iter()
        .rev()
        .filter(|p| !inside(**p))
        .filter(|p| seen.insert(p.to_string()))
        .map(|p| p.to_string())
        .collect()
}

/// The panel column.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    // The cards scroll inside a body under the title bar's fixed band, as
    // the left pane's rows do.
    let frame = div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(WIDTH))
        .h_full()
        .pt(px(ui::TITLE_H))
        .bg(rgb(p.panel))
        .border_l_1()
        .border_color(rgb(p.border))
        .font_family(ui::MONO);
    frame.child(body(root, cx))
}

fn body(root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    if root.right.mode == Mode::Mail {
        return mail_panel(root, cx);
    }
    let mut col = div()
        .id("right-pane-body")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_3()
        .pb_3()
        .gap_2();
    let Some(a) = subject(root) else {
        return col.child(ui::quiet("no agent in this pane", &p));
    };
    let (cwd, pane_host) = pane_facts(&root.layout, a);
    col = col.child(environment(a, pane_host, &p));
    for (i, id) in root.right.saved.cards.iter().enumerate() {
        let card = Card::from_id(id);
        let folded = root.right.saved.folded.contains(id);
        let (title, count, body) = match &card {
            Card::PullRequest => pr_card(a, &p, cx),
            Card::Changes => changes_card(root, a, cwd, &p, cx),
            Card::Context => context_card(a, &p),
            Card::Outputs => outputs_card(root, a, cwd, &p, cx),
            Card::Questions => questions_card(root, &p, cx),
            Card::View(target) => view_card(root, target, &p),
        };
        col = col.child(card_frame(i, id, &title, count, folded, body, &p, cx));
    }
    col.child(add_row(root, &p, cx))
}

/// Repo, branch and host, one quiet line each.
fn environment(a: &AgentRow, pane_host: Option<&str>, p: &Palette) -> Div {
    let repo = a
        .project_root
        .as_deref()
        .and_then(|r| r.trim_end_matches('/').rsplit('/').next())
        .or(a.cwd_base.as_deref())
        .unwrap_or("no repo");
    let base = a.cwd_base.as_deref().unwrap_or("");
    let branch = super::start::branch_of(a, base).unwrap_or("no branch");
    let host = a
        .remote
        .as_ref()
        .map(|r| r.host.as_str())
        .or(pane_host)
        .unwrap_or("this machine");
    // A card line truncates instead of wrapping: the row wrapper keeps
    // clamp's flex_1 horizontal inside this column.
    let line = |t: String, r: Role| {
        div()
            .flex()
            .flex_row()
            .w_full()
            .min_w_0()
            .child(ui::clamp(t, r, p))
    };
    div()
        .flex()
        .flex_col()
        .pt_3()
        .child(ui::text(a.name.clone(), Role::Heading, p))
        // A repo named like its agent would print the same text twice.
        .when(repo != a.name, |d| {
            d.child(line(repo.to_string(), Role::Meta))
        })
        .child(line(branch.to_string(), Role::Meta))
        .child(line(host.to_string(), Role::Fact))
}

/// One card: a header row (title, count, id, fold chevron, close) over its
/// body. A hairline and the raised fill only, never a colored edge.
#[allow(clippy::too_many_arguments)]
fn card_frame(
    i: usize,
    id: &str,
    title: &str,
    count: Option<usize>,
    folded: bool,
    body: Div,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Div {
    let fold = PanelAct::Fold(id.to_string());
    let close = PanelAct::Close(id.to_string());
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(ui::clamp(title.to_string(), Role::Name, p))
        .children(count.map(|n| ui::text(n.to_string(), Role::Fact, p)))
        .child(
            div()
                .id(ElementId::Name(format!("right-fold-{i}").into()))
                .cursor_pointer()
                .child(ui::text(if folded { "▸" } else { "▾" }, Role::Meta, p))
                .on_click(cx.listener(move |root, _, _, cx| root.act_panel(fold.clone(), cx))),
        )
        .child(
            div()
                .id(ElementId::Name(format!("right-close-{i}").into()))
                .cursor_pointer()
                .child(ui::text("×", Role::Meta, p))
                .on_click(cx.listener(move |root, _, _, cx| root.act_panel(close.clone(), cx))),
        );
    let frame = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_1()
        .p_2()
        .bg(rgb(p.raised))
        .border_1()
        .border_color(rgb(p.border))
        .child(header);
    // The body takes the card's width, so a row's clamp truncates against
    // that width rather than collapsing to its own min-content of zero.
    if folded {
        frame
    } else {
        frame.child(body.w_full().min_w_0())
    }
}

/// A line that opens `target` on click.
fn link_line(
    id: String,
    text: String,
    target: String,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let action = PanelAct::Open(target);
    let p = *p;
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .w_full()
        .cursor_pointer()
        .hover(move |s| s.text_color(rgb(p.fg)))
        .child(ui::clamp(text, Role::Body, &p))
        .on_click(cx.listener(move |root, _, _, cx| root.act_panel(action.clone(), cx)))
}

fn pr_card(a: &AgentRow, p: &Palette, cx: &mut Context<Root>) -> (String, Option<usize>, Div) {
    let binding = a.bindings.iter().rev().find(|b| b.pr.is_some());
    let count = binding.map(|b| b.pr_count as usize).filter(|n| *n > 1);
    // The number and its link come from one source, so they never name two
    // PRs: the newest binding with a PR, else the row's own number unlinked.
    let shown = match binding {
        Some(b) => (b.pr, b.pr_url.clone()),
        None => (a.pr, None),
    };
    let body = match shown {
        (Some(n), Some(url)) => {
            div().child(link_line("right-pr".into(), format!("#{n}"), url, p, cx))
        }
        (Some(n), None) => div().child(ui::text(format!("#{n}"), Role::Body, p)),
        (None, _) => div().child(ui::quiet("no PR yet", p)),
    };
    ("Pull request".into(), count, body)
}

fn changes_card(
    root: &Root,
    a: &AgentRow,
    cwd: Option<&str>,
    p: &Palette,
    cx: &mut Context<Root>,
) -> (String, Option<usize>, Div) {
    let title = "Changes".to_string();
    if let Some(r) = &a.remote {
        return (
            title,
            None,
            div().child(ui::quiet(format!("on {}, not read from here", r.host), p)),
        );
    }
    let Some(cwd) = cwd else {
        return (
            title,
            None,
            div().child(ui::quiet("no pane, so no working directory", p)),
        );
    };
    let read = root
        .right
        .changes
        .as_ref()
        .filter(|(c, _)| c == cwd)
        .map(|(_, r)| r);
    let body = match read {
        None => div().child(ui::quiet("reading…", p)),
        Some(Err(DiffFailed::NotARepo)) => div().child(ui::quiet("not a git repository", p)),
        Some(Err(DiffFailed::Git(e))) => div().flex().flex_row().w_full().min_w_0().child(
            ui::role(div(), Role::Fact, p)
                .w_full()
                .truncate()
                .text_color(rgb(p.error))
                .child(e.clone()),
        ),
        Some(Ok(d)) if d.files.is_empty() => div().child(ui::quiet("no changes", p)),
        Some(Ok(d)) => {
            let n = d.files.len();
            let mut out = div().flex().flex_col().child(ui::text(
                format!(
                    "+{} -{} · {n} file{}",
                    d.added,
                    d.deleted,
                    if n == 1 { "" } else { "s" }
                ),
                Role::Body,
                p,
            ));
            let fg = p.fg;
            for (i, (path, add, del)) in d.files.iter().enumerate().take(TOP) {
                out = out.child(
                    div()
                        .id(ElementId::Name(format!("changes-open-{i}").into()))
                        .flex()
                        .flex_row()
                        .w_full()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(rgb(fg)))
                        .child(ui::clamp(path.clone(), Role::Meta, p))
                        .child(ui::text(format!("+{add} -{del}"), Role::Fact, p))
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.act(Action::OpenDiff, cx);
                        })),
                );
            }
            if n > TOP {
                out = out.child(ui::text(format!("{} more", n - TOP), Role::Hint, p));
            }
            return (title, Some(n), out);
        }
    };
    (title, None, body)
}

fn context_card(a: &AgentRow, p: &Palette) -> (String, Option<usize>, Div) {
    let body = match a.context_used_pct {
        None => div().child(ui::quiet("not measured", p)),
        Some(pct) => {
            let mut out = div().flex().flex_col().gap_1().child(ui::text(
                format!("{pct}% of context"),
                Role::Body,
                p,
            ));
            if let Some((used, total)) = a.context_tokens {
                out = out.child(ui::text(
                    format!("{} / {}", ui::count(used), ui::count(total)),
                    Role::Fact,
                    p,
                ));
            }
            out.child(
                div().h(px(4.0)).w_full().bg(rgb(p.border)).child(
                    div()
                        .h_full()
                        .w(relative(f32::from(pct.min(100)) / 100.0))
                        .bg(rgb(p.accent)),
                ),
            )
        }
    };
    ("Context".into(), None, body)
}

fn outputs_card(
    root: &Root,
    a: &AgentRow,
    cwd: Option<&str>,
    p: &Palette,
    cx: &mut Context<Root>,
) -> (String, Option<usize>, Div) {
    let title = "Outputs".to_string();
    if let Some(r) = &a.remote {
        return (
            title,
            None,
            div().child(ui::quiet(format!("on {}, not read from here", r.host), p)),
        );
    }
    if a.harness.as_deref() != Some("claude") {
        return (
            title,
            None,
            div().child(ui::quiet("no outputs: this pane runs no claude session", p)),
        );
    }
    let streamed = root.chat.key.as_ref().map(|k| k.session_id.as_str());
    if streamed.is_none() || streamed != a.harness_session_id.as_deref() {
        return (
            title,
            None,
            div().child(ui::quiet("open its chat to list outputs", p)),
        );
    }
    let files = outputs(&root.chat.conv.written(), cwd);
    if files.is_empty() {
        return (
            title,
            None,
            div().child(ui::quiet("no files written outside the repo", p)),
        );
    }
    let n = files.len();
    let mut out = div().flex().flex_col();
    for (i, path) in files.into_iter().take(TOP).enumerate() {
        out = out.child(link_line(
            format!("right-out-{i}"),
            path.clone(),
            path,
            p,
            cx,
        ));
    }
    if n > TOP {
        out = out.child(ui::text(format!("{} more", n - TOP), Role::Hint, p));
    }
    (title, Some(n), out)
}

fn questions_card(
    root: &Root,
    p: &Palette,
    cx: &mut Context<Root>,
) -> (String, Option<usize>, Div) {
    let title = "Questions".to_string();
    if !root.board.read_yet() {
        return (title, None, div().child(ui::quiet("reading…", p)));
    }
    let qs = root.board.questions_newest_first();
    if qs.is_empty() {
        return (
            title,
            Some(0),
            div().child(ui::quiet("nothing waits on you", p)),
        );
    }
    let n = qs.len();
    // min_w_0 down the chain lets each title truncate to an ellipsis
    // inside the card padding instead of clipping at the card edge.
    let mut out = div().flex().flex_col().min_w_0();
    for (i, q) in qs.iter().take(TOP).enumerate() {
        let action = Action::OpenAnswer(q.item.id.clone());
        let pp = *p;
        out = out.child(
            div()
                .id(ElementId::Name(format!("right-q-{i}").into()))
                .flex()
                .flex_row()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(pp.hover)))
                .child(div().flex_none().text_color(rgb(p.warn)).child("◆"))
                .child(ui::clamp(q.item.title.clone(), Role::Body, p))
                .on_click(cx.listener(move |root, _, _, cx| root.act(action.clone(), cx))),
        );
    }
    if n > TOP {
        out = out.child(ui::text(format!("+{} more", n - TOP), Role::Hint, p));
    }
    (title, Some(n), out)
}

fn view_card(root: &Root, target: &str, p: &Palette) -> (String, Option<usize>, Div) {
    let (title, view) = root.ext.panel_view(target);
    let body = match view {
        None => div().child(ui::quiet("reading…", p)),
        Some(Err(e)) => div().child(ui::text(e.0, Role::Fact, p).text_color(rgb(p.error))),
        Some(Ok(view)) => {
            let mut out = div().flex().flex_col().gap_1();
            for block in &view.blocks {
                out = out.child(super::mods::view_block(block, p));
            }
            out
        }
    };
    (title.unwrap_or_else(|| target.to_string()), None, body)
}

/// The list's last row: "+ panel", which lists installed view mods not
/// shown yet.
fn add_row(root: &Root, p: &Palette, cx: &mut Context<Root>) -> Div {
    let toggle = PanelAct::ToggleAdd;
    let mut out = div().flex().flex_col().child(
        div()
            .id("right-add")
            .cursor_pointer()
            .child(ui::text("+ panel", Role::Meta, p))
            .on_click(cx.listener(move |root, _, _, cx| root.act_panel(toggle.clone(), cx))),
    );
    if !root.right.adding {
        return out;
    }
    let shown: HashSet<&str> = root.right.saved.cards.iter().map(String::as_str).collect();
    let mut offered: HashMap<String, String> = root
        .ext
        .view_mods()
        .into_iter()
        .filter(|(target, _)| !shown.contains(target.as_str()))
        .collect();
    let builtin = [
        ("fno.pr", "Pull request"),
        ("fno.changes", "Changes"),
        ("fno.context", "Context"),
        ("fno.outputs", "Outputs"),
        ("fno.questions", "Questions"),
    ];
    for (id, title) in builtin {
        if !shown.contains(id) {
            offered.insert(id.to_string(), title.to_string());
        }
    }
    if offered.is_empty() {
        return out.child(ui::quiet("every panel is shown", p));
    }
    let mut offered: Vec<(String, String)> = offered.into_iter().collect();
    offered.sort();
    for (i, (target, title)) in offered.into_iter().enumerate() {
        let add = PanelAct::Add(target);
        out = out.child(
            div()
                .id(ElementId::Name(format!("right-add-{i}").into()))
                .cursor_pointer()
                .pl_3()
                .child(ui::text(title, Role::Body, p))
                .on_click(cx.listener(move |root, _, _, cx| root.act_panel(add.clone(), cx))),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_totals_and_sorts_biggest_first_with_binary_as_zero() {
        let d = parse_numstat("3\t1\tsrc/a.rs\n-\t-\tlogo.png\n40\t2\tsrc/b.rs\n\n");
        assert_eq!((d.added, d.deleted), (43, 3));
        let order: Vec<&str> = d.files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(order, ["src/b.rs", "src/a.rs", "logo.png"]);
    }

    #[test]
    fn outputs_keep_files_outside_the_repo_newest_first_once() {
        let written = [
            "/repo/src/a.rs",
            "/tmp/report.md",
            "/repo-other/x.md",
            "/tmp/report.md",
            "/Users/me/notes.md",
        ];
        assert_eq!(
            outputs(&written, Some("/repo/")),
            ["/Users/me/notes.md", "/tmp/report.md", "/repo-other/x.md"]
        );
        assert_eq!(outputs(&written, None).len(), 4);
    }

    #[test]
    fn parse_diff_numbers_lines_from_each_hunk_header_across_files() {
        // Two files, the first with two hunks: the numbers restart at each
        // header, added and context lines carry the new-file number, deleted
        // lines the old-file number. The `---` header lines must not read as
        // deleted lines.
        let text = "\
diff --git a/src/app.rs b/src/app.rs
index 1111111..2222222 100644
--- a/src/app.rs
+++ b/src/app.rs
@@ -10,2 +10,2 @@ fn run() {
 unchanged
-old name
+new name
@@ -40,2 +42,3 @@ fn other() {
 context three
+added three
 context four
diff --git a/src/lib.rs b/src/lib.rs
index 3333333..4444444 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -3,1 +3,2 @@
 ctx in lib
+new in lib
";
        let files = parse_diff(text);
        let [app, lib] = files.as_slice() else {
            panic!("want 2 files, got {}", files.len())
        };
        assert_eq!(app.path, "src/app.rs");
        assert_eq!(lib.path, "src/lib.rs");

        let [h1, h2] = app.hunks.as_slice() else {
            panic!("want 2 hunks, got {}", app.hunks.len())
        };
        assert_eq!((h1.old_start, h1.new_start), (10, 10));
        assert_eq!(
            h1.lines,
            vec![
                DiffLine::Ctx {
                    no: 10,
                    text: "unchanged".into()
                },
                DiffLine::Del {
                    no: 11,
                    text: "old name".into()
                },
                DiffLine::Add {
                    no: 11,
                    text: "new name".into()
                },
            ]
        );
        assert_eq!((h2.old_start, h2.new_start), (40, 42));
        assert_eq!(
            h2.lines,
            vec![
                DiffLine::Ctx {
                    no: 42,
                    text: "context three".into()
                },
                DiffLine::Add {
                    no: 43,
                    text: "added three".into()
                },
                DiffLine::Ctx {
                    no: 44,
                    text: "context four".into()
                },
            ]
        );
        let [h3] = lib.hunks.as_slice() else {
            panic!("want 1 hunk, got {}", lib.hunks.len())
        };
        assert_eq!(
            h3.lines,
            vec![
                DiffLine::Ctx {
                    no: 3,
                    text: "ctx in lib".into()
                },
                DiffLine::Add {
                    no: 4,
                    text: "new in lib".into()
                },
            ]
        );
    }

    #[test]
    fn binary_entry_lists_the_file_with_no_lines_and_the_next_file_still_parses() {
        let text = "\
diff --git a/assets/logo.png b/assets/logo.png
index 1111111..2222222 100644
Binary files a/assets/logo.png and b/assets/logo.png differ
diff --git a/src/main.rs b/src/main.rs
index 3333333..4444444 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,2 +1,2 @@
 fn main() {
-    one();
+    two();
";
        let files = parse_diff(text);
        let [bin_file, code_file] = files.as_slice() else {
            panic!("want 2 files, got {}", files.len())
        };
        assert_eq!(bin_file.path, "assets/logo.png");
        assert!(bin_file.binary);
        assert!(bin_file.hunks.is_empty());
        assert_eq!(code_file.path, "src/main.rs");
        let [hunk] = code_file.hunks.as_slice() else {
            panic!("want 1 hunk, got {}", code_file.hunks.len())
        };
        assert_eq!(
            hunk.lines,
            vec![
                DiffLine::Ctx {
                    no: 1,
                    text: "fn main() {".into()
                },
                DiffLine::Del {
                    no: 2,
                    text: "    one();".into()
                },
                DiffLine::Add {
                    no: 2,
                    text: "    two();".into()
                },
            ]
        );
    }

    #[test]
    fn mail_threads_sort_into_the_three_sections() {
        let row = |thread: &str, from: &str, to: &str, ts: &str| UnreadRow {
            id: format!("{thread}-{ts}"),
            thread: thread.into(),
            from: from.into(),
            to: to.into(),
            kind: String::new(),
            ts: ts.into(),
            in_reply_to: None,
            body: String::new(),
        };
        let rows = [
            row("a", "candor", "fno", "1"),
            row("b", "atticus", "1a2b3c4d", "2"),
            row("c", "candor", "atticus", "3"),
            row("c", "atticus", "candor", "4"),
        ];
        let [you, focused, between] =
            mail_sections(&rows, Some(("zenobia", Some("1a2b3c4d-0000"))));
        assert_eq!(you.len(), 1);
        assert_eq!(focused.len(), 1);
        assert_eq!(between.len(), 1);
        assert_eq!(between.first().map(|r| r.ts.as_str()), Some("4"));
    }
}
