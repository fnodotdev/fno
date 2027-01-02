//! The notifications bell panel: ready and settled questions beside fleet
//! announcements. Its projection reads stay off the UI loop.

use super::*;
use serde_json::Value;

/// The panel's width until the operator drags its border; persisted after.
const DEFAULT_W: u16 = 48;
/// The narrowest drag; the tab strip still reads at this width.
const MIN_W: u16 = 32;

/// The three widths the panel takes: the dragged width, the wide
/// three-fifths toggle, and the whole terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Size {
    Normal,
    Wide,
    Full,
}

pub(crate) struct Panel {
    pub(super) open: bool,
    projection: Option<Value>,
    error: Option<String>,
    inflight: bool,
    last_read: Option<Instant>,
    generation: u64,
    pub(super) selected: usize,
    esc: Vec<u8>,
    unread: bool,
    pub(super) tab: Tab,
    /// The operator's dragged width inside the Normal size: loaded from
    /// mux-view.json at startup, persisted after a drag.
    width: u16,
    /// Which of the three widths paints now; holds across open and close.
    pub(super) size: Size,
    /// The size `F` returns to.
    restore: Size,
    /// The width at grab while a border drag is live.
    drag_from: Option<u16>,
    /// The Questions tab's marked rows, sent by `c` and dropped on close.
    pub(super) marks: std::collections::BTreeSet<String>,
    /// The Decisions tab lists only the decisions with no author, after a tap
    /// on the audit alert; any tab switch clears it.
    pub(super) audit_only: bool,
    /// The channel the loop reads, kept so the decisions board can load off
    /// the input thread and answer on it.
    pub(super) tx: Option<Tx>,
    /// Busy gate: busy seen last frame, the gate's own open, and
    /// the operator's dismissal for the current busy window.
    pub(super) busy_seen: bool,
    pub(super) busy_forced: bool,
    pub(super) busy_latch: bool,
    /// The gate's open is passive until the operator touches it: keys do
    /// not route to the panel and a click outside neither closes nor
    /// swallows, so a mid-typing reveal never steals input.
    pub(super) busy_revealed: bool,
}

/// The generation a decisions-board load answers with; the panel's own
/// generations count up from zero and never reach it.
pub(super) const BOARD_GEN: u64 = u64::MAX;

#[derive(Clone)]
enum Row {
    Header(String),
    Question(String),
    Clear(usize),
    /// Decisions with no recorded author and no recorded review mark; a tap opens the audit queue.
    Audit(usize),
    /// One decision: its line, and the question it answered when it has one.
    Decision(String, Option<String>),
    /// One persona slug of the project's profile directory; Enter opens
    /// its page (drafts carry the Approve key).
    Persona(String),
    Announcement(String),
    Info(String),
}

#[derive(Debug, Clone)]
pub(super) enum Hit {
    Toggle,
    Focus,
    Clear,
    Audit,
    Question(String),
    /// A persona row: Enter or a tap opens the persona's page.
    Persona(String),
    Tab(Tab),
}

/// The strip and its order (the 2026-10-05 tabs ruling): System holds
/// machine and fleet alerts so they leave Announcements; All merges the
/// three, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    All,
    Questions,
    Decisions,
    Personas,
    Announcements,
    System,
}

const TABS: [Tab; 6] = [
    Tab::All,
    Tab::Questions,
    Tab::Decisions,
    Tab::Personas,
    Tab::Announcements,
    Tab::System,
];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Questions => "Questions",
            Tab::Decisions => "Decisions",
            Tab::Personas => "Personas",
            Tab::Announcements => "Announcements",
            Tab::System => "System",
        }
    }
}

/// Columns the panel covers on a `cols`-wide terminal. The clamp is
/// transient: `width` keeps the operator's choice across a shrink and grow.
fn panel_width(view: &View, cols: usize) -> usize {
    let max = cols.saturating_sub(1).max(1);
    match view.bell.size {
        Size::Full => cols,
        Size::Wide => (cols * 3 / 5).max(MIN_W as usize).min(max),
        Size::Normal => (view.bell.width as usize).max(MIN_W as usize).min(max),
    }
}

impl Panel {
    pub(crate) fn initial() -> Self {
        Self {
            open: false,
            projection: None,
            error: None,
            inflight: false,
            last_read: None,
            generation: 0,
            selected: 0,
            esc: Vec::new(),
            unread: false,
            tab: Tab::All,
            width: crate::view_store::load_bell_width().unwrap_or(DEFAULT_W),
            size: Size::Normal,
            restore: Size::Normal,
            drag_from: None,
            marks: std::collections::BTreeSet::new(),
            audit_only: false,
            tx: None,
            busy_seen: false,
            busy_forced: false,
            busy_latch: false,
            busy_revealed: false,
        }
    }
}

pub(crate) type Tx = tokio::sync::mpsc::UnboundedSender<(u64, Result<Value, String>)>;

/// Open the panel and hand back the generation a later
/// [`apply`] must carry: the snapshot seam pairs this with one synchronous
/// gather where the live loop would kick one.
pub(crate) fn open(view: &mut View) -> u64 {
    let generation = view.bell.generation.wrapping_add(1);
    view.bell.open = true;
    view.bell.generation = generation;
    view.bell.last_read = None;
    view.questions_kick_at = None;
    if let Some(projection) = view.bell.projection.as_ref() {
        mark_seen(projection);
        view.bell.unread = false;
    }
    if let Some(feed) = view.feed.take() {
        view.feed_parked = Some(super::feed_view::park(feed));
    }
    view.region_owner = super::region_focus::RegionOwner::Pane;
    generation
}

/// Open the panel on its Decisions tab.
pub(super) fn open_decisions(view: &mut View) {
    open(view);
    // An explicit open during a busy window takes the panel from the gate,
    // same as the toggle: busy-clear leaves it alone.
    if layout_busy(view) {
        view.bell.busy_forced = false;
        view.bell.busy_revealed = false;
    }
    show_decisions(view, false);
}

fn show_decisions(view: &mut View, audit_only: bool) {
    view.bell.tab = Tab::Decisions;
    view.bell.selected = 0;
    view.bell.audit_only = audit_only;
}

pub(crate) fn close(view: &mut View) {
    if view.bell.open {
        // Every close while a row is busy is an operator's (the toggle, Esc
        // or a click outside): it dismisses the busy gate for this window.
        if layout_busy(view) {
            view.bell.busy_latch = true;
        }
        view.bell.open = false;
        view.bell.generation = view.bell.generation.wrapping_add(1);
        view.bell.drag_from = None;
        view.bell.marks.clear();
    }
}

pub(crate) fn toggle(view: &mut View) {
    if view.bell.open {
        close(view);
    } else {
        open(view);
        // An open by hand during a busy window takes the panel from the
        // gate: busy-clear leaves it where the operator put it.
        if layout_busy(view) {
            view.bell.busy_forced = false;
            view.bell.busy_revealed = false;
        }
    }
}

/// A revealed panel is passive: it paints and its rows answer clicks, but
/// it owns neither the keyboard nor the click-outside dismissal until the
/// operator touches it, so a mid-typing reveal never steals input.
pub(crate) fn revealed(view: &View) -> bool {
    view.bell.busy_revealed
}

/// The operator touched a revealed panel (a click on it or its border):
/// it becomes a real open and the normal panel semantics resume.
pub(crate) fn adopt(view: &mut View) {
    view.bell.busy_revealed = false;
}

/// Busy mode's predicate: any agent row carrying busy state, the same
/// fields the badges paint - a dnd hold (`[DND]` or `[HELD]`) or held mail
/// (`[N queued]`). `held_conversation` adds nothing: the hold-store
/// projection stamps it only beside `dnd` (hold_marks.rs), so every
/// machine-armed hold already reads through `dnd`.
fn layout_busy(view: &View) -> bool {
    view.layout
        .agents
        .iter()
        .any(|a| a.dnd || a.mail_held.unwrap_or(0) > 0)
}

/// Busy mode shows the decisions side panel: while a row is busy,
/// a closed panel opens on its Questions tab when open questions exist.
/// An operator close during the busy window latches the force-open off
/// until busy clears, and a panel the gate opened closes again when busy
/// clears; a panel the operator opened by hand never moves. Runs from the
/// tick every frame, beside the bell's kick, reading in-memory state only.
pub(crate) fn apply_busy_gate(view: &mut View) {
    let busy = layout_busy(view);
    let was_busy = view.bell.busy_seen;
    view.bell.busy_seen = busy;
    if busy {
        if !was_busy {
            // A fresh busy window clears the last one's dismissal and
            // ownership.
            view.bell.busy_latch = false;
            view.bell.busy_forced = false;
            view.bell.busy_revealed = false;
        }
        if view.bell.open || view.bell.busy_latch {
            // Open by the gate (an earlier frame), open by the operator's
            // hand, or dismissed for this window: the gate moves nothing.
            return;
        }
        open(view);
        view.bell.busy_forced = true;
        view.bell.busy_revealed = true;
        pick_busy_tab(view);
    } else if was_busy {
        // The busy window ended: the dismissal lapses with it, and only
        // the gate's own open unwinds.
        view.bell.busy_latch = false;
        if view.bell.busy_forced {
            view.bell.busy_forced = false;
            view.bell.busy_revealed = false;
            if view.bell.open {
                close(view);
            }
        }
    }
}

/// The tab a busy force-open lands on: Questions when open questions
/// exist (the missed asks are what busy mode reveals), the operator's
/// tab otherwise.
fn pick_busy_tab(view: &mut View) {
    let has_open = view
        .questions_merged()
        .as_ref()
        .into_iter()
        .flat_map(|fold| fold.items.iter())
        .any(|q| q.state == "open" && !q.settled);
    if has_open && view.bell.tab != Tab::Questions {
        view.bell.tab = Tab::Questions;
        view.bell.selected = 0;
        // The field's own rule: any tab switch clears it.
        view.bell.audit_only = false;
    }
}

/// The bell's glyph: a bullet, the notification dot. The operator's
/// 2026-10-04 ask was the single-column Nerd Font bell (`\u{f0f3}`), and the
/// fallback control picture (`\u{2407}`) also failed the live screenshot
/// step: the font renders it as a raw control glyph. A TUI cannot detect
/// font coverage, so the button carries the one character every font
/// renders and every reader takes as a notifier.
const BELL_GLYPH: char = '\u{2022}';

fn decision_facts(view: &View) -> Option<&Value> {
    view.bell.projection.as_ref()?.get("decision_facts")
}

/// The Decisions tab: every decision from the last index read, newest first.
/// A row that answered a question opens that question's page.
fn decision_rows(view: &View) -> Vec<Row> {
    if let Some(e) = decision_facts(view)
        .and_then(|f| f.get("error"))
        .and_then(Value::as_str)
    {
        return vec![Row::Info(format!("decisions unavailable: {e}"))];
    }
    let key = if view.bell.audit_only {
        "audit_rows"
    } else {
        "rows"
    };
    let Some(rows) = decision_facts(view)
        .and_then(|f| f.get(key))
        .and_then(Value::as_array)
    else {
        return vec![Row::Info("loading decisions...".into())];
    };
    let note = view
        .bell
        .audit_only
        .then(|| Row::Info("decisions with no author; press 3 for all".into()));
    note.into_iter()
        .chain(rows.iter().filter_map(|r| {
            let text = r.get("text")?.as_str()?.to_string();
            let question = r.get("question_id").and_then(Value::as_str);
            Some(Row::Decision(text, question.map(str::to_string)))
        }))
        .collect()
}

/// The decision that answered `question_id`, from the last alerts read.
pub(super) fn decision_for(view: &View, question_id: &str) -> Option<String> {
    let facts = view.bell.projection.as_ref()?.get("decision_facts")?;
    let text = facts.get("by_question")?.get(question_id)?;
    text.as_str().map(str::to_string)
}

pub(crate) fn button_label(view: &View) -> String {
    let mut label = String::from(BELL_GLYPH);
    let count = ready_count(view);
    if count > 0 {
        let digits = count.to_string();
        for ch in digits.chars() {
            label.push(match ch {
                '0' => '⁰',
                '1' => '¹',
                '2' => '²',
                '3' => '³',
                '4' => '⁴',
                '5' => '⁵',
                '6' => '⁶',
                '7' => '⁷',
                '8' => '⁸',
                '9' => '⁹',
                _ => ch,
            });
        }
    }
    if has_unread(view) {
        label.push('•');
    }
    label
}

/// Columns kept clear right of the bell: a host terminal (an iPad app's `...`
/// button, rounded corner chrome) can cover the last few cells of row 0 and
/// clip the count.
const BELL_RIGHT_INSET: usize = 5;

/// The bell's seat: the far right of the mux top bar (terminal row 0), inset
/// [`BELL_RIGHT_INSET`] columns from the edge so host corner chrome never
/// covers it. Shows whether or not the sideline is open. Full-terminal
/// columns; a transient notice paints under it, never over.
pub(crate) fn button_range(view: &View) -> std::ops::Range<usize> {
    let width = unicode_width::UnicodeWidthStr::width(button_label(view).as_str());
    let cols = view.term.1 as usize;
    cols.saturating_sub(width + BELL_RIGHT_INSET)..cols.saturating_sub(BELL_RIGHT_INSET)
}

pub(super) fn button_at(view: &View, row: u16, col: u16) -> bool {
    row == 0 && button_range(view).contains(&(col as usize))
}

pub(crate) fn paint_button(view: &View, cells: &mut [Cell], cols: usize) {
    let range = button_range(view);
    paint(
        cells,
        cols,
        0,
        range.start,
        range.len(),
        &button_label(view),
        view.theme.brand,
        true,
    );
}

pub(crate) fn maybe_kick(view: &mut View, tx: &Tx) {
    view.bell.tx.get_or_insert_with(|| tx.clone());
    if view.panel_w() == 0 {
        return;
    }
    let panel = &mut view.bell;
    if panel.inflight
        || panel
            .last_read
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(30))
    {
        return;
    }
    panel.inflight = true;
    panel.last_read = Some(Instant::now());
    let generation = panel.generation;
    let tx = tx.clone();
    tokio::spawn(async move {
        // The Messages board's read, when it landed within the bell's own
        // 30s window, answers: the bell wants only the announcements.
        let mut result =
            match crate::messages_model::cached_within(std::time::Duration::from_secs(30)) {
                Some(shared) => Ok(serde_json::json!({
                    "announcements": shared.pointer("/announcements").cloned().unwrap_or_default(),
                })),
                None => crate::messages_model::gather().await.inspect(|v| {
                    crate::messages_model::remember(&std::sync::Arc::new(v.clone()));
                }),
            };
        if let Ok(Value::Object(map)) = &mut result {
            let facts = tokio::task::spawn_blocking(crate::decisions_overlay::bell_facts)
                .await
                .unwrap_or_default();
            map.insert("decision_facts".into(), facts);
        }
        let _ = tx.send((generation, result));
    });
}

pub(crate) fn apply(view: &mut View, generation: u64, result: Result<Value, String>) {
    if generation == BOARD_GEN {
        super::decisions_view::adopt(view, result);
        return;
    }
    let panel = &mut view.bell;
    panel.inflight = false;
    if panel.generation != generation {
        return;
    }
    match result {
        Ok(value) => {
            panel.error = None;
            panel.unread = has_unread_in(&value);
            panel.projection = Some(value);
        }
        Err(error) => panel.error = Some(error),
    }
    clamp_selection(view);
}

fn mark_seen(projection: &Value) {
    if let Some(ts) = projection
        .get("announcements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("ts").and_then(Value::as_str))
        .filter_map(|ts| timestamp_key(ts).map(|epoch| (epoch, ts)))
        .max_by_key(|(epoch, _)| *epoch)
        .map(|(_, ts)| ts)
    {
        crate::view_store::save_bell_seen_at(ts);
    }
}

/// The columns the rows are painted in: the host column while a page is
/// docked beside the bell, else the panel.
fn painted_width(view: &View) -> usize {
    use super::persona_overlay::{dock_columns, persona_pane_rect, Home};
    let beside = view.persona.as_ref().filter(|o| o.home == Home::Bell);
    beside
        .and_then(|_| persona_pane_rect(view))
        .and_then(|(_, _, _, w)| dock_columns(view, w))
        .map_or_else(|| panel_width(view, view.term.1 as usize), |(host, _)| host)
}

/// The rows as painted, so a selected index names the row on screen.
fn rows(view: &View) -> Vec<Row> {
    rows_at(view, painted_width(view))
}

fn rows_at(view: &View, width: usize) -> Vec<Row> {
    match view.bell.tab {
        Tab::Questions => question_rows(view, width),
        Tab::Decisions => decision_rows(view),
        Tab::Personas => persona_rows(&super::persona_overlay::session_project(view)),
        Tab::Announcements => announcement_rows(view, false, width),
        Tab::System => announcement_rows(view, true, width),
        Tab::All => all_rows(view, width),
    }
}

/// The Personas tab: every persona file of the project's profile
/// directory, drafts marked. The same directory read the doors validate.
fn persona_rows(project: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let root = super::persona_overlay::customers_root_pub(project);
    // The D3440 layout nests one PERSONA.md per persona directory; the
    // flat <slug>.md stays the fallback the unmigrated records read.
    let mut personas: Vec<String> = std::fs::read_dir(&root)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    if p.is_dir() && p.join("PERSONA.md").is_file() {
                        return p.file_name().map(|s| s.to_string_lossy().into_owned());
                    }
                    (p.extension().is_some_and(|x| x == "md"))
                        .then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                        .flatten()
                })
                .collect()
        })
        .unwrap_or_default();
    personas.sort();
    if personas.is_empty() {
        out.push(Row::Info(format!(
            "no personas at {}",
            super::persona_overlay::display_path(&root.join("<persona>.md"), 32)
        )));
        return out;
    }
    for p in personas {
        let page = super::persona_overlay::open_page_for(project, &p);
        let mark = if page.is_draft() { " (draft)" } else { "" };
        out.push(Row::Persona(format!("{p}{mark}")));
    }
    out
}

/// The line that says other machines' questions do not arrive here, wrapped
/// so a narrow panel still shows the machine and the time.
fn lag_rows(view: &View, width: usize) -> Vec<Row> {
    let fold = view.questions_fold.as_ref();
    let Some(lag) = fold.and_then(|fold| fold.board_lag.as_deref()) else {
        return Vec::new();
    };
    let lines = wrap_body(lag, text_width(width));
    lines.into_iter().map(Row::Info).collect()
}

/// The Questions tab: the cached fold, open questions, then answered with
/// the clear row. A failed read keeps the last good fold and says so; it
/// never blanks the board to 0.
fn question_rows(view: &View, width: usize) -> Vec<Row> {
    let mut out = Vec::new();
    let merged = view.questions_merged();
    if view.questions_degraded && view.questions_index.is_none() {
        out.push(Row::Info(format!(
            "stale: {} \u{b7} showing the last read",
            view.questions_degraded_reason
                .as_deref()
                .unwrap_or("read failed")
        )));
    } else if view.questions_fold.is_none() {
        out.push(Row::Info("loading questions...".into()));
        out.push(Row::Info(
            "\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}"
                .into(),
        ));
    }
    if view.questions_inflight && view.questions_fold.is_some() {
        out.push(Row::Info("refreshing...".into()));
    }
    out.extend(lag_rows(view, width));
    let mut open: Vec<_> = merged
        .as_ref()
        .into_iter()
        .flat_map(|fold| fold.items.iter())
        .filter(|q| q.state == "open" && !q.settled)
        .collect();
    open.sort_by_key(|q| !q.ready);
    for q in open.iter() {
        out.push(Row::Question(q.id.clone()));
    }
    if merged.is_some() && open.is_empty() {
        out.push(Row::Info("no open questions".into()));
    }
    let settled: Vec<_> = merged
        .as_ref()
        .into_iter()
        .flat_map(|fold| fold.items.iter())
        .filter(|q| q.settled)
        .collect();
    if !settled.is_empty() {
        out.push(Row::Header(format!("Answered ({})", settled.len())));
        for q in settled.iter() {
            out.push(Row::Question(q.id.clone()));
        }
        out.push(Row::Clear(settled.len()));
    }
    out
}

/// One row per subject, newest first, expired rows hidden. The subject is
/// the summary with its digits collapsed, so progress updates of one story
/// ("busy for 40 minutes", "busy for 71 minutes") hold one row.
fn announcement_rows(view: &View, system: bool, width: usize) -> Vec<Row> {
    let mut out = Vec::new();
    let Some(items) = view
        .bell
        .projection
        .as_ref()
        .and_then(|p| p.get("announcements"))
        .and_then(Value::as_array)
    else {
        if let Some(error) = view.bell.error.as_ref() {
            out.push(Row::Info(format!("unavailable: {error}")));
        } else {
            out.push(Row::Info("loading announcements...".into()));
            out.push(Row::Info(
                "\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}\u{2582}"
                    .into(),
            ));
        }
        return out;
    };
    let rows = deduped(
        items
            .iter()
            .filter(|item| standing(item))
            .filter(|item| item.get("system").and_then(Value::as_bool) == Some(system))
            .collect::<Vec<_>>(),
    );
    if rows.is_empty() {
        out.push(Row::Info("nothing here".into()));
    }
    for item in rows {
        push_announcement(&mut out, item, width);
    }
    if let Some(error) = view.bell.error.as_ref() {
        out.push(Row::Info(format!("stale: {error}")));
    }
    out
}

/// The All tab: open questions and deduped announcements in one stream,
/// newest first (the tabs ruling).
fn all_rows(view: &View, width: usize) -> Vec<Row> {
    let mut out = Vec::new();
    if view.questions_degraded && view.questions_index.is_none() {
        out.push(Row::Info(format!(
            "stale: {} \u{b7} showing the last read",
            view.questions_degraded_reason
                .as_deref()
                .unwrap_or("read failed")
        )));
    } else if view.questions_merged().is_none() {
        out.push(Row::Info("loading questions...".into()));
    }
    out.extend(lag_rows(view, width));
    let audit = view
        .bell
        .projection
        .as_ref()
        .and_then(|p| p.pointer("/decision_facts/audit"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if audit > 0 {
        out.push(Row::Audit(audit as usize));
    }
    let mut stream: Vec<(i64, Vec<Row>)> = Vec::new();
    for q in view
        .questions_merged()
        .as_ref()
        .into_iter()
        .flat_map(|fold| fold.items.iter())
        .filter(|q| q.state == "open" && !q.settled)
    {
        let ts = timestamp_key(&q.created_at).unwrap_or(0);
        stream.push((ts, vec![Row::Question(q.id.clone())]));
    }
    if let Some(items) = view
        .bell
        .projection
        .as_ref()
        .and_then(|p| p.get("announcements"))
        .and_then(Value::as_array)
    {
        for item in deduped(
            items
                .iter()
                .filter(|item| standing(item))
                .collect::<Vec<_>>(),
        ) {
            let ts = timestamp_of(item).unwrap_or(0);
            let mut group = Vec::new();
            push_announcement(&mut group, item, width);
            stream.push((ts, group));
        }
    }
    stream.sort_by(|a, b| b.0.cmp(&a.0));
    if stream.is_empty()
        && !(view.questions_degraded && view.questions_index.is_none())
        && view.questions_merged().is_some()
    {
        out.push(Row::Info("nothing here".into()));
    }
    for (_, group) in stream {
        out.extend(group);
    }
    out
}

fn push_announcement(out: &mut Vec<Row>, item: &Value, width: usize) {
    let sender = item.get("from").and_then(Value::as_str).unwrap_or("system");
    let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
    let badge = if item.get("system").and_then(Value::as_bool) == Some(true) {
        "\u{2699} "
    } else {
        ""
    };
    out.push(Row::Announcement(format!("{badge}{sender}: {summary}")));
    if let Some(body) = item
        .get("body")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.extend(
            wrap_body(body, width.saturating_sub(4).max(1))
                .into_iter()
                .map(|line| Row::Info(format!("  {line}"))),
        );
    }
    if let Some(expires) = item.get("expires").and_then(Value::as_str) {
        out.push(Row::Info(format!("  expires {expires}")));
    }
}

/// A row stands until its `expires`; the projection's own check rides a
/// cached read, so the panel re-reads the clock and hides the dead rows.
fn standing(item: &Value) -> bool {
    match item
        .get("expires")
        .and_then(Value::as_str)
        .and_then(timestamp_key)
    {
        Some(expires) => expires > chrono::Utc::now().timestamp_millis(),
        None => true,
    }
}

fn subject_of(item: &Value) -> String {
    item.get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_ascii_digit() { '#' } else { c })
        .collect()
}

fn deduped<'a>(items: Vec<&'a Value>) -> Vec<&'a Value> {
    let mut newest: Vec<(String, &'a Value)> = Vec::new();
    for item in items {
        let subject = subject_of(item);
        match newest.iter_mut().find(|(s, _)| *s == subject) {
            Some((_, row)) if timestamp_of(*row) >= timestamp_of(item) => {}
            Some(slot) => slot.1 = item,
            None => newest.push((subject, item)),
        }
    }
    newest.into_iter().map(|(_, row)| row).collect()
}

/// The strip's counts, in TABS order. An unread board reads as an ellipsis,
/// never 0.
fn tab_counts(view: &View) -> [String; 6] {
    let unread = "…".to_string();
    let open = view.questions_merged().map(|fold| {
        fold.items
            .iter()
            .filter(|q| q.state == "open" && !q.settled)
            .count()
    });
    let dec = decision_facts(view)
        .and_then(|f| f.get("total"))
        .and_then(Value::as_u64)
        .map_or(unread.clone(), |n| n.to_string());
    let personas =
        super::persona_overlay::count_personas(&super::persona_overlay::session_project(view));
    let Some((ann, sys)) = split_announcements(view) else {
        return [
            unread.clone(),
            unread.clone(),
            dec,
            personas.clone(),
            unread.clone(),
            unread,
        ];
    };
    let q = open.map_or(unread.clone(), |n| n.to_string());
    let total = open.unwrap_or(0) + ann + sys;
    [
        total.to_string(),
        q,
        dec,
        personas,
        ann.to_string(),
        sys.to_string(),
    ]
}

fn split_announcements(view: &View) -> Option<(usize, usize)> {
    let items = view
        .bell
        .projection
        .as_ref()
        .and_then(|p| p.get("announcements"))
        .and_then(Value::as_array)?;
    let mut ann = 0;
    let mut sys = 0;
    for item in deduped(items.iter().filter(|item| standing(item)).collect()) {
        if item.get("system").and_then(Value::as_bool) == Some(true) {
            sys += 1;
        } else {
            ann += 1;
        }
    }
    Some((ann, sys))
}

/// Each tab's columns on row 0, for the click mapper. The spans derive from
/// the same labels the draw paints (pass the one `tab_counts` read), so the
/// two never drift.
fn tab_spans(view: &View, counts: &[String; 6]) -> Vec<(Tab, std::ops::Range<usize>)> {
    let width = panel_width(view, view.term.1 as usize);
    let x0 = view.term.1 as usize - width;
    let mut col = x0 + 4;
    TABS.iter()
        .enumerate()
        .map(|(i, tab)| {
            let label = format!("{} {}", tab.label(), counts[i]);
            let span = col..col + label.chars().count();
            col = span.end + 1;
            (*tab, span)
        })
        .collect()
}

pub(super) fn hit(view: &View, row: u16, col: u16) -> Option<ChromeHit> {
    let panel = &view.bell;
    if !panel.open {
        return None;
    }
    let width = panel_width(view, view.term.1 as usize);
    let x0 = view.term.1 as usize - width;
    if (col as usize) < x0 || row as usize >= view.term.0 as usize {
        return None;
    }
    if row == 0 {
        let col = col as usize;
        let counts = tab_counts(view);
        return Some(ChromeHit::Bell(
            match tab_spans(view, &counts)
                .into_iter()
                .find(|(_, span)| span.contains(&col))
            {
                Some((tab, _)) => Hit::Tab(tab),
                None => Hit::Focus,
            },
        ));
    }
    if row as usize == view.term.0.saturating_sub(1) as usize {
        return Some(ChromeHit::Bell(Hit::Focus));
    }
    if col as usize == x0 {
        return Some(ChromeHit::Bell(Hit::Focus));
    }
    let all = rows(view);
    let visible = (view.term.0 as usize).saturating_sub(2);
    let start = panel.selected.saturating_sub(visible.saturating_sub(1));
    match all.get(start + row as usize - 1)? {
        Row::Question(id) => Some(ChromeHit::Bell(Hit::Question(id.clone()))),
        Row::Clear(_) => Some(ChromeHit::Bell(Hit::Clear)),
        Row::Audit(_) => Some(ChromeHit::Bell(Hit::Audit)),
        Row::Decision(_, Some(q)) => Some(ChromeHit::Bell(Hit::Question(q.clone()))),
        Row::Persona(p) => Some(ChromeHit::Bell(Hit::Persona(p.clone()))),
        _ => Some(ChromeHit::Bell(Hit::Focus)),
    }
}

/// Begin a width drag when a left press lands on the border column. Full
/// screen has no border to grab.
pub(super) fn begin_drag(view: &mut View, col: u16) -> bool {
    if !view.bell.open || view.bell.size == Size::Full {
        return false;
    }
    let cols = view.term.1 as usize;
    if col as usize != cols - panel_width(view, cols) {
        return false;
    }
    view.bell.drag_from = Some(view.bell.width);
    true
}

/// Set the width from the dragged border column; true when the painted
/// width changed. A drag out of Wide drops to Normal at the dragged width.
fn drag_to(view: &mut View, col: u16) -> bool {
    let cols = view.term.1 as usize;
    let max = cols.saturating_sub(1);
    if (MIN_W as usize) > max {
        return false;
    }
    let before = panel_width(view, cols);
    let want = cols.saturating_sub(col as usize).clamp(MIN_W as usize, max);
    view.bell.size = Size::Normal;
    view.bell.width = want as u16;
    clamp_selection(view);
    panel_width(view, cols) != before
}

/// End the drag; persist the width when it moved.
fn end_drag(view: &mut View) {
    if let Some(from) = view.bell.drag_from.take() {
        if view.bell.width != from {
            crate::view_store::save_bell_width(view.bell.width);
        }
    }
}

/// The first question row's id, for the snapshot seam's marked-row shot.
pub(super) fn first_question_id(view: &View) -> Option<String> {
    question_rows(view, painted_width(view))
        .into_iter()
        .find_map(|r| match r {
            Row::Question(id) => Some(id),
            _ => None,
        })
}

/// The live drag owns every mouse event: Drag(Left) moves the border,
/// anything else ends it. False when no drag is live, so a panel with no
/// drag falls through to the hit and close lines the block ends with.
pub(super) fn drag_mouse(view: &mut View, col: u16, kind: MouseKind) -> bool {
    if view.bell.drag_from.is_none() {
        return false;
    }
    match kind {
        MouseKind::Drag(MouseButton::Left) => {
            drag_to(view, col);
            true
        }
        _ => {
            end_drag(view);
            true
        }
    }
}

pub(crate) fn apply_hit(view: &mut View, hit: Hit) {
    if let Some(projection) = view.bell.projection.as_ref() {
        mark_seen(projection);
        view.bell.unread = false;
    }
    match hit {
        Hit::Toggle => toggle(view),
        Hit::Tab(tab) => {
            view.bell.tab = tab;
            view.bell.selected = 0;
            view.bell.audit_only = false;
        }
        Hit::Focus => {}
        Hit::Clear if !view.question_acting => {
            view.question_clear_settled = true;
            view.question_acting = true;
        }
        Hit::Clear => {}
        Hit::Audit => show_decisions(view, true),
        Hit::Question(id) => view.open_detail_on(&id),
        Hit::Persona(p) => {
            view.persona = Some({
                let mut o = super::persona_overlay::open_page_for(
                    &super::persona_overlay::session_project(view),
                    &p,
                );
                o.home = super::persona_overlay::Home::Bell;
                o
            })
        }
    }
}

/// The merged-view item for `id`, honoring the same index/fold precedence
/// `questions_merged` renders with: the healthy projection wins a shared id,
/// the fresh index wins while the projection is degraded, and an id only one
/// leg holds comes from wherever it lives. Reads the two legs by reference -
/// `questions_merged` itself would clone every fold on every row.
fn question_item<'a>(view: &'a View, id: &str) -> Option<&'a crate::needs_overlay::QuestionItem> {
    let index = view.questions_index.as_ref();
    let fold = view.questions_fold.as_ref();
    let find = |f: Option<&'a crate::needs_overlay::QuestionsFold>| {
        f.and_then(|f| f.items.iter().find(|q| q.id == id))
    };
    let (primary, secondary) = if view.questions_degraded {
        (index, fold)
    } else {
        (fold, index)
    };
    find(primary).or_else(|| find(secondary))
}

fn question_title(view: &View, id: &str) -> String {
    let Some(q) = question_item(view, id) else {
        return id.to_string();
    };
    let title = q.title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    // A question with no text names its asker and node instead of a bare
    // id; the id stays the last resort for a row that names neither.
    let asker = q.asker.as_ref().map(|a| a.handle.as_str()).unwrap_or("");
    let node = q.node.as_deref().unwrap_or("");
    match (!asker.is_empty(), !node.is_empty()) {
        (true, true) => format!("from {asker} on {node}"),
        (true, false) => format!("from {asker}"),
        (false, true) => format!("on {node}"),
        (false, false) => id.to_string(),
    }
}

/// Whether the merged fold still lists `id` as an open question: the
/// archive door refuses settled ids, so marks and sends gate on this.
fn question_open(view: &View, id: &str) -> bool {
    view.questions_merged().is_some_and(|fold| {
        fold.items
            .iter()
            .any(|q| q.id == id && q.state == "open" && !q.settled)
    })
}

fn wrap_body(body: &str, width: usize) -> Vec<String> {
    let sanitized: String = body
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut cols = 0usize;
    for word in sanitized.split_whitespace() {
        let word_cols = unicode_width::UnicodeWidthStr::width(word);
        if !line.is_empty() && cols + 1 + word_cols > width {
            lines.push(std::mem::take(&mut line));
            cols = 0;
        }
        if word_cols <= width {
            if !line.is_empty() {
                line.push(' ');
                cols += 1;
            }
            line.push_str(word);
            cols += word_cols;
            continue;
        }
        for ch in word.chars() {
            let ch_cols = unicode_width::UnicodeWidthChar::width(ch)
                .unwrap_or(0)
                .max(1);
            if cols + ch_cols > width {
                lines.push(std::mem::take(&mut line));
                cols = 0;
            }
            line.push(ch);
            cols += ch_cols;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

pub(crate) fn keys(view: &mut View, bytes: &[u8]) {
    if !bytes.is_empty() {
        if let Some(projection) = view.bell.projection.as_ref() {
            mark_seen(projection);
            view.bell.unread = false;
        }
    }
    let mut esc = std::mem::take(&mut view.bell.esc);
    let keys = fold_selector_keys(&mut esc, bytes);
    view.bell.esc = esc;
    for byte in keys {
        match byte {
            0x1b | b'q' | b'B' => {
                close(view);
                return;
            }
            b'\t' => {
                let i = TABS.iter().position(|t| *t == view.bell.tab).unwrap_or(0);
                view.bell.tab = TABS[(i + 1) % TABS.len()];
                view.bell.selected = 0;
                view.bell.audit_only = false;
            }
            b'1'..=b'6' => {
                view.bell.tab = TABS[(byte - b'1') as usize];
                view.bell.selected = 0;
                view.bell.audit_only = false;
            }
            b'j' => {
                let len = rows(view).len();
                view.bell.selected = (view.bell.selected + 1).min(len.saturating_sub(1));
            }
            b'k' => {
                view.bell.selected = view.bell.selected.saturating_sub(1);
            }
            b'w' => {
                view.bell.size = if view.bell.size == Size::Wide {
                    Size::Normal
                } else {
                    Size::Wide
                };
                // A wider panel rewraps announcement bodies into fewer
                // rows, so the cursor can fall off the end.
                clamp_selection(view);
            }
            b'F' => {
                if view.bell.size == Size::Full {
                    view.bell.size = view.bell.restore;
                } else {
                    view.bell.restore = view.bell.size;
                    view.bell.size = Size::Full;
                }
                clamp_selection(view);
            }
            b' ' => {
                let selected = view.bell.selected;
                if view.bell.tab == Tab::Questions {
                    if let Some(Row::Question(id)) = rows(view).get(selected).cloned() {
                        // Only an open question marks: the archive door
                        // refuses settled ids, so a marked Answered row
                        // would turn c into a refusal instead of a clear.
                        if question_open(view, &id) {
                            if !view.bell.marks.remove(&id) {
                                view.bell.marks.insert(id);
                            }
                            // A mark advances the cursor, so space space
                            // space marks three rows.
                            view.bell.selected =
                                (view.bell.selected + 1).min(rows(view).len().saturating_sub(1));
                        }
                    }
                }
            }
            b'c' => {
                let listed: Vec<String> = question_rows(view, painted_width(view))
                    .into_iter()
                    .filter_map(|r| match r {
                        Row::Question(id) => Some(id),
                        _ => None,
                    })
                    .filter(|id| question_open(view, id))
                    .collect();
                view.bell.marks.retain(|id| listed.contains(id));
                if !view.bell.marks.is_empty() && !view.question_acting {
                    let ids: Vec<String> = listed
                        .iter()
                        .filter(|id| view.bell.marks.contains(*id))
                        .cloned()
                        .collect();
                    view.question_archive = Some(ids);
                    view.question_acting = true;
                    view.bell.marks.clear();
                } else if rows(view).iter().any(|r| matches!(r, Row::Clear(_)))
                    && !view.question_acting
                {
                    view.question_clear_settled = true;
                    view.question_acting = true;
                }
            }
            b'\r' | b'\n' => {
                let selected = view.bell.selected;
                match rows(view).get(selected).cloned() {
                    Some(Row::Question(id)) => view.open_detail_on(&id),
                    Some(Row::Persona(p)) => {
                        view.persona = Some(super::persona_overlay::open_docked_bell("fno", &p))
                    }
                    Some(Row::Audit(_)) => show_decisions(view, true),
                    Some(Row::Decision(_, Some(q))) => view.open_detail_on(&q),
                    Some(Row::Clear(_)) if !view.question_acting => {
                        view.question_clear_settled = true;
                        view.question_acting = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub(super) fn clamp_selection(view: &mut View) {
    view.bell.selected = view.bell.selected.min(rows(view).len().saturating_sub(1));
}

pub(crate) fn draw(view: &View, cells: &mut [Cell], rows_n: usize, cols: usize) {
    let panel = &view.bell;
    if !panel.open {
        return;
    }
    if rows_n == 0 || cols == 0 {
        return;
    }
    let width = panel_width(view, cols);
    let x0 = cols - width;
    let mut lines = rows_at(view, width);
    if lines.is_empty() {
        lines.push(Row::Info("nothing here".into()));
    }
    let visible = rows_n.saturating_sub(2);
    let start = panel.selected.saturating_sub(visible.saturating_sub(1));
    for r in 0..rows_n {
        let y = r * cols;
        cells[y + x0] = Cell {
            c: '│',
            fg: view.theme.brand,
            bg: Color::Default,
            flags: 0,
        };
        for c in x0 + 1..cols {
            cells[y + c] = Cell {
                c: ' ',
                fg: Color::Default,
                bg: Color::Default,
                flags: 0,
            };
        }
        if r == 0 {
            paint(
                cells,
                cols,
                r,
                x0 + 2,
                2,
                &BELL_GLYPH.to_string(),
                view.theme.brand,
                true,
            );
            let counts = tab_counts(view);
            for (tab, span) in tab_spans(view, &counts) {
                let i = TABS.iter().position(|t| t == &tab).unwrap_or(0);
                let (fg, bold) = if view.bell.tab == tab {
                    (view.theme.brand, true)
                } else {
                    (crate::theme::dim_fg(&view.theme), false)
                };
                let room = (cols - GUTTER).saturating_sub(span.start);
                if room == 0 {
                    continue;
                }
                paint(
                    cells,
                    cols,
                    r,
                    span.start,
                    room.min(span.len()),
                    &crate::chrome::fit_ellipsis(
                        &format!(
                            "{} {}",
                            tab.label(),
                            counts.get(i).map_or("", String::as_str)
                        ),
                        room,
                    ),
                    fg,
                    bold,
                );
            }
        } else if r == rows_n - 1 {
            // The panel covers the strip toast, so a live notice reads
            // here: the hint's place, until the next key clears it (the
            // question page's rule).
            let footer = match view.notice.as_ref() {
                Some((text, _)) => text.clone(),
                None if view.bell.tab == Tab::Questions && !view.bell.marks.is_empty() => format!(
                    "{} marked · c clear marked · space mark · Esc close",
                    view.bell.marks.len()
                ),
                None => "1-6/Tab tab · j/k move · Enter open · space mark · c clear · w wide · F full · q close".to_string(),
            };
            paint(
                cells,
                cols,
                r,
                x0 + 2,
                width.saturating_sub(2 + GUTTER),
                &fit(&footer, width),
                Color::Default,
                false,
            );
        } else if let Some(row) = lines.get(start + r - 1) {
            let (label, color, bold) = row_label(view, row, text_width(width));
            paint(
                cells,
                cols,
                r,
                x0 + 2,
                width.saturating_sub(2 + GUTTER),
                &fit(&label, width),
                color,
                bold,
            );
            if start + r - 1 == panel.selected {
                let (fg, bg, flags) = crate::cursor::cursor_style(&view.theme);
                for c in (x0 + 1)..cols {
                    let cell = &mut cells[y + c];
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.flags = flags;
                }
            }
        }
    }
}

/// The columns a question's title keeps before its facts give way.
const TITLE_MIN: usize = 20;

/// `[PR 1990, studio64] ` before a question's title: its PR, and the machine
/// that asked when that is another one. When they do not fit in `room`, the
/// machine goes first, then the PR; the question page shows both.
fn row_facts(item: &crate::needs_overlay::QuestionItem, room: usize) -> String {
    let mut facts: Vec<String> = super::questions::pr_words(&item.prs).into_iter().collect();
    if let Some(host) = item.host.as_deref() {
        facts.push(super::questions::short_host(host).to_string());
    }
    while !facts.is_empty() {
        let text = format!("[{}] ", facts.join(", "));
        if unicode_width::UnicodeWidthStr::width(text.as_str()) <= room {
            return text;
        }
        facts.pop();
    }
    String::new()
}

/// The (label, color, bold) triple for one bell row `width` text columns
/// wide: the draw loop's own mapping, shared with the docked column painter.
fn row_label(view: &View, row: &Row, width: usize) -> (String, Color, bool) {
    match row {
        Row::Header(s) => (s.clone(), view.theme.brand, true),
        Row::Question(id) => {
            let (glyph, color) = if view.bell.marks.contains(id) {
                ("\u{25cf} ", view.theme.brand)
            } else {
                ("? ", Color::Default)
            };
            let item = question_item(view, id);
            let number = item
                .and_then(|q| q.number.as_deref())
                .map(|n| format!("{n} "))
                .unwrap_or_default();
            let title = question_title(view, id);
            let cols = <str as unicode_width::UnicodeWidthStr>::width;
            let taken = cols(glyph) + cols(number.as_str()) + cols(title.as_str()).min(TITLE_MIN);
            let facts = item
                .map(|item| row_facts(item, width.saturating_sub(taken)))
                .unwrap_or_default();
            (format!("{glyph}{number}{facts}{title}"), color, true)
        }
        Row::Clear(n) => (format!("Clear all {n} answered"), view.theme.brand, true),
        Row::Audit(n) => (
            format!("{n} decisions have no author"),
            view.theme.brand,
            true,
        ),
        Row::Decision(s, q) => (s.clone(), Color::Default, q.is_some()),
        Row::Persona(p) => (p.clone(), view.theme.brand, true),
        Row::Announcement(s) => (format!("\u{2022} {s}"), Color::Default, false),
        Row::Info(s) => (s.clone(), crate::theme::dim_fg(&view.theme), false),
    }
}

/// The bell rows inside a docked host column: the same rows() source and
/// row_label mapping as the full panel, scoped to the rect with the
/// selection band clamped to the column.
pub(crate) fn paint_column(
    view: &View,
    cells: &mut [Cell],
    rows_n: usize,
    cols: usize,
    host: (usize, usize, usize, usize),
) {
    let (top, left, h, w) = host;
    for r in top..(top + h).min(rows_n) {
        let base = r * cols + left;
        if let Some(span) = cells.get_mut(base..base + w) {
            span.fill(Cell::default());
        }
    }
    let x0 = left;
    let mut lines = rows_at(view, w);
    if lines.is_empty() {
        lines.push(Row::Info("nothing here".into()));
    }
    let title = format!("bell \u{b7} {}", view.bell.tab.label());
    paint(
        cells,
        cols,
        top,
        x0 + 2,
        w.saturating_sub(2),
        &title,
        view.theme.brand,
        true,
    );
    let visible = h.saturating_sub(1);
    let start = view.bell.selected.saturating_sub(visible.saturating_sub(1));
    for i in 0..visible {
        let r = top + 1 + i;
        let base = r * cols;
        let Some(row) = lines.get(start + i) else {
            break;
        };
        let (label, color, bold) = row_label(view, row, text_width(w));
        paint(
            cells,
            cols,
            r,
            x0 + 2,
            w.saturating_sub(2 + GUTTER),
            &fit(&label, w),
            color,
            bold,
        );
        if start + i == view.bell.selected {
            let (fg, bg, flags) = crate::cursor::cursor_style(&view.theme);
            for c in x0 + 1..x0 + w {
                if let Some(cell) = cells.get_mut(base + c) {
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.flags = flags;
                }
            }
        }
    }
}
/// Columns kept clear on the panel's right edge: text ends in an ellipsis
/// before it touches the border.
const GUTTER: usize = 2;

/// The text columns of a `width`-wide panel: less the left inset and the
/// right gutter.
fn text_width(width: usize) -> usize {
    width.saturating_sub(2 + GUTTER)
}

/// `text` fitted to the panel's text columns, ending in an ellipsis when it
/// overflows.
fn fit(text: &str, width: usize) -> String {
    crate::chrome::fit_ellipsis(text, text_width(width))
}

fn paint(
    cells: &mut [Cell],
    cols: usize,
    row: usize,
    start: usize,
    width: usize,
    text: &str,
    fg: Color,
    bold: bool,
) {
    let mut col = start;
    for ch in text.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        let w = unicode_width::UnicodeWidthChar::width(ch)
            .unwrap_or(0)
            .max(1);
        if col + w > start + width || col + w > cols {
            break;
        }
        cells[row * cols + col] = Cell {
            c: ch,
            fg,
            bg: Color::Default,
            flags: if bold { cell_flags::BOLD } else { 0 },
        };
        if w == 2 && col + 1 < cols {
            cells[row * cols + col + 1] = Cell {
                c: ' ',
                fg,
                bg: Color::Default,
                flags: cell_flags::WIDE_SPACER,
            };
        }
        col += w;
    }
}

pub(crate) fn ready_count(view: &View) -> usize {
    view.questions_merged()
        .as_ref()
        .map(|fold| {
            fold.items
                .iter()
                .filter(|q| q.state == "open" && q.ready && !q.settled)
                .count()
        })
        .unwrap_or(0)
}

pub(crate) fn has_unread(view: &View) -> bool {
    view.bell.unread
}

fn has_unread_in(projection: &Value) -> bool {
    let Some(items) = projection.get("announcements").and_then(Value::as_array) else {
        return false;
    };
    let seen = crate::view_store::load_bell_seen_at().unwrap_or_default();
    let seen_at = timestamp_key(&seen);
    items
        .iter()
        .any(|item| timestamp_of(item).is_some_and(|ts| seen_at.is_none_or(|seen| ts > seen)))
}

fn timestamp_of(row: &Value) -> Option<i64> {
    row.get("ts")
        .and_then(Value::as_str)
        .and_then(timestamp_key)
}

fn timestamp_key(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|date| date.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::super::tests::view_with_agents;
    use super::*;

    fn view_with_announcements(items: Vec<Value>) -> View {
        let mut v = view_with_agents(vec![]);
        v.term = (24, 100);
        v.bell.projection = Some(serde_json::json!({ "announcements": items }));
        v
    }

    fn ann(ts: &str, summary: &str, system: bool, expires: &str) -> Value {
        serde_json::json!({
            "ts": ts,
            "from": "fno/fleet-incident",
            "summary": summary,
            "body": "",
            "expires": expires,
            "system": system,
        })
    }

    #[test]
    fn long_rows_and_the_strip_end_in_an_ellipsis_before_the_right_gutter() {
        let mut v = view_with_announcements(vec![ann(
            "2026-01-01T00:00:00Z",
            &"overflowing announcement text ".repeat(8),
            false,
            "",
        )]);
        v.bell.open = true;
        v.bell.tab = Tab::Announcements;
        let (rows_n, cols) = (24usize, 100usize);
        let mut cells = vec![Cell::default(); rows_n * cols];
        draw(&v, &mut cells, rows_n, cols);
        let at = |r: usize, c: usize| cells.get(r * cols + c).map_or('?', |cell| cell.c);
        for r in 0..rows_n - 1 {
            for c in cols - GUTTER..cols {
                assert_eq!(at(r, c), ' ', "row {r} col {c} touches the edge");
            }
        }
        let row: String = (0..cols).map(|c| at(1, c)).collect();
        assert!(
            row.trim_end().ends_with('\u{2026}'),
            "row ends in an ellipsis: {row:?}"
        );
    }

    fn announcement_texts(view: &View) -> Vec<String> {
        rows(view)
            .into_iter()
            .filter_map(|r| match r {
                Row::Announcement(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tabs_dedup_and_split_rows() {
        let far = "2999-01-01T00:00:00Z";
        let v = view_with_announcements(vec![
            ann("2026-10-05T11:00:00Z", "busy for 40 minutes", true, far),
            ann("2026-10-05T12:00:00Z", "busy for 71 minutes", true, far),
            ann(
                "2026-10-05T10:00:00Z",
                "a dead story",
                true,
                "2020-01-01T00:00:00Z",
            ),
            ann("2026-10-05T09:00:00Z", "an agent notice", false, far),
        ]);
        // All: every deduped announcement, newest first. The expired row
        // and the deduped twin never render.
        let texts = announcement_texts(&v);
        assert_eq!(texts.len(), 2, "dedupe + expiry: {texts:?}");
        assert!(texts[0].contains("busy for 71"), "newest first: {texts:?}");
        assert!(
            texts.iter().all(|t| !t.contains("for 40")),
            "one row per subject"
        );
        assert!(
            texts.iter().all(|t| !t.contains("dead")),
            "expired rows hide"
        );

        // System: machine and fleet alerts only, still deduped.
        let mut system = view_with_announcements(vec![
            ann("2026-10-05T11:00:00Z", "busy for 40 minutes", true, far),
            ann("2026-10-05T12:00:00Z", "busy for 71 minutes", true, far),
            ann("2026-10-05T09:00:00Z", "an agent notice", false, far),
        ]);
        system.bell.tab = Tab::System;
        let texts = announcement_texts(&system);
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].contains("busy for 71"));

        // Announcements: the non-system rows.
        system.bell.tab = Tab::Announcements;
        let texts = announcement_texts(&system);
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].contains("an agent notice"));

        // Counts: the unread question board reads as an ellipsis, never 0.
        // The Personas slot reads the test machine's own profile dir, so
        // it asserts numeric, never a pinned value.
        let counts = tab_counts(&system);
        assert_eq!(counts[0], "2");
        assert_eq!(counts[1], "\u{2026}");
        assert_eq!(counts[2], "\u{2026}");
        assert!(counts[3].chars().all(|c| c.is_ascii_digit()), "{counts:?}");
        assert_eq!(counts[4], "1");
        assert_eq!(counts[5], "1");

        // The strip spans land where the draw paints the labels.
        let spans = tab_spans(&system, &tab_counts(&system));
        assert_eq!(spans.len(), 6);
        assert!(spans[0].1.start >= 4, "the glyph keeps its seat");
        assert_eq!(spans[0].0, Tab::All);
        assert_eq!(spans.last().map(|s| &s.0), Some(&Tab::System));

        // Keys switch panels: 1-6 jump, Tab cycles and wraps.
        let mut v = view_with_announcements(vec![]);
        keys(&mut v, b"4");
        assert_eq!(v.bell.tab, Tab::Personas);
        keys(&mut v, b"5");
        assert_eq!(v.bell.tab, Tab::Announcements);
        keys(&mut v, b"6");
        assert_eq!(v.bell.tab, Tab::System);
        keys(&mut v, b"\t");
        assert_eq!(v.bell.tab, Tab::All, "Tab wraps");
        keys(&mut v, b"2");
        assert_eq!(v.bell.tab, Tab::Questions);
        keys(&mut v, b"1");
        assert_eq!(v.bell.tab, Tab::All);
    }
    #[test]
    fn row_titles_read_the_merged_view_and_name_the_asker_before_the_id() {
        let item = |id: &str, title: &str| crate::needs_overlay::QuestionItem {
            id: id.into(),
            title: title.into(),
            state: "open".into(),
            ready: true,
            ..Default::default()
        };
        let mut v = view_with_agents(vec![]);
        v.term = (24, 100);
        v.bell.tab = Tab::Questions;
        v.questions_index = Some(crate::needs_overlay::QuestionsFold {
            items: vec![
                item("q-shared", "from the index"),
                item("q-index-only", "index only"),
            ],
            ..Default::default()
        });
        v.questions_fold = Some(crate::needs_overlay::QuestionsFold {
            items: vec![
                item("q-shared", "from the projection"),
                crate::needs_overlay::QuestionItem {
                    id: "q-silent".into(),
                    asker: Some(crate::needs_overlay::QuestionAsker {
                        handle: "daemon".into(),
                        ..Default::default()
                    }),
                    node: Some("job-7".into()),
                    state: "open".into(),
                    ..Default::default()
                },
                crate::needs_overlay::QuestionItem {
                    id: "q-node-only".into(),
                    node: Some("job-7".into()),
                    state: "open".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        // The healthy projection wins a shared id; an id only the index
        // holds still reads its title.
        assert_eq!(question_title(&v, "q-shared"), "from the projection");
        assert_eq!(question_title(&v, "q-index-only"), "index only");
        // A question with no text names its asker and node, never a bare id.
        assert_eq!(question_title(&v, "q-silent"), "from daemon on job-7");
        assert_eq!(question_title(&v, "q-node-only"), "on job-7");
        // The row names its PR and the other machine that asked, and the tab
        // says when no other machine's question arrives.
        let label = |v: &View, width| row_label(v, &Row::Question("q-shared".into()), width).0;
        assert_eq!(label(&v, 90), "? from the projection");
        if let Some(fold) = v.questions_fold.as_mut() {
            fold.board_lag = Some("Board not synced on studio64 since 2026-12-26 22:03.".into());
            for q in &mut fold.items {
                q.prs = vec![1990];
                q.host = Some("studio64.lan".into());
            }
        }
        // The title keeps its columns: the machine gives way, then the PR.
        for (width, want) in [
            (90, "? [PR 1990, studio64] from the projection"),
            (40, "? [PR 1990] from the projection"),
            (30, "? from the projection"),
        ] {
            assert_eq!(label(&v, width), want, "{width}");
        }
        // The narrowest panel still shows the machine and the time whole.
        v.bell.width = MIN_W;
        let said = |rows: Vec<Row>| {
            ["Board not synced on studio64", "since 2026-12-26 22:03."]
                .iter()
                .all(|want| rows.iter().any(|r| matches!(r, Row::Info(s) if s == want)))
        };
        let narrow = MIN_W as usize;
        assert!(said(question_rows(&v, narrow)) && said(all_rows(&v, narrow)));
        // A page docked beside the bell leaves it a narrower column than the
        // panel, and the line wraps to that column.
        v.bell.width = 48;
        assert!(!said(rows(&v)));
        v.term = (24, 80);
        v.persona = Some(crate::client::persona_overlay::open_docked_bell(
            "fno", "none",
        ));
        assert!(said(rows(&v)));
        let mut cells = vec![Cell::default(); 24 * 80];
        paint_column(&v, &mut cells, 24, 80, (1, 0, 22, painted_width(&v)));
        let text: String = cells.iter().map(|cell| cell.c).collect();
        assert!(text.contains("since 2026-12-26 22:03."), "{text}");
        // Degraded: the fresh index outvotes the stale projection.
        v.questions_degraded = true;
        assert_eq!(question_title(&v, "q-shared"), "from the index");
        // An id no leg holds keeps the honest last resort.
        assert_eq!(question_title(&v, "q-gone"), "q-gone");
    }
    #[test]
    fn questions_marks_clear_through_archive() {
        let q = |id: &str| crate::needs_overlay::QuestionItem {
            id: id.into(),
            title: id.into(),
            state: "open".into(),
            ready: true,
            ..Default::default()
        };
        let marks = |ids: &[&str]| {
            ids.iter()
                .map(|id| id.to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };

        // AC8: space marks and advances, so three spaces mark the three open
        // rows and the footer names the count.
        let mut v = view_with_agents(vec![]);
        v.term = (24, 100);
        v.bell.open = true;
        v.bell.tab = Tab::Questions;
        v.questions_fold = Some(crate::needs_overlay::QuestionsFold {
            items: vec![
                q("q-a1"),
                q("q-b2"),
                q("q-c3"),
                crate::needs_overlay::QuestionItem {
                    settled: true,
                    ..q("q-d4")
                },
            ],
            ..Default::default()
        });
        keys(&mut v, b"   ");
        assert_eq!(
            v.bell.marks,
            marks(&["q-a1", "q-b2", "q-c3"]),
            "space toggles each open row in turn"
        );
        assert_eq!(v.bell.selected, 3, "each mark advanced the cursor");
        let text = crate::vt::frame_text(&v.compose());
        assert!(
            text.contains("3 marked"),
            "the footer names the count: {text:?}"
        );
        assert!(
            text.contains("● q-a1"),
            "marked rows paint the dot: {text:?}"
        );
        assert!(
            !text.contains("? q-a1"),
            "the unmarked glyph is gone: {text:?}"
        );

        // AC9: c archives the marked ids in row order and clears the marks.
        keys(&mut v, b"c");
        assert_eq!(
            v.question_archive,
            Some(vec![
                "q-a1".to_string(),
                "q-b2".to_string(),
                "q-c3".to_string()
            ]),
            "c archives the marked ids in row order"
        );
        assert!(v.question_acting, "the archive rides the acting latch");
        assert!(v.bell.marks.is_empty(), "the marks clear");
        assert!(
            !v.question_clear_settled,
            "the clear-settled fallback did not fire beside it"
        );

        // AC10: no marks with an Answered section falls back to today's
        // clear-settled; a mark on a question that left the list is not sent.
        let mut v2 = view_with_agents(vec![]);
        v2.term = (24, 100);
        v2.bell.open = true;
        v2.bell.tab = Tab::Questions;
        v2.questions_fold = Some(crate::needs_overlay::QuestionsFold {
            items: vec![
                q("q-e5"),
                crate::needs_overlay::QuestionItem {
                    settled: true,
                    ..q("q-f6")
                },
            ],
            ..Default::default()
        });
        // A settled row never marks: the archive door would refuse it, and
        // space on it neither marks nor advances.
        v2.bell.selected = 2;
        keys(&mut v2, b" ");
        assert!(v2.bell.marks.is_empty(), "a settled row does not mark");
        assert_eq!(v2.bell.selected, 2, "no mark, no advance");
        keys(&mut v2, b"c");
        assert!(v2.question_clear_settled, "no marks: clear settled fires");
        assert_eq!(v2.question_archive, None);

        let mut v3 = view_with_agents(vec![]);
        v3.term = (24, 100);
        v3.bell.open = true;
        v3.bell.tab = Tab::Questions;
        v3.questions_fold = Some(crate::needs_overlay::QuestionsFold {
            items: vec![q("q-a1")],
            ..Default::default()
        });
        v3.bell.marks = marks(&["q-a1", "q-gone"]);
        keys(&mut v3, b"c");
        assert_eq!(
            v3.question_archive,
            Some(vec!["q-a1".to_string()]),
            "the vanished id is pruned, not sent"
        );
    }
}
