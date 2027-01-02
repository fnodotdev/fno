//! The Messages tab: three columns over the full terminal - the flat chat
//! list of agents and channels, the selected agent's chats, and the
//! selected conversation as a two-sided bubble thread. The model is the
//! `mail-threads` projection; painting runs through the sideline's TLine
//! path; keys and mouse mirror org_board. The strip row
//! (`Agents  Messages`) is the sideline's, not this module's.

pub(crate) mod asks_topics;
mod exchanges;
mod side_thread;
mod you_thread;
use super::*;
use crate::messages_model::MessagesSnapshot;
use crate::text_style::{TLine, TSeg, TextStyle};
use crate::view_store::SidelineView;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_MESSAGES_GEN: AtomicU64 = AtomicU64::new(0);

fn seg(text: impl Into<String>, role: TextStyle) -> TSeg {
    TSeg {
        text: text.into(),
        role,
    }
}

/// Push one spacer line unless the paint already ends in one (item 12:
/// blanks never stack).
/// One tab cell of a strip: the label padded one space each side, so the
/// active cell paints as a full inverted block (the active mux tab's look).
/// Inactive cells keep the same width, so the click spans never move.
fn tab_seg(label: &str, active: bool, focused: bool) -> TSeg {
    let role = if active {
        TextStyle::Tab
    } else if focused {
        TextStyle::Item
    } else {
        TextStyle::Meta
    };
    seg(format!(" {label} "), role)
}

/// One list row of column 1.
fn tree_row_line(row: &TreeRow) -> TLine {
    match row {
        TreeRow::Asks { pending } => TLine::of(&[
            seg(
                if *pending > 0 {
                    format!("{pending}")
                } else {
                    String::new()
                },
                TextStyle::ERROR,
            ),
            seg(" ", TextStyle::Meta),
            seg("You", TextStyle::Item),
        ]),
        TreeRow::Channel(scope) => TLine::of(&[seg(
            format!("fleet:{}", channel_label(scope)),
            TextStyle::Badge,
        )]),
        TreeRow::Agent { name, live, .. } => TLine::of(&[
            seg("  ", TextStyle::Meta),
            seg(
                name.clone(),
                if *live {
                    TextStyle::Item
                } else {
                    TextStyle::Meta
                },
            ),
        ]),
    }
}

/// The cell span each strip tab owns, from the labels in paint order and
/// the separator width between them. The click map reads the same spans.
fn tab_spans(start: usize, labels: &[&str], sep: usize) -> Vec<std::ops::Range<usize>> {
    let mut at = start;
    labels
        .iter()
        .map(|l| {
            let span = at..at + l.chars().count() + 2;
            at = span.end + sep;
            span
        })
        .collect()
}

/// The band pair for a column's cursor row: the terminal's own pair,
/// swapped, when the column holds focus; a dim swap (gray ground) when
/// focus is elsewhere, so the selection stays visible but reads secondary.
fn column_band(focused: bool, theme: &crate::theme::Theme) -> (Color, Color, u8) {
    use crate::proto::cell_flags::INVERSE;
    if focused {
        (Color::Default, Color::Default, INVERSE)
    } else {
        (crate::theme::dim_fg(theme), Color::Default, INVERSE)
    }
}

/// A message body as left-aligned lines inside one box: each stored line
/// wraps on its own, indented under the sender label. A raw `\n` in a
/// painted cell moved the terminal cursor and overwrote the next row, so
/// no output line ever carries one. The harness's `<pasted_content>` wrapper
/// lines are transport, not words the user typed, so they never paint.
fn body_lines(text: &str, w: usize, role: TextStyle) -> Vec<TLine> {
    let inner = w.saturating_sub(BODY_INDENT.len()).max(1);
    let mut out = Vec::new();
    for para in text
        .replace("\r\n", "\n")
        .replace('\t', "    ")
        .split(['\n', '\r'])
    {
        let tag = para.trim();
        if (tag.starts_with("<pasted_content") || tag.starts_with("</pasted_content"))
            && tag.ends_with('>')
        {
            continue;
        }
        for mut line in TLine::of(&inline_spans(para, role, TextStyle::Meta)).wrap(inner) {
            line.text.insert_str(0, BODY_INDENT);
            line.roles.splice(0..0, [role; BODY_INDENT.len()]);
            out.push(line);
        }
    }
    out
}

/// Inline spans for one stored line: plain runs keep the body's `role`,
/// `**bold**` paints `Title` (the terminal's bold fg) and `` `code` ``
/// paints `code_role`, with the markers dropped before wrap so widths
/// measure the painted text. An unterminated marker stays literal,
/// so prose with a stray `*` or backtick never mangles.
fn inline_spans(para: &str, role: TextStyle, code_role: TextStyle) -> Vec<TSeg> {
    fn flush(out: &mut Vec<TSeg>, run: &mut String, r: TextStyle) {
        if !run.is_empty() {
            out.push(TSeg {
                text: std::mem::take(run),
                role: r,
            });
        }
    }
    let mut out: Vec<TSeg> = Vec::new();
    let mut run = String::new();
    let chars: Vec<char> = para.chars().collect();
    let mut i = 0usize;
    while let Some(&here) = chars.get(i) {
        let bold_open = here == '*' && chars.get(i + 1) == Some(&'*');
        let bold_close = if bold_open {
            (i + 2..chars.len())
                .find(|&j| chars.get(j) == Some(&'*') && chars.get(j + 1) == Some(&'*'))
        } else {
            None
        };
        if let Some(close) = bold_close {
            flush(&mut out, &mut run, role);
            // A backtick inside bold is nesting markdown, not literal
            // content: drop it and paint the inner text bold.
            let bold: String = chars
                .get(i + 2..close)
                .unwrap_or_default()
                .iter()
                .filter(|&&c| c != '`')
                .collect();
            out.push(TSeg {
                text: bold,
                role: TextStyle::Title,
            });
            i = close + 2;
            continue;
        }
        if here == '`' {
            if let Some(close) = (i + 1..chars.len()).find(|&j| chars.get(j) == Some(&'`')) {
                flush(&mut out, &mut run, role);
                let code: String = chars.get(i + 1..close).unwrap_or_default().iter().collect();
                out.push(TSeg {
                    text: code,
                    role: code_role,
                });
                i = close + 1;
                continue;
            }
        }
        run.push(here);
        i += 1;
    }
    flush(&mut out, &mut run, role);
    out
}

/// A chat list preview: the message's first body line with its inline styles
/// and without its markdown marks, whitespace collapsed, cut to twelve words.
/// The summary is the fallback. Code paints `Badge`: the plain run is already
/// `Meta`, the pane's code role, so code would not stand out.
fn chat_preview(row: &Value) -> Vec<TSeg> {
    let body = text_of(row, "body");
    let text = if body.trim().is_empty() {
        text_of(row, "summary")
    } else {
        body.trim().lines().next().unwrap_or_default()
    };
    let mut out: Vec<TSeg> = Vec::new();
    let mut words = 0;
    let mut in_word = false;
    // The role of the whitespace seen since the last word, if any.
    let mut space: Option<TextStyle> = None;
    for span in inline_spans(text, TextStyle::Meta, TextStyle::Badge) {
        for c in span.text.chars() {
            if c.is_whitespace() {
                if in_word {
                    space = Some(span.role);
                    in_word = false;
                }
                continue;
            }
            if !in_word {
                if words == 12 {
                    return out;
                }
                words += 1;
                in_word = true;
            }
            let gap = space.take().map(|role| (' ', role));
            for (ch, role) in gap.into_iter().chain([(c, span.role)]) {
                match out.last_mut() {
                    Some(prev) if prev.role == role => prev.text.push(ch),
                    _ => out.push(seg(ch, role)),
                }
            }
        }
    }
    out
}

const BODY_INDENT: &str = "  ";

/// The width a right-side bubble wraps to, so it reads as its own column.
fn bubble_w(w: usize) -> usize {
    ((w * 7) / 10).max(12).min(w).max(1)
}

/// The time under a burst's last message, on that message's side.
fn time_line(ts_time: String, right: bool, w: usize) -> TLine {
    let mut line = TLine::meta(ts_time);
    if right {
        flush_right(std::slice::from_mut(&mut line), w);
    }
    line
}

/// The reader's own side: each line, trimmed, ends at the pane's right
/// edge.
fn flush_right(block: &mut [TLine], w: usize) {
    for line in block {
        let start = line.text.len() - line.text.trim_start().len();
        // A blank body line trims to nothing; its end never precedes start.
        let end = line.text.trim_end().len().max(start);
        let (lead, kept) = (
            line.text[..start].chars().count(),
            line.text[start..end].chars().count(),
        );
        line.text = line.text[start..end].to_string();
        line.roles = line.roles.iter().skip(lead).take(kept).copied().collect();
        let used: usize = line.text.chars().map(crate::text_style::char_w).sum();
        let pad = w.saturating_sub(used);
        line.text.insert_str(0, &" ".repeat(pad));
        line.roles
            .splice(0..0, std::iter::repeat_n(TextStyle::Item, pad));
    }
}

/// True for a participant name that is only a session id: a UUID or its
/// 8-hex handle, never a registry name.
fn is_raw_id(name: &str) -> bool {
    let head: String = name.chars().take(8).collect();
    head.len() == 8
        && head.chars().all(|c| c.is_ascii_hexdigit())
        && name.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The column-1 label for a participant: the registry name, else the
/// harness plus the 8-char handle for an unnamed session. `None` hides the
/// row: the `unknown` placeholder and the operator's own `user` voice,
/// which the You row already holds.
fn agent_label(p: &Value) -> Option<String> {
    let name = text_of(p, "name");
    let name = if name.is_empty() {
        text_of(p, "key")
    } else {
        name
    };
    if name.is_empty() || matches!(name, "unknown" | "user") {
        return None;
    }
    if !is_raw_id(name) {
        return Some(name.to_string());
    }
    let handle: String = name.chars().take(8).collect();
    match text_of(p, "harness") {
        "" => Some(handle),
        harness => Some(format!("{harness} {handle}")),
    }
}

fn push_blank(lines: &mut Vec<TLine>, owners: &mut Vec<Option<usize>>) {
    if lines.last().is_some_and(|l| l.text.is_empty()) {
        return;
    }
    lines.push(TLine::meta(""));
    owners.push(None);
}

/// Close a burst: its last message's HH:MM, on that message's side, at
/// the body's right edge (`w` less the two-column margin).
fn push_time(
    lines: &mut Vec<TLine>,
    owners: &mut Vec<Option<usize>>,
    ts: &str,
    right: bool,
    w: usize,
) {
    let time = MessagesBoard::ts_time(ts);
    if !time.is_empty() {
        lines.push(time_line(time, right, w.saturating_sub(2).max(1)));
        owners.push(None);
    }
}

/// A JSON bool the reader trusts; the projection carries real booleans.
fn bool_of(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The channel row's display word: the retired `leads` scope reads as
/// `leads` (item 5: no lead anymore), everything else as itself, never
/// with a `#`.
fn channel_label(scope: &str) -> String {
    if scope == "leads" {
        "leads".to_string()
    } else {
        scope.to_string()
    }
}

/// The display label for a sender or system arm: the retired `lead-settle`
/// stamp reads `lead-settle` (item 5). A display rename only - the mail
/// identity, and every stored row, still say `fno/lead-settle`.
fn display_label(name: &str) -> String {
    name.replace("fno/lead-settle", "lead-settle")
}

/// What the background poll sends back to the input loop.
pub(crate) enum MessagesMsg {
    /// The stat poll found the store unchanged: no read ran.
    Unchanged,
    /// One thread's every row landed (or failed) for `chat_id`.
    Thread {
        chat_id: String,
        rows: Result<Vec<Value>, crate::messages_model::ReadError>,
    },
    /// A read landed (or failed) at this store fingerprint.
    Landed {
        fp: Option<(
            crate::messages_model::Fingerprint,
            crate::messages_model::Fingerprint,
        )>,
        mail: Result<std::sync::Arc<Value>, String>,
    },
}

pub(crate) type MessagesTx = tokio::sync::mpsc::UnboundedSender<(u64, MessagesMsg)>;

/// Which column owns the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Col {
    Tree,
    Chats,
    Thread,
}

impl Col {
    /// Tab's column step.
    fn next(self) -> Self {
        match self {
            Col::Tree => Col::Chats,
            Col::Chats => Col::Thread,
            Col::Thread => Col::Tree,
        }
    }
    /// Esc's step back (item 8): Thread -> Chats -> Tree -> close.
    fn prev(self) -> Self {
        match self {
            Col::Tree => Col::Thread,
            Col::Chats => Col::Tree,
            Col::Thread => Col::Chats,
        }
    }
}

/// Column 2's tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChatTab {
    Chats,
    System,
    Archive,
}

/// Column 1's tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ListTab {
    Agents,
    Archive,
}

/// Column 1's filter row (item 5): the agent list, or the broadcast
/// groups. The groups read as filters only from here, never as unlabeled
/// rows among the agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ListFilter {
    All,
    Broadcasts,
}

/// Column 1's sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SortMode {
    Last,
    Alpha,
}

pub(crate) struct MessagesBoard {
    pub(crate) snapshot: MessagesSnapshot,
    pub(crate) col: Col,
    pub(crate) cursors: [usize; 3],
    pub(crate) sel_agent: Option<String>,
    pub(crate) sel_thread: Option<String>,
    /// The asks view's mode (the flat list, the topic list, or one topic's
    /// asks); meaningful only while `sel_thread == Some("asks")`.
    pub(crate) asks_view: AsksView,
    pub(crate) col2: ChatTab,
    pub(crate) list_tab: ListTab,
    pub(crate) filter: ListFilter,
    pub(crate) sort_mode: SortMode,
    pub(crate) pending_message_id: Option<String>,
    /// A clicked `@handle` awaiting the gather: resolves to the participant
    /// whose name (or key) matches, then selects it in column 1.
    pub(crate) pending_handle: Option<String>,
    selected_message_id: Option<String>,
    pub(crate) detail: Option<super::messages_detail::SessionDetail>,
    pub(super) reply: Option<super::messages_reply::ReplyState>,
    /// The top-level message whose replies the side pane shows.
    side: Option<String>,
    pub(crate) gen: u64,
    pub(crate) inflight: bool,
    /// The `?` footer grid over the bottom rows.
    pub(crate) keys_footer: bool,
    /// The store fingerprint at the last kick: a changed fingerprint is the
    /// only reason to re-read (item 1).
    pub(crate) last_fingerprint: Option<crate::messages_model::Fingerprint>,
    /// The selected thread's every row, spliced over the bounded list read
    /// and kept across later bounded landings while the thread stays
    /// selected. An empty entry marks a failed fetch, so it never loops.
    full_rows: Option<(String, Vec<Value>)>,
    /// The thread whose full read is in flight.
    full_inflight: Option<String>,
    /// A deep link missed the bounded window: the next read is unbounded.
    unbounded_next: bool,
    /// The floor the list reads from once the user scrolled past its end;
    /// `None` is the door's own 7-day window. Every later read keeps it.
    since: Option<u64>,
    /// Scrolling past the end asked for the wider read, until it lands.
    widening: bool,
    unbounded_tried: bool,
    /// The transcript term of the fingerprint at the last good read. A
    /// change here alone re-reads at most once a minute.
    pub(crate) last_transcripts: Option<crate::messages_model::Fingerprint>,
    /// When the last read landed, good or failed.
    pub(crate) last_read: Option<Instant>,
    /// Failed reads in a row: the backoff's exponent. A good read clears it.
    pub(crate) fails: u32,
    /// The stat poll's own gate: the fingerprint walk runs at most every 5s.
    pub(crate) last_poll: Option<Instant>,
    esc: Vec<u8>,
    /// Rows derived from the projection, built once per snapshot version
    /// and per key. Paint reads them; it never rebuilds the list.
    derived: RefCell<Derived>,
    /// The read marks, loaded once per open and kept in step with each
    /// save, so no paint reads the marks file.
    marks: RefCell<Option<Rc<BTreeMap<String, String>>>>,
    /// (v127) The exchange picker overlay; `Some` owns the keyboard.
    pub(crate) picker: Option<exchanges::ExchangePicker>,
    /// (v127) The picker's jump in flight: `(session id, pane, ts_ms)`.
    /// The `AnchorJumped` reply resolves it; a reply naming another pane is
    /// dropped.
    pub(crate) pending_jump: Option<(String, u64, u64)>,
    /// The You items whose worker-mail band is open, by turn id.
    pub(crate) you_open: HashSet<String>,
    /// The You thread last opened and the read mark it held before the
    /// open: the since-you-left card counts what is newer.
    pub(crate) you_seen: Option<(String, String)>,
}

/// The memo behind [`MessagesBoard::tree_rows`] and
/// [`MessagesBoard::chat_rows`]. Cleared whenever the snapshot version moves.
#[derive(Default)]
struct Derived {
    version: u64,
    /// Participant key to its first index in the projection's array.
    part_idx: Option<Rc<HashMap<String, usize>>>,
    /// Agent key to the indices of the threads it takes part in, in order.
    agent_threads: Option<Rc<HashMap<String, Vec<usize>>>>,
    tree: HashMap<(ListFilter, ListTab, SortMode), Rc<Vec<TreeRow>>>,
    chats: HashMap<(String, ChatTab), Rc<Vec<ChatRow>>>,
}

impl MessagesBoard {
    pub(crate) fn new(gen: u64) -> Self {
        Self {
            // The cached last read paints at once; the one baseline read
            // refreshes behind it (stale-while-revalidate, item 1).
            snapshot: crate::messages_model::MessagesSnapshot::with_cache(),
            col: Col::Tree,
            cursors: [0; 3],
            sel_agent: None,
            sel_thread: None,
            asks_view: AsksView::Flat,
            col2: ChatTab::Chats,
            list_tab: ListTab::Agents,
            filter: ListFilter::All,
            sort_mode: SortMode::Last,
            pending_message_id: None,
            pending_handle: None,
            selected_message_id: None,
            detail: None,
            reply: None,
            side: None,
            gen,
            inflight: false,
            keys_footer: false,
            last_fingerprint: None,
            full_rows: None,
            full_inflight: None,
            unbounded_next: false,
            since: None,
            widening: false,
            unbounded_tried: false,
            last_transcripts: None,
            last_read: None,
            fails: 0,
            last_poll: None,
            esc: Vec::new(),
            derived: RefCell::new(Derived::default()),
            marks: RefCell::new(None),
            picker: None,
            pending_jump: None,
            you_open: HashSet::new(),
            you_seen: None,
        }
    }

    /// The active column's cursor, as an index into that column's rows.
    fn cur(&self) -> usize {
        self.cursors[self.col as usize]
    }
    fn set_cur(&mut self, v: usize) {
        self.cursors[self.col as usize] = v;
    }
    /// The chats the window left unread, and the floor the next widening
    /// step reads from, as the door's `older` block names them.
    fn older(&self) -> Option<(u64, u64, u64)> {
        #[derive(serde::Deserialize)]
        struct Older {
            chats: u64,
            since: u64,
            next_since: Option<u64>,
        }
        let older =
            <Older as serde::Deserialize>::deserialize(&self.projection()?["older"]).ok()?;
        Some((
            Some(older.chats).filter(|n| *n > 0)?,
            older.since,
            older.next_since?,
        ))
    }

    /// A widening read is in flight: the older line's spinner needs frames.
    pub(crate) fn widening_now(&self) -> bool {
        self.widening
    }

    fn step(&mut self, down: bool, len: usize) {
        if len == 0 {
            self.set_cur(0);
            return;
        }
        self.set_cur(if down {
            (self.cur() + 1).min(len - 1)
        } else {
            self.cur().saturating_sub(1)
        });
    }
}

/// Column 1's rows, derived fresh per paint from the projection: a flat
/// chat list, no tree.
#[derive(Debug)]
pub(crate) enum TreeRow {
    /// The pinned `Your asks` row: every session's typed asks flattened,
    /// pending first. Column 3 paints the list; Enter opens it.
    Asks { pending: usize },
    /// A broadcast group row (Broadcasts filter), by its scope.
    Channel(String),
    /// One mail participant, live or ended, by name (never a raw session
    /// id: the projection resolves the name from the id).
    Agent {
        key: String,
        name: String,
        live: bool,
    },
}

/// The asks view's mode: the flat list, the topic list, or one topic's
/// asks. Flat is the default.
#[derive(Debug, Default, PartialEq, Clone)]
pub(crate) enum AsksView {
    #[default]
    Flat,
    /// The topic list: one row per topic spanning two or more asks.
    Topics,
    /// One topic's asks, painted with the flat list's block idiom.
    Topic(String),
}

/// Column 2's rows for the selected agent, per its active tab.
#[derive(Debug)]
pub(crate) enum ChatRow {
    /// A system-sender entry: the arm's canonical name, opening the
    /// aggregate System view.
    SystemEntry { arm: String },
    /// A chat conversation: who, the last summary, unread.
    Thread {
        chat_id: String,
        partner: String,
        partner_key: String,
        last: Vec<TSeg>,
        unread: bool,
        /// A message this agent sent is parked or failed: it waits on the sender.
        stuck: bool,
        ts: String,
    },
    /// The Me row: the user's own thread with the selected agent, read from
    /// the session transcript's typed turns. It heads the Chats tab.
    YouThread {
        session_id: String,
        name: String,
        last_ts: String,
        unread: bool,
    },
}

fn text_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A row is the clicked message when its hash id or its short `fmail-<N>`
/// number is the id the click carried.
fn names_message(row: &Value, id: &str) -> bool {
    text_of(row, "id") == id || text_of(row, "number") == id
}

impl MessagesBoard {
    fn projection(&self) -> Option<&Value> {
        self.snapshot.projection.as_deref()
    }

    /// The memo, reset when the snapshot moved since it was filled.
    fn derived(&self) -> std::cell::RefMut<'_, Derived> {
        let mut d = self.derived.borrow_mut();
        if d.version != self.snapshot.version {
            *d = Derived {
                version: self.snapshot.version,
                ..Derived::default()
            };
        }
        d
    }

    fn participants(&self) -> &[Value] {
        self.projection()
            .and_then(|p| p.get("participants"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The first participant row with `key`, through the key index.
    fn participant(&self, key: &str) -> Option<&Value> {
        let idx = {
            let mut d = self.derived();
            d.part_idx
                .get_or_insert_with(|| {
                    let mut map = HashMap::new();
                    for (i, p) in self.participants().iter().enumerate() {
                        map.entry(text_of(p, "key").to_string()).or_insert(i);
                    }
                    Rc::new(map)
                })
                .clone()
        };
        idx.get(key).and_then(|i| self.participants().get(*i))
    }

    fn threads(&self) -> &[Value] {
        self.projection()
            .and_then(|p| p.get("threads"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The indices of the threads `agent` takes part in, in thread order.
    fn agent_threads(&self, agent: &str) -> Vec<usize> {
        let idx = {
            let mut d = self.derived();
            d.agent_threads
                .get_or_insert_with(|| {
                    let mut map: HashMap<String, Vec<usize>> = HashMap::new();
                    for (i, t) in self.threads().iter().enumerate() {
                        let parts = t.get("participants").and_then(Value::as_array);
                        for s in parts.into_iter().flatten().filter_map(Value::as_str) {
                            let list = map.entry(s.to_string()).or_default();
                            if list.last() != Some(&i) {
                                list.push(i);
                            }
                        }
                    }
                    Rc::new(map)
                })
                .clone()
        };
        idx.get(agent).cloned().unwrap_or_default()
    }

    /// The read marks, loaded on first use.
    fn read_marks(&self) -> Rc<BTreeMap<String, String>> {
        self.marks
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(crate::view_store::load_messages_read_marks()))
            .clone()
    }

    /// Save one read mark and keep the in-memory marks in step.
    fn mark_read(&self, chat_id: &str, ts: &str) {
        crate::view_store::save_messages_read_mark(chat_id, ts);
        let mut marks = (*self.read_marks()).clone();
        marks.insert(chat_id.to_string(), ts.to_string());
        *self.marks.borrow_mut() = Some(Rc::new(marks));
        self.derived().chats.clear();
    }

    /// True when an ended participant was reaped into a scope's Archive
    /// (the R3 landing): an `archive_scope` on the projection row.
    fn reaped(&self, p: &Value) -> bool {
        !bool_of(p, "live") && !text_of(p, "archive_scope").is_empty()
    }

    /// Column 1's agent rows: every non-system participant, the active tab
    /// filtering, the active sort ordering. Live agents first in either
    /// mode; reaped agents sort below live in either mode. The Agents tab
    /// lists everyone (reaped last, dimmed); the Archive tab lists reaped
    /// only.
    fn agent_rows(&self) -> Vec<&Value> {
        let mut agents: Vec<&Value> = self
            .projection()
            .and_then(|p| p.get("participants"))
            .and_then(Value::as_array)
            .map(|ps| {
                ps.iter()
                    .filter(|p| !bool_of(p, "system"))
                    .filter(|p| match self.list_tab {
                        ListTab::Agents => true,
                        ListTab::Archive => self.reaped(p),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let reaped_key = |p: &Value| self.reaped(p);
        match self.sort_mode {
            SortMode::Last => agents.sort_by(|a, b| {
                reaped_key(a)
                    .cmp(&reaped_key(b))
                    .then(text_of(b, "last_ts").cmp(text_of(a, "last_ts")))
                    .then(text_of(a, "name").cmp(text_of(b, "name")))
            }),
            SortMode::Alpha => agents.sort_by(|a, b| {
                reaped_key(a)
                    .cmp(&reaped_key(b))
                    .then(text_of(a, "name").cmp(text_of(b, "name")))
                    .then(text_of(a, "key").cmp(text_of(b, "key")))
            }),
        }
        agents
    }

    /// Column 1's rows, per the active filter (item 5): the Broadcasts
    /// filter lists the broadcast groups alone; the All filter lists the
    /// agents alone, per the active tab and sort. The groups never sit
    /// unlabeled among the agents again.
    pub(crate) fn tree_rows(&self) -> Rc<Vec<TreeRow>> {
        let key = (self.filter, self.list_tab, self.sort_mode);
        if let Some(rows) = self.derived().tree.get(&key) {
            return rows.clone();
        }
        let rows = Rc::new(self.build_tree_rows());
        self.derived().tree.insert(key, rows.clone());
        rows
    }

    fn build_tree_rows(&self) -> Vec<TreeRow> {
        let mut rows: Vec<TreeRow> = Vec::new();
        if self.filter == ListFilter::Broadcasts {
            if let Some(chans) = self
                .projection()
                .and_then(|p| p.get("channels"))
                .and_then(Value::as_array)
            {
                let mut scopes: Vec<&str> = chans
                    .iter()
                    .filter_map(|c| c.get("scope").and_then(Value::as_str))
                    .collect();
                scopes.sort_unstable();
                scopes.dedup();
                for scope in scopes {
                    rows.push(TreeRow::Channel(scope.to_string()));
                }
            }
            return rows;
        }
        // The pinned `Your asks` row heads the All filter's agent list:
        // every session's typed asks flattened, pending first. It shows on
        // the Agents tab where the user reads their own threads.
        if self.list_tab == ListTab::Agents {
            let pending = self
                .projection()
                .and_then(|p| p.get("you"))
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .flat_map(|r| r.get("items").and_then(Value::as_array).into_iter())
                        .flatten()
                        .filter(|i| text_of(i, "state") == "pending")
                        .count()
                })
                .unwrap_or(0);
            rows.push(TreeRow::Asks { pending });
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for p in self.agent_rows() {
            if !seen.insert(text_of(p, "key")) {
                continue;
            }
            let Some(name) = agent_label(p) else {
                continue;
            };
            rows.push(TreeRow::Agent {
                key: text_of(p, "key").to_string(),
                name,
                live: bool_of(p, "live"),
            });
        }
        // A session the user typed into but no mail ever named still gets a
        // row, so its Me thread stays one step down from an agent.
        if self.list_tab == ListTab::Agents {
            // One pass over the rows: the ids and names a You thread can
            // match (the same terms `you_rows_for` reads), so a held check
            // never rescans every participant per row.
            let mut ids: HashSet<String> = HashSet::new();
            let mut names: HashSet<String> = HashSet::new();
            for r in rows.iter() {
                let TreeRow::Agent { key, .. } = r else {
                    continue;
                };
                let p = self.participant(key);
                ids.extend(
                    [
                        Some(key.as_str()),
                        p.map(|p| text_of(p, "session_id")),
                        p.map(|p| text_of(p, "fno_id")),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                );
                if let Some(name) = p.map(|p| text_of(p, "name")).filter(|n| !n.is_empty()) {
                    names.insert(name.to_string());
                }
            }
            for t in self.you_threads() {
                let sid = text_of(t, "session_id");
                let held = ids.contains(sid) || names.contains(text_of(t, "name"));
                if !held && !sid.is_empty() {
                    let name = match text_of(t, "name") {
                        "" => sid.chars().take(8).collect(),
                        name => name.to_string(),
                    };
                    rows.push(TreeRow::Agent {
                        key: sid.to_string(),
                        name,
                        live: true,
                    });
                }
            }
        }
        rows
    }

    fn you_threads(&self) -> Vec<&Value> {
        self.projection()
            .and_then(|p| p.get("you"))
            .and_then(Value::as_array)
            .map(|rows| rows.iter().collect())
            .unwrap_or_default()
    }

    /// The user's own threads with one agent: the You rows whose session is
    /// the agent's (its key, session id or fno id), or whose name is its name.
    fn you_rows_for(&self, agent: &str) -> Vec<&Value> {
        let p = self.participant(agent);
        let ids: Vec<&str> = [
            Some(agent),
            p.map(|p| text_of(p, "session_id")),
            p.map(|p| text_of(p, "fno_id")),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
        let name = p.map(|p| text_of(p, "name")).unwrap_or("");
        self.you_threads()
            .into_iter()
            .filter(|t| {
                ids.contains(&text_of(t, "session_id"))
                    || (!name.is_empty() && text_of(t, "name") == name)
            })
            .collect()
    }

    /// The selected agent's rows for the active tab.
    pub(crate) fn active_chat_rows(&self) -> Rc<Vec<ChatRow>> {
        self.sel_agent
            .as_deref()
            .map(|a| self.chat_rows(a))
            .unwrap_or_default()
    }

    /// Column 2's rows for `agent`, per the active tab: the Chats tab lists
    /// the user's own thread with the agent first (Me), then the pair
    /// threads where neither party is reaped; the System tab one entry per
    /// system arm; the Archive tab the threads where either party is reaped.
    pub(crate) fn chat_rows(&self, agent: &str) -> Rc<Vec<ChatRow>> {
        let key = (agent.to_string(), self.col2);
        if let Some(rows) = self.derived().chats.get(&key) {
            return rows.clone();
        }
        let rows = Rc::new(self.build_chat_rows(agent));
        self.derived().chats.insert(key, rows.clone());
        rows
    }

    fn build_chat_rows(&self, agent: &str) -> Vec<ChatRow> {
        let proj = self.projection();
        match self.col2 {
            ChatTab::System => {
                let mut arms: Vec<String> = proj
                    .and_then(|p| p.get("system"))
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(agent))
                    .and_then(Value::as_array)
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|r| r.get("from").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                arms.sort();
                arms.dedup();
                return arms
                    .into_iter()
                    .map(|arm| ChatRow::SystemEntry { arm })
                    .collect();
            }
            _ => {}
        }
        let mut rows: Vec<ChatRow> = Vec::new();
        let marks = self.read_marks();
        if self.col2 == ChatTab::Chats {
            let mut mine = self.you_rows_for(agent);
            mine.sort_by(|a, b| text_of(b, "last_ts").cmp(text_of(a, "last_ts")));
            for t in mine {
                let sid = text_of(t, "session_id");
                let last_ts = text_of(t, "last_ts");
                rows.push(ChatRow::YouThread {
                    session_id: sid.to_string(),
                    name: "Me".to_string(),
                    last_ts: last_ts.to_string(),
                    unread: marks.get(&format!("you:{sid}")).map(String::as_str) < Some(last_ts),
                });
            }
        }
        {
            let threads = self.threads();
            for t in self
                .agent_threads(agent)
                .into_iter()
                .filter_map(|i| threads.get(i))
            {
                let parts = t.get("participants").and_then(Value::as_array);
                let other = parts
                    .map(|ps| {
                        ps.iter()
                            .filter_map(Value::as_str)
                            .find(|s| *s != agent)
                            .unwrap_or(agent)
                    })
                    .unwrap_or(agent);
                let other_row = self.participant(other);
                if other_row.is_some_and(|p| bool_of(p, "system")) {
                    continue;
                }
                // Either side reaped archives the chat, so both participants
                // list it on the same tab.
                let archived = [agent, other]
                    .into_iter()
                    .any(|k| self.participant(k).is_some_and(|p| self.reaped(p)));
                if archived != (self.col2 == ChatTab::Archive) {
                    continue;
                }
                let other_name = self.participant_name(other);
                let chat_id = text_of(t, "chat_id");
                let rows_of = t.get("rows").and_then(Value::as_array);
                let last_row = rows_of.and_then(|rs| rs.last());
                let last = last_row.map(chat_preview).unwrap_or_default();
                let ts = last_row.map(|r| text_of(r, "ts")).unwrap_or("");
                let unread =
                    !chat_id.is_empty() && marks.get(chat_id).map(String::as_str) < Some(ts);
                // Any message this agent sent that is still parked or failed
                // waits on the sender, wherever it sits in the chat.
                let stuck = rows_of.is_some_and(|rs| {
                    rs.iter().any(|r| {
                        text_of(r, "from_key") == agent
                            && matches!(text_of(r, "state"), "parked" | "failed")
                    })
                });
                rows.push(ChatRow::Thread {
                    chat_id: chat_id.to_string(),
                    partner: other_name,
                    partner_key: other.to_string(),
                    last,
                    unread,
                    stuck,
                    ts: ts.to_string(),
                });
            }
        }
        rows
    }

    /// The display name for a participant key, falling back to the raw key.
    pub(super) fn participant_name(&self, key: &str) -> String {
        self.participant(key)
            .and_then(agent_label)
            .unwrap_or_else(|| key.to_string())
    }

    /// The thread content the third column shows: rows behind the current
    /// selection - a stored pair thread, a `# channel`, or the System
    /// exchange.
    pub(super) fn conversation_rows(&self) -> Vec<&Value> {
        let rows = self.all_conversation_rows();
        let roots = side_thread::roots(&rows);
        rows.into_iter()
            .zip(roots)
            .filter_map(|(row, root)| root.is_none().then_some(row))
            .collect()
    }

    /// The selection's rows with replies still in: the main column drops
    /// them and the side pane groups them under their parent.
    pub(super) fn all_conversation_rows(&self) -> Vec<&Value> {
        let Some(sel) = self.sel_thread.as_deref() else {
            return Vec::new();
        };
        let Some(proj) = self.projection() else {
            return Vec::new();
        };
        if let Some(scope) = sel.strip_prefix("channel:") {
            return proj
                .get("channels")
                .and_then(Value::as_array)
                .and_then(|cs| cs.iter().find(|c| text_of(c, "scope") == scope))
                .and_then(|c| c.get("rows"))
                .and_then(Value::as_array)
                .map(|rs| rs.iter().collect())
                .unwrap_or_default();
        }
        if let Some(arm) = sel.strip_prefix("system:") {
            // Per-arm filter (item 6): only the selected arm's own rows, to
            // the selected agent when one is. Every arm listing showed one
            // aggregate thread before.
            let mut rows: Vec<&Value> = Vec::new();
            if let Some(m) = proj.get("system").and_then(Value::as_object) {
                match self.sel_agent.as_deref() {
                    Some(agent) => {
                        if let Some(rs) = m.get(agent).and_then(Value::as_array) {
                            rows.extend(rs.iter().filter(|r| text_of(r, "from") == arm));
                        }
                    }
                    None => {
                        for rs in m.values().filter_map(Value::as_array) {
                            rows.extend(rs.iter().filter(|r| text_of(r, "from") == arm));
                        }
                    }
                }
            }
            return rows;
        }
        let bounded = proj
            .get("threads")
            .and_then(Value::as_array)
            .and_then(|ts| ts.iter().find(|t| text_of(t, "chat_id") == sel))
            .and_then(|t| t.get("rows"))
            .and_then(Value::as_array);
        match &self.full_rows {
            Some((id, rows)) if id == sel && bounded.is_none_or(|b| rows.len() >= b.len()) => {
                rows.iter().collect()
            }
            _ => bounded.map(|rs| rs.iter().collect()).unwrap_or_default(),
        }
    }

    /// The three columns' lines.
    pub(crate) fn columns(
        &self,
        w: usize,
        split: (usize, usize),
    ) -> (Vec<TLine>, Vec<TLine>, Vec<TLine>) {
        let (tree_w, part_w) = split;
        let tree = self.tree_column(tree_w);
        let chats = self.chats_column(part_w);
        let thread_w = w.saturating_sub(tree_w + part_w);
        let content = self
            .thread_lines(thread_w.saturating_sub(self.side_w(thread_w)))
            .0;
        (tree, chats, content)
    }

    /// Column 1: the filter row (item 5), the All filter's tab strip, then
    /// the active list. Band rides the cursor row; `a`/`b` switch the
    /// filter, `s` toggles the sort shown in the strip.
    fn tree_column(&self, w: usize) -> Vec<TLine> {
        let wrap_w = w.saturating_sub(2).max(1);
        let mut lines: Vec<TLine> = Vec::new();
        let focused = self.col == Col::Tree;
        let filter_row = TLine::of(&[
            seg("a", TextStyle::Meta),
            tab_seg("All", self.filter == ListFilter::All, focused),
            seg(" \u{b7} b", TextStyle::Meta),
            tab_seg("Broadcasts", self.filter == ListFilter::Broadcasts, focused),
        ]);
        lines.push(filter_row);
        if self.filter == ListFilter::All {
            let sort_word = match self.sort_mode {
                SortMode::Last => "last",
                SortMode::Alpha => "a-z",
            };
            let agents_active = self.list_tab == ListTab::Agents;
            let strip = TLine::of(&[
                tab_seg(
                    &format!("Agents \u{b7} {sort_word}"),
                    agents_active,
                    focused,
                ),
                seg("|", TextStyle::Meta),
                tab_seg("Archive", !agents_active, focused),
            ]);
            lines.push(strip);
        }
        let error = self.snapshot.error_line(board_now());
        if !error.is_empty() {
            lines.extend(TLine::meta(error).wrap(wrap_w));
        }
        if self.snapshot.projection.is_none() {
            if self.inflight {
                // Skeleton rows (item 1): the list's shape before the read
                // lands.
                let read = crate::lattice::reading_line("reading threads", self.last_poll);
                lines.push(TLine::meta(format!("{read} of 30")));
                let phase = crate::lattice::spin_epoch().map(|t0| t0.elapsed().as_millis() as u64);
                for _ in 0..3 {
                    lines.push(TLine::meta(super::row_meter::skeleton_cell(9, phase)));
                }
            } else {
                lines.extend(TLine::meta("(not read yet - opening gathers once)").wrap(wrap_w));
            }
        }
        let rows = self.tree_rows();
        if self.filter == ListFilter::All
            && self.list_tab == ListTab::Archive
            && !rows.iter().any(|r| matches!(r, TreeRow::Agent { .. }))
        {
            lines.extend(TLine::meta("(no archived agents)").wrap(wrap_w));
        }
        if self.filter == ListFilter::Broadcasts && rows.is_empty() {
            lines.extend(TLine::meta("(no broadcast groups)").wrap(wrap_w));
        }
        // The You row is a standing affordance, never content: an empty
        // board is one where no row but You paints. The line belongs to the
        // Agents tab: an empty Archive tab reads empty by design, not
        // because no mail was ever imported.
        let only_you = rows.iter().all(|r| matches!(r, TreeRow::Asks { .. }));
        if self.snapshot.projection.is_some()
            && self.filter == ListFilter::All
            && self.list_tab == ListTab::Agents
            && only_you
        {
            lines.extend(
                TLine::meta(
                    "No mail yet. Import past sessions: fno mail admin backfill --all --apply",
                )
                .wrap(wrap_w),
            );
        }
        lines.push(TLine::meta(""));
        for (i, row) in rows.iter().enumerate() {
            let mut line = tree_row_line(row);
            line.band = i == self.cursors[0];
            lines.push(line);
        }
        lines.extend(self.older_line(wrap_w));
        lines
    }

    /// The list's last line while older chats sit outside the window: the
    /// count and the day, or the wider read in flight.
    fn older_line(&self, wrap_w: usize) -> Vec<TLine> {
        if let Some((chats, since, _)) = self.older() {
            let text = if self.widening {
                crate::lattice::reading_line("reading older chats", self.last_poll)
            } else {
                let day = chrono::DateTime::from_timestamp(since as i64, 0)
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                format!("{chats} older chats before {day} \u{b7} j past the end reads them")
            };
            return TLine::meta(text).wrap(wrap_w);
        }
        Vec::new()
    }

    /// Column 2: the tab strip, then the active tab's rows. Placeholders
    /// wrap to the column's width (item 4); a system arm shows its display
    /// label (item 5).
    fn chats_column(&self, w: usize) -> Vec<TLine> {
        let wrap_w = w.saturating_sub(2).max(1);
        let focused = self.col == Col::Chats;
        let strip = TLine::of(&[
            tab_seg("Chats", self.col2 == ChatTab::Chats, focused),
            tab_seg("System", self.col2 == ChatTab::System, focused),
            tab_seg("Archive", self.col2 == ChatTab::Archive, focused),
        ]);
        let mut lines = vec![strip, TLine::meta("")];
        if self.sel_agent.is_none() {
            lines.extend(TLine::meta("(select an agent in column 1)").wrap(wrap_w));
            return lines;
        }
        let rows = self.active_chat_rows();
        if rows.is_empty() {
            let empty = match self.col2 {
                ChatTab::Chats => "(no chats)",
                ChatTab::System => "(no system mail)",
                ChatTab::Archive => "(no archived chats)",
            };
            lines.extend(TLine::meta(empty).wrap(wrap_w));
            return lines;
        }
        for (i, row) in rows.iter().enumerate() {
            let mut line = match row {
                ChatRow::SystemEntry { arm } => TLine::of(&[
                    seg("  ", TextStyle::Meta),
                    seg(display_label(arm), TextStyle::Item),
                ]),
                ChatRow::Thread {
                    partner,
                    last,
                    unread,
                    stuck,
                    ..
                } => {
                    let mut segs = vec![
                        // Two slots: `!` (a sent message waits on the sender)
                        // never hides `*` (unread for the reader).
                        seg(if *stuck { "!" } else { " " }, TextStyle::ERROR),
                        seg(if *unread { "*" } else { " " }, TextStyle::Meta),
                        seg(partner.clone(), TextStyle::Item),
                        seg(" \u{b7} ", TextStyle::Meta),
                    ];
                    segs.extend_from_slice(last);
                    TLine::of(&segs)
                }
                ChatRow::YouThread {
                    name,
                    last_ts,
                    unread,
                    ..
                } => TLine::of(&[
                    // The same two slots as a thread row, so names line up.
                    seg(" ", TextStyle::ERROR),
                    seg(if *unread { "*" } else { " " }, TextStyle::Meta),
                    seg(name.clone(), TextStyle::Item),
                    seg(
                        format!(" \u{b7} {}", Self::ts_time(last_ts)),
                        TextStyle::Meta,
                    ),
                ]),
            };
            line.band = i == self.cursors[1];
            lines.push(line);
        }
        lines
    }
}

impl MessagesBoard {
    /// The local HH:MM a stored ts shows under.
    fn ts_time(ts: &str) -> String {
        chrono::DateTime::parse_from_rfc3339(ts)
            .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default()
    }

    /// Minutes from one stored ts to the next; `None` when either is
    /// unreadable.
    fn ts_gap_minutes(from: &str, to: &str) -> Option<i64> {
        Some(
            (chrono::DateTime::parse_from_rfc3339(to).ok()?
                - chrono::DateTime::parse_from_rfc3339(from).ok()?)
            .num_minutes(),
        )
    }

    /// Column 3's title: the other party's display name plus the info and
    /// more affordances (item 10).
    fn thread_title(&self) -> TLine {
        let Some(sel) = self.sel_thread.as_deref() else {
            return TLine::meta("Thread");
        };
        if sel == "asks" {
            let (label, hint): (String, &str) = match &self.asks_view {
                AsksView::Flat => ("You".to_string(), "  [t topics]  [x exchanges]"),
                AsksView::Topics => ("You by topic".to_string(), "  [t]  [x exchanges]"),
                AsksView::Topic(name) => (format!("You \u{b7} {name}"), "  [t]  [x exchanges]"),
            };
            return TLine::of(&[seg(label, TextStyle::Title), seg(hint, TextStyle::Meta)]);
        }
        if let Some(sid) = sel.strip_prefix("you:") {
            let name = self
                .you_row(sid)
                .map(|t| text_of(t, "name").to_string())
                .unwrap_or_else(|| sid.get(..8).unwrap_or(sid).to_string());
            let name_role = if self.col == Col::Thread {
                TextStyle::Title
            } else {
                TextStyle::Item
            };
            return TLine::of(&[
                seg(name, name_role),
                seg("  [i]  ...".to_string(), TextStyle::Meta),
            ]);
        }
        let name = if let Some(scope) = sel.strip_prefix("channel:") {
            channel_label(scope)
        } else if sel.starts_with("system:") {
            display_label(&sel["system:".len()..])
        } else {
            let other = self
                .conversation_rows()
                .first()
                .and_then(|r| {
                    let me = self.sel_agent.as_deref().unwrap_or("");
                    let from = text_of(r, "from_key");
                    let to = text_of(r, "to_key");
                    Some(if from == me {
                        to.to_string()
                    } else {
                        from.to_string()
                    })
                })
                .or_else(|| self.sel_agent.clone())
                .unwrap_or_default();
            self.participant_name(&other)
        };
        // The focused column's title is bold; elsewhere it reads plain.
        let name_role = if self.col == Col::Thread {
            TextStyle::Title
        } else {
            TextStyle::Item
        };
        let title = TLine::of(&[
            seg(name, name_role),
            seg("  [i]  ...".to_string(), TextStyle::Meta),
        ]);
        title
    }

    /// Column 3's lines, with the conversation row each line belongs to
    /// (`None` for separators) so the click map mirrors the paint. A
    /// thread: the selected agent's own mail flush right, the other party's
    /// on the left, each burst closed by its last message's HH:MM on that
    /// message's side (a gap of five minutes or more ends a burst), one name
    /// label per run of consecutive same-sender rows, and the body only -
    /// no envelopes, no delivered-header lines (item 9 runs, item 12
    /// padding).
    pub(crate) fn thread_lines(&self, w: usize) -> (Vec<TLine>, Vec<Option<usize>>) {
        let title = self.thread_title();
        if self.picker.is_some() {
            return self.picker_lines(w);
        }
        if self.sel_thread.as_deref() == Some("asks") {
            return self.asks_lines(w);
        }
        if let Some(sid) = self
            .sel_thread
            .as_deref()
            .and_then(|s| s.strip_prefix("you:"))
        {
            return self.you_thread_lines(w, sid);
        }
        let mut lines = vec![title];
        let mut owners: Vec<Option<usize>> = vec![None];
        let wrap_w = w.saturating_sub(2).min(((w * 7) / 10).max(12)).max(1);
        let Some(_sel) = self.sel_thread.as_deref() else {
            let wrapped = TLine::meta("(select a chat in column 2)").wrap(wrap_w);
            owners.extend(std::iter::repeat(None).take(wrapped.len()));
            lines.extend(wrapped);
            return (lines, owners);
        };
        let rows = self.conversation_rows();
        if rows.is_empty() {
            let wrapped = TLine::meta("(no messages)").wrap(wrap_w);
            owners.extend(std::iter::repeat(None).take(wrapped.len()));
            lines.extend(wrapped);
            return (lines, owners);
        }
        let mine = self.sel_agent.as_deref().unwrap_or("");
        let wrap_w = w.saturating_sub(2).max(1);
        let replies = self.reply_summary();
        // The previous row's ts and side: a gap of five minutes or more
        // closes its burst with the time on the side that sent last.
        let mut last: Option<(String, bool)> = None;
        let mut run_key: Option<String> = None;
        for (index, r) in rows.iter().enumerate() {
            let selected = self.selected_message_id.as_deref() == Some(text_of(r, "id"))
                || index == self.cursors[2];
            let ts = text_of(r, "ts");
            let key = text_of(r, "from_key");
            let sys = bool_of(r, "system");
            let right = key == mine && !sys;
            if let Some((prev, prev_right)) = &last {
                if Self::ts_gap_minutes(prev, ts).is_none_or(|g| g >= 5) {
                    push_time(&mut lines, &mut owners, prev, *prev_right, w);
                    run_key = None;
                }
            }
            last = Some((ts.to_string(), right));
            let sender = if sys {
                display_label(&text_of(r, "from"))
            } else {
                self.participant_name(key)
            };
            let width = if right { bubble_w(wrap_w) } else { wrap_w };
            let mut block = Vec::new();
            if run_key.as_deref() != Some(key) {
                push_blank(&mut lines, &mut owners);
                // The name line is the envelope's formal structure, so it
                // paints in the label color, distinct from the dim meta and
                // the bold subject under it.
                block.push(TLine::of(&[seg(sender.clone(), TextStyle::Badge)]));
            }
            run_key = Some(key.to_string());
            // The sender's --subject rides the row; a headline line under
            // the sender, only when one was given.
            let subject = text_of(r, "subject");
            if !subject.is_empty() {
                block.extend(body_lines(subject, width, TextStyle::Title));
            }
            block.extend(body_lines(text_of(r, "body"), width, TextStyle::Item));
            // A sent row says what the recipient's harness did with it, and
            // a stuck one names the key that moves it.
            if let Some((text, role)) = right.then(|| state_line(r)).flatten() {
                block.extend(body_lines(&text, width, role));
            }
            if right {
                flush_right(&mut block, wrap_w);
            }
            for mut line in block {
                line.band = selected;
                lines.push(line);
                owners.push(Some(index));
            }
            if let Some((count, newest)) = replies.get(text_of(r, "id")) {
                let mut mark = vec![TLine::meta(side_thread::marker(*count, newest))];
                if right {
                    flush_right(&mut mark, wrap_w);
                }
                for mut line in mark {
                    line.band = selected;
                    lines.push(line);
                    owners.push(Some(index));
                }
            }
        }
        if let Some((prev, prev_right)) = &last {
            push_time(&mut lines, &mut owners, prev, *prev_right, w);
        }
        (lines, owners)
    }

    /// Column 3 for a selected You thread; the paint lives in `you_thread`.
    fn you_thread_lines(&self, w: usize, sid: &str) -> (Vec<TLine>, Vec<Option<usize>>) {
        self.you_thread_body(w, sid)
    }

    /// The selected You thread's items, oldest first.
    pub(crate) fn you_items(&self, sid: &str) -> Vec<Value> {
        self.projection()
            .and_then(|p| p.get("you"))
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter()
                    .find(|t| text_of(t, "session_id") == sid)
                    .and_then(|t| t.get("items").and_then(Value::as_array).cloned())
            })
            .unwrap_or_default()
    }

    /// The selected You thread's projection row.
    fn you_row(&self, sid: &str) -> Option<&Value> {
        self.projection()
            .and_then(|p| p.get("you"))
            .and_then(Value::as_array)
            .and_then(|rows| rows.iter().find(|t| text_of(t, "session_id") == sid))
    }

    /// Every session's asks flattened from the `you` rows, pending first,
    /// then newest first (the same order `fno inbox user list --all`
    /// prints). One row per item with the session's name joined.
    pub(crate) fn asks_items(&self) -> Vec<Value> {
        let mut flat: Vec<Value> = self
            .you_threads()
            .iter()
            .flat_map(|row| {
                let name = text_of(row, "name");
                row.get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(move |item| {
                        let mut merged = item.clone();
                        if let Some(obj) = merged.as_object_mut() {
                            obj.insert("session_name".into(), Value::String(name.to_string()));
                        }
                        merged
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let pending_rank = |v: &Value| usize::from(text_of(v, "state") != "pending");
        fn row_ts(v: &Value) -> &str {
            text_of(v, "ts")
        }
        flat.sort_by(|a, b| {
            pending_rank(a)
                .cmp(&pending_rank(b))
                .then(row_ts(b).cmp(row_ts(a)))
        });
        if let AsksView::Topic(name) = &self.asks_view {
            let topics = asks_topics::topics_of(&flat);
            if let Some(t) = topics.iter().find(|t| t.name == *name) {
                // The indices ascend, so the flat order holds.
                flat = t
                    .asks
                    .iter()
                    .filter_map(|i| flat.get(*i))
                    .cloned()
                    .collect();
            }
        }
        flat
    }

    /// Column 3 for the asks row: dispatch on the view mode. Topic modes
    /// compute the topics per paint, the same cost profile as the flat
    /// list's per-paint rebuild.
    fn asks_lines(&self, w: usize) -> (Vec<TLine>, Vec<Option<usize>>) {
        match &self.asks_view {
            AsksView::Flat => self.asks_flat_lines(w),
            AsksView::Topics => self.asks_topic_list_lines(w),
            AsksView::Topic(_) => self.asks_flat_lines(w),
        }
    }

    /// The topics over the current asks items, computed per paint (the flat
    /// list rebuilds per paint too, so the cost profile matches).
    fn asks_topics(&self) -> Vec<asks_topics::Topic> {
        asks_topics::topics_of(&self.asks_items())
    }

    /// Column 3 for the asks row: the flattened list, one block per ask -
    /// a header line (state mark, session name, age) over the typed text
    /// and the reply's excerpt, the bubble idiom `you_thread_lines` uses.
    /// The cursor indexes header lines (the selection affordance), so a
    /// list that moves under it stays navigable.
    fn asks_flat_lines(&self, w: usize) -> (Vec<TLine>, Vec<Option<usize>>) {
        let title = self.thread_title();
        let mut lines = vec![title];
        let mut owners: Vec<Option<usize>> = vec![None];
        let wrap_w = w.saturating_sub(2).max(1);
        let items = self.asks_items();
        if items.is_empty() {
            let wrapped = TLine::meta("(no asks yet)").wrap(wrap_w);
            owners.extend(std::iter::repeat(None).take(wrapped.len()));
            lines.extend(wrapped);
            return (lines, owners);
        }
        for (ask_index, item) in items.iter().enumerate() {
            let selected = ask_index == self.cursors[2];
            let state = text_of(item, "state");
            let name = text_of(item, "session_name");
            let ts = text_of(item, "ts");
            let typed = text_of(item, "typed_text");
            let reply = if text_of(item, "end_reply").trim().is_empty() {
                text_of(item, "reply_text")
            } else {
                text_of(item, "end_reply")
            };
            let mut block = vec![TLine::of(&[
                seg(
                    match state {
                        "pending" => "?",
                        "acked" => "x",
                        _ => "=",
                    },
                    if selected {
                        TextStyle::Title
                    } else {
                        TextStyle::Meta
                    },
                ),
                seg(" ", TextStyle::Meta),
                seg(name.to_string(), TextStyle::Badge),
                seg(format!(" \u{b7} {}", Self::ts_time(ts)), TextStyle::Meta),
            ])];
            if !typed.trim().is_empty() {
                block.extend(body_lines(typed, wrap_w, TextStyle::Item));
            }
            if !reply.trim().is_empty() {
                block.extend(body_lines(reply, wrap_w, TextStyle::Meta));
            }
            for mut line in block {
                line.band = selected;
                lines.push(line);
                owners.push(Some(ask_index));
            }
            push_blank(&mut lines, &mut owners);
        }
        (lines, owners)
    }

    /// Column 3 in Topics mode: one row per topic - name, ask count,
    /// pending count when any, last-mention time. Enter drills in; [t] or
    /// Esc back.
    fn asks_topic_list_lines(&self, w: usize) -> (Vec<TLine>, Vec<Option<usize>>) {
        let title = self.thread_title();
        let mut lines = vec![title];
        let mut owners: Vec<Option<usize>> = vec![None];
        let wrap_w = w.saturating_sub(2).max(1);
        let topics = self.asks_topics();
        if topics.is_empty() {
            let wrapped = TLine::meta("(no topics yet)").wrap(wrap_w);
            owners.extend(std::iter::repeat(None).take(wrapped.len()));
            lines.extend(wrapped);
            return (lines, owners);
        }
        for (t_index, topic) in topics.iter().enumerate() {
            let selected = t_index == self.cursors[2];
            let mut row = vec![seg(
                topic.name.clone(),
                if selected {
                    TextStyle::Title
                } else {
                    TextStyle::Item
                },
            )];
            row.push(seg(
                format!(" \u{b7} {} asks", topic.asks.len()),
                TextStyle::Meta,
            ));
            if topic.pending > 0 {
                row.push(seg(
                    format!(" \u{b7} {} pending", topic.pending),
                    TextStyle::Meta,
                ));
            }
            row.push(seg(
                format!(" \u{b7} {}", Self::ts_time(&topic.last_ts)),
                TextStyle::Meta,
            ));
            for mut line in TLine::of(&row).wrap(wrap_w) {
                line.band = selected;
                lines.push(line);
                owners.push(Some(t_index));
            }
            push_blank(&mut lines, &mut owners);
        }
        (lines, owners)
    }
}

/// The full-surface paint: three columns from row 1 (the strip owns
/// row 0), footer hints on the last row.
pub(crate) fn paint(
    view: &View,
    cells: &mut [Cell],
    rows: usize,
    cols: usize,
    width: usize,
    height: usize,
) {
    let Some(b) = &view.messages_board else {
        return;
    };
    let width = width.min(cols);
    let height = height.min(rows);
    if width == 0 || height < 2 {
        return;
    }
    for r in 1..height {
        for c in 0..width {
            cells[r * cols + c] = Cell::default();
        }
    }
    let (tree_w, part_w) = split(width, &view.edge_sizes);
    let (tree, partners, thread) = b.columns(width, (tree_w, part_w));
    let thread_total = width.saturating_sub(tree_w + part_w);
    let side_w = b.side_w(thread_total);
    let thread_w = thread_total - side_w;
    let body_h = height.saturating_sub(2);
    // The cursor's painted line follows the window, so a long tree keeps
    // the selection visible and the click map's window matches the paint.
    // Each column's rows start after its own prefix lines (strip, status,
    // spacer), so the follow line is that prefix plus the cursor.
    let tree_prefix = tree.len().saturating_sub(b.tree_rows().len());
    super::backlog_style::paint_panel_banded(
        cells,
        rows,
        cols,
        (0, 1, tree_w, body_h),
        &tree,
        Some(tree_prefix + b.cursors[0]),
        column_band(b.col == Col::Tree, &view.theme),
        &view.theme,
    );
    super::backlog_style::paint_panel_banded_keeping(
        cells,
        rows,
        cols,
        (tree_w, 1, part_w, body_h),
        &partners,
        Some(partners.len().saturating_sub(b.active_chat_rows().len()) + b.cursors[1]),
        column_band(b.col == Col::Chats, &view.theme),
        &view.theme,
        // The preview's bold survives the selection band.
        crate::proto::cell_flags::BOLD,
    );
    super::backlog_style::paint_panel_banded(
        cells,
        rows,
        cols,
        (tree_w + part_w, 1, thread_w, body_h),
        &thread,
        Some(
            thread
                .iter()
                .rposition(|line| line.band)
                .unwrap_or_else(|| thread.len().saturating_sub(1)),
        ),
        column_band(b.col == Col::Thread, &view.theme),
        &view.theme,
    );
    if side_w > 0 {
        let side = b.side_lines(side_w);
        super::backlog_style::paint_panel_banded(
            cells,
            rows,
            cols,
            (tree_w + part_w + thread_w, 1, side_w, body_h),
            &side,
            Some(side.len().saturating_sub(1)),
            column_band(false, &view.theme),
            &view.theme,
        );
    }
    // The context help line (item 8), on the row the three panels leave
    // free. Truncated to the width: at a degenerate terminal the keys still
    // work, only the hint shortens.
    let help = "h/l or \u{2190}/\u{2192} columns \u{b7} j/k move \u{b7} enter open \u{b7} esc back \u{b7} a/b filter \u{b7} s sort \u{b7} d details \u{b7} r retry \u{b7} x exchanges \u{b7} m id \u{b7} y copy \u{b7} t thread \u{b7} q close";
    let help: String = help.chars().take(width.saturating_sub(1)).collect();
    if b.keys_footer {
        let grid = super::key_grid::grid_rows(super::key_grid::KeyView::Messages, width);
        super::key_grid::paint_bottom(view, cells, rows, cols, width, &grid);
        return;
    }
    for (i, ch) in help.chars().enumerate() {
        if let Some(cell) = cells.get_mut((height - 1) * cols + i) {
            *cell = Cell {
                c: ch,
                fg: crate::theme::dim_fg(&view.theme),
                bg: Color::Default,
                flags: 0,
            };
        }
    }
}

/// The full-surface paint the client's paint chain calls: Messages is a
/// full-surface view, so the strip row is the sideline's and the board
/// paints from row 1.
pub(crate) fn paint_full(view: &View, cells: &mut [Cell], rows: usize, cols: usize) {
    view.paint_top_row(cells, cols, cols);
    paint(view, cells, rows, cols, cols, rows);
    super::messages_reply::paint(view, cells, rows, cols);
}

/// The chord door (prefix+M, item 8): open Messages from anywhere. The tab
/// paints full surface, but only while the sideline shows: a hidden
/// sideline would swallow the open, so the chord reveals it first.
pub(crate) fn open_from_chord(view: &mut View) {
    view.panel_on = true;
    open(view);
}

/// Lifecycle.
pub(crate) fn open(view: &mut View) {
    let gen = NEXT_MESSAGES_GEN.fetch_add(1, Ordering::Relaxed);
    view.messages_board = Some(MessagesBoard::new(gen));
    view.backlog_board = None;
    view.org_board = None;
    view.region_owner = super::region_focus::RegionOwner::Board;
    super::backlog_board::set_sideline_view(view, SidelineView::Messages);
}

/// Open the Messages tab with a pending message id. The projection gather
/// resolves it to a chat before the thread is selected.
pub(crate) fn open_message(view: &mut View, id: String) {
    open(view);
    if let Some(board) = view.messages_board.as_mut() {
        board.pending_message_id = Some(id);
    }
}

/// Open the Messages tab filtered to a clicked `@handle`. The projection
/// gather resolves the name to its participant, then column 1 selects it;
/// a handle that never messaged this fleet notices instead of selecting.
pub(crate) fn open_handle(view: &mut View, name: String) {
    open(view);
    if let Some(board) = view.messages_board.as_mut() {
        board.pending_handle = Some(name);
    }
}

/// One message from the background poll, under the gen guard.
pub(crate) fn apply(view: &mut View, gen: u64, msg: MessagesMsg) {
    match msg {
        MessagesMsg::Unchanged => {
            if let Some(b) = view.messages_board.as_mut().filter(|b| b.gen == gen) {
                b.inflight = false;
            }
        }
        MessagesMsg::Thread { chat_id, rows } => {
            let mut notice = None;
            if let Some(b) = view.messages_board.as_mut().filter(|b| b.gen == gen) {
                if b.full_inflight.as_deref() == Some(chat_id.as_str()) {
                    b.full_inflight = None;
                }
                if b.sel_thread.as_deref() == Some(chat_id.as_str()) {
                    if let Err(reason) = &rows {
                        notice = Some(format!("older messages not loaded: {reason}"));
                    }
                    b.full_rows = Some((chat_id, rows.unwrap_or_default()));
                    b.snapshot.touch();
                }
            }
            if let Some(notice) = notice {
                view.set_notice(notice);
            }
        }
        MessagesMsg::Landed { fp, mail } => {
            if let Some(b) = view.messages_board.as_mut().filter(|b| b.gen == gen) {
                if let (Some((chats, transcripts)), true) = (fp, mail.is_ok()) {
                    b.last_fingerprint = Some(chats);
                    b.last_transcripts = Some(transcripts);
                }
            }
            apply_gather(view, gen, mail);
        }
    }
}

/// A landed gather: apply under the gen guard.
pub(crate) fn apply_gather(view: &mut View, gen: u64, mail: Result<std::sync::Arc<Value>, String>) {
    let Some(b) = view.messages_board.as_mut().filter(|b| b.gen == gen) else {
        return;
    };
    b.inflight = false;
    b.widening = false;
    b.last_read = Some(Instant::now());
    let mut notice = None;
    match mail {
        Ok(v) => {
            b.fails = 0;
            b.snapshot.apply(v);
            if let Some(id) = b.pending_message_id.take() {
                let target = b.projection().and_then(|projection| {
                    let pair = projection
                        .get("threads")?
                        .as_array()?
                        .iter()
                        .find_map(|thread| {
                            let rows = thread.get("rows")?.as_array()?;
                            let row = rows.iter().find(|row| names_message(row, &id))?;
                            Some((
                                text_of(thread, "chat_id").to_string(),
                                Some(text_of(row, "to_key").to_string()),
                            ))
                        });
                    if pair.is_some() {
                        return pair;
                    }
                    let channel =
                        projection
                            .get("channels")?
                            .as_array()?
                            .iter()
                            .find_map(|channel| {
                                let rows = channel.get("rows")?.as_array()?;
                                rows.iter().any(|row| names_message(row, &id)).then(|| {
                                    (format!("channel:{}", text_of(channel, "scope")), None)
                                })
                            });
                    if channel.is_some() {
                        return channel;
                    }
                    projection
                        .get("system")?
                        .as_object()?
                        .iter()
                        .find_map(|(agent, rows)| {
                            rows.as_array()?.iter().find_map(|row| {
                                names_message(row, &id).then(|| {
                                    // The per-arm thread (item 6), not the
                                    // agent's aggregate.
                                    (
                                        format!("system:{}", text_of(row, "from")),
                                        Some(agent.clone()),
                                    )
                                })
                            })
                        })
                });
                if let Some((thread, agent)) = target.filter(|(thread, _)| !thread.is_empty()) {
                    b.sel_thread = Some(thread.clone());
                    if let Some(agent) = agent {
                        b.sel_agent = Some(agent.clone());
                        if let Some(i) = b
                            .tree_rows()
                            .iter()
                            .position(|r| matches!(r, TreeRow::Agent { key, .. } if key == &agent))
                        {
                            b.cursors[0] = i;
                        }
                        let rows = b.chat_rows(&agent);
                        if let Some(i) = rows
                            .iter()
                            .position(|row| {
                                matches!(row, ChatRow::Thread { chat_id, .. } if chat_id == &thread)
                            })
                            .or_else(|| {
                                rows.iter().position(|row| {
                                    matches!(row, ChatRow::SystemEntry { arm }
                                        if format!("system:{arm}") == thread)
                                })
                            })
                        {
                            b.cursors[1] = i;
                        }
                    }
                    // A link to a reply lands on its parent, side pane open.
                    let at = b.open_reply_parent(&id).unwrap_or_else(|| id.clone());
                    b.cursors[2] = b
                        .conversation_rows()
                        .iter()
                        .position(|row| names_message(row, &at))
                        .unwrap_or(0);
                    b.selected_message_id = Some(id);
                    b.unbounded_tried = false;
                    b.col = Col::Thread;
                } else if !b.unbounded_tried {
                    // The bounded window may have cut the thread: one
                    // unbounded read before giving up.
                    b.unbounded_tried = true;
                    b.unbounded_next = true;
                    b.pending_message_id = Some(id);
                } else {
                    b.unbounded_tried = false;
                    notice = Some(format!("message {id}: no conversation found"));
                }
            }
            if let Some(handle) = b.pending_handle.take() {
                let want = handle.trim_start_matches('@').to_string();
                let rows = b.tree_rows();
                let hit = rows.iter().position(|r| {
                    matches!(r, TreeRow::Agent { key, name, .. }
                        if name.eq_ignore_ascii_case(&want) || key.eq_ignore_ascii_case(&want))
                });
                match hit {
                    Some(i) => {
                        if let TreeRow::Agent { key, .. } = &rows[i] {
                            b.sel_agent = Some(key.clone());
                            b.sel_thread = None;
                            b.cursors[0] = i;
                            b.col = Col::Chats;
                        }
                    }
                    None => notice = Some(format!("@{want}: no messages found")),
                }
            }
        }
        Err(reason) => {
            b.fails += 1;
            let retry = crate::messages_model::backoff_secs(b.fails);
            b.snapshot
                .fail(format!("{reason}; retrying in {retry}s"), board_now());
        }
    }
    if let Some(notice) = notice {
        view.set_notice(notice);
    }
}

/// Whether the stat poll's fingerprints call for a read. A board that has
/// never read, or whose last read failed, reads whenever its backoff lets
/// it. A chats change reads at once. A transcript-only change reads at most
/// once per `TRANSCRIPT_REREAD_SECS`.
fn read_due(
    must_read: bool,
    now: Option<&(
        crate::messages_model::Fingerprint,
        crate::messages_model::Fingerprint,
    )>,
    last_chats: Option<crate::messages_model::Fingerprint>,
    last_transcripts: Option<crate::messages_model::Fingerprint>,
    since_read: Option<Duration>,
) -> bool {
    if must_read {
        return true;
    }
    let Some((chats, transcripts)) = now else {
        return false;
    };
    // A baseline never taken reads once, even when the cache is painting.
    if last_chats.is_none() || last_chats.as_ref() != Some(chats) {
        return true;
    }
    last_transcripts.as_ref() != Some(transcripts)
        && since_read.is_none_or(|d| d.as_secs() >= crate::messages_model::TRANSCRIPT_REREAD_SECS)
}

/// Kick a poll at most every 5s (item 1). The poll runs off the input
/// loop: the stat walk over the store and the transcripts, then the
/// expensive read only on a fingerprint change, or when the board has never
/// read. Nothing here touches the disk, so keys stay live while it runs.
pub(crate) fn maybe_kick(view: &mut View, tx: &MessagesTx) {
    let Some(b) = view.messages_board.as_mut() else {
        return;
    };
    kick_history(b, tx);
    if b.inflight {
        return;
    }
    let all = std::mem::take(&mut b.unbounded_next);
    let never_read = b.snapshot.projection.is_none() || all || b.widening;
    let since = b.since;
    let since_read = b.last_read.map(|t| t.elapsed());
    // A failed read waits out its backoff, a never-read board included.
    if b.fails > 0
        && !all
        && since_read.is_some_and(|d| d.as_secs() < crate::messages_model::backoff_secs(b.fails))
    {
        return;
    }
    if !never_read
        && b.last_poll
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    {
        return;
    }
    b.last_poll = Some(Instant::now());
    b.inflight = true;
    let gen = b.gen;
    let (last, last_tr, fails) = (b.last_fingerprint, b.last_transcripts, b.fails);
    let tx = tx.clone();
    tokio::spawn(async move {
        let fp = tokio::task::spawn_blocking(crate::messages_model::store_fingerprint)
            .await
            .ok()
            .flatten();
        if !read_due(
            never_read || fails > 0,
            fp.as_ref(),
            last,
            last_tr,
            since_read,
        ) {
            let _ = tx.send((gen, MessagesMsg::Unchanged));
            return;
        }
        let mail = if all {
            crate::messages_model::gather_all().await.map_err(|e| e.0)
        } else {
            crate::messages_model::gather_since(since)
                .await
                .map_err(|e| e.0)
        }
        .map(std::sync::Arc::new);
        if let Ok(v) = &mail {
            crate::messages_model::remember(v);
        }
        let _ = tx.send((gen, MessagesMsg::Landed { fp, mail }));
    });
}

/// The selected chat thread holds fewer rows than its `rows_total`: read it
/// whole once, off the input loop. A thread left behind drops its splice.
fn kick_history(b: &mut MessagesBoard, tx: &MessagesTx) {
    let sel = b.sel_thread.clone();
    if b.full_rows
        .as_ref()
        .is_some_and(|(id, _)| Some(id) != sel.as_ref())
    {
        b.full_rows = None;
    }
    let Some(id) = sel.filter(|id| !id.contains(':')) else {
        return;
    };
    if b.full_inflight.is_some() || b.full_rows.as_ref().is_some_and(|(held, _)| held == &id) {
        return;
    }
    let cut = b
        .threads()
        .iter()
        .find(|t| text_of(t, "chat_id") == id)
        .is_some_and(|t| {
            let held = t
                .pointer("/rows")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            t.pointer("/rows_total")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize
                > held
        });
    if !cut {
        return;
    }
    b.full_inflight = Some(id.clone());
    let (gen, tx) = (b.gen, tx.clone());
    tokio::spawn(async move {
        let rows = crate::messages_model::gather_thread(&id).await;
        tx.send((gen, MessagesMsg::Thread { chat_id: id, rows }))
            .ok();
    });
}

/// Narrowest any of the three columns may get.
const MIN_COL_W: usize = 14;

/// The tree column's width range at `width`: the thread and participants
/// columns keep their floor.
pub(super) fn tree_bounds(width: usize) -> (usize, usize) {
    let hi = width.saturating_sub(2 * MIN_COL_W).max(MIN_COL_W);
    (MIN_COL_W.min(hi), hi)
}

/// The participants column's width range once the tree column is `tree_w`.
pub(super) fn part_bounds(width: usize, tree_w: usize) -> (usize, usize) {
    let hi = width.saturating_sub(tree_w + MIN_COL_W).max(MIN_COL_W);
    (MIN_COL_W.min(hi), hi)
}

/// The column widths the paint and the click map share. A held width (a
/// drag or key nudge this session) wins over the quarter-width default.
pub(super) fn split(width: usize, sizes: &super::edge_drag::EdgeSizes) -> (usize, usize) {
    use super::edge_drag::Edge;
    let default_tree = (width / 4).max(MIN_COL_W).min(width / 2);
    let (lo, hi) = tree_bounds(width);
    let tree_w = sizes.resolve(Edge::MessagesTree, default_tree, lo, hi);
    let default_part = (width / 4)
        .max(MIN_COL_W)
        .min(width.saturating_sub(tree_w) / 2);
    let (lo, hi) = part_bounds(width, tree_w);
    let part_w = sizes.resolve(Edge::MessagesPart, default_part, lo, hi);
    (tree_w, part_w)
}

/// The screen rows a column's lines painted at, given its scroll start.
fn column_rect(lines: usize, body_h: usize, follow_line: usize) -> (usize, usize) {
    let len = lines.max(1);
    let start = if len <= body_h {
        0
    } else {
        follow_line
            .saturating_sub(body_h - 1)
            .min(len.saturating_sub(body_h))
    };
    (start, body_h.min(len))
}

/// Keys while the board owns the keyboard: the org board's shape, with
/// Tab as the column step.
pub(crate) async fn route_keys(
    view: &mut View,
    scanner: &mut Scanner,
    bytes: &[u8],
    sock: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<StdinFlow, String> {
    scanner.disarm_repeat();
    for event in scanner.scan(bytes, Instant::now()) {
        match event {
            Event::Forward(chunk) => {
                keys(view, &chunk, sock).await?;
            }
            event => match dispatch_event(view, event, sock).await? {
                DispatchFlow::Continue => {}
                DispatchFlow::Break => break,
                DispatchFlow::Detach => return Ok(StdinFlow::Detach),
            },
        }
    }
    Ok(StdinFlow::Continue)
}

pub(crate) async fn keys(
    view: &mut View,
    bytes: &[u8],
    sock: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<StdinFlow, String> {
    if super::messages_reply::active(view) {
        return super::messages_reply::keys(view, bytes, sock).await;
    }
    let Some(b) = view.messages_board.as_mut() else {
        return Ok(StdinFlow::Continue);
    };
    if let Some(detail) = b.detail.as_mut() {
        if super::messages_detail::detail_keys(detail, bytes) {
            b.detail = None;
        }
        return Ok(StdinFlow::Continue);
    }
    if b.picker.is_some() {
        return exchanges::picker_keys(view, bytes, sock)
            .await
            .map_err(|e| format!("picker: {e}"));
    }
    let tokens = if bytes == [27] && b.esc.is_empty() {
        vec![ModalKey::Esc]
    } else {
        fold_modal_keys(&mut b.esc, bytes)
    };
    for token in tokens {
        let Some(b) = view.messages_board.as_mut() else {
            break;
        };
        match token {
            ModalKey::Byte(b'q') => {
                view.messages_board = None;
                super::backlog_board::set_sideline_view(view, SidelineView::Agents);
            }
            // Esc backs one column (item 8); from column 1 it closes. It
            // never wraps: only h from Tree wraps, mirroring l from Thread.
            // On the asks row it backs the view out one level first.
            ModalKey::Esc => {
                if b.side.is_some() {
                    b.side = None;
                } else if b.col == Col::Tree {
                    view.messages_board = None;
                    super::backlog_board::set_sideline_view(view, SidelineView::Agents);
                } else if b.col == Col::Thread
                    && b.sel_thread.as_deref() == Some("asks")
                    && b.asks_view != AsksView::Flat
                {
                    b.asks_view = match &b.asks_view {
                        AsksView::Topic(_) => AsksView::Topics,
                        _ => AsksView::Flat,
                    };
                    b.cursors[2] = 0;
                } else {
                    b.col = b.col.prev();
                }
            }
            ModalKey::Byte(b'V') => {
                super::backlog_board::cycle_sideline_view(view);
            }
            // h/l and the arrows step the columns (item 8).
            ModalKey::Left | ModalKey::Byte(b'h') => {
                b.col = b.col.prev();
            }
            ModalKey::Right | ModalKey::Byte(b'l') => {
                b.col = b.col.next();
            }
            ModalKey::Up | ModalKey::Byte(b'k') => {
                let len = column_len(b, b.col);
                b.step(false, len);
            }
            ModalKey::Down | ModalKey::Byte(b'j') => {
                let len = column_len(b, b.col);
                let at_end = b.col == Col::Tree && b.cur() + 1 >= len;
                if let Some((_, _, next)) = b.older().filter(|_| at_end && !b.inflight) {
                    b.since = Some(next);
                    b.widening = true;
                }
                b.step(true, len);
            }
            // The filter row's keys (item 5).
            ModalKey::Byte(b'a') => {
                b.filter = ListFilter::All;
                b.cursors[0] = 0;
            }
            ModalKey::Byte(b'b') => {
                b.filter = ListFilter::Broadcasts;
                b.cursors[0] = 0;
            }
            ModalKey::Enter => act(view, sock).await?,
            ModalKey::Byte(b'd') => open_detail(view),
            ModalKey::Byte(b's') if b.col == Col::Tree => {
                b.sort_mode = if b.sort_mode == SortMode::Last {
                    SortMode::Alpha
                } else {
                    SortMode::Last
                };
            }
            // [t] on the asks row toggles the flat list and the topic list.
            ModalKey::Byte(b't')
                if b.col == Col::Thread && b.sel_thread.as_deref() == Some("asks") =>
            {
                b.asks_view = match b.asks_view {
                    AsksView::Topics => AsksView::Flat,
                    _ => AsksView::Topics,
                };
                b.cursors[2] = 0;
            }
            // [t] opens the selected message's side thread; [c] comments on
            // the open thread's parent.
            ModalKey::Byte(b't') if b.col == Col::Thread => b.toggle_side(),
            ModalKey::Byte(b'c') if b.col == Col::Thread => {
                if let Some(parent) = b.side_parent() {
                    super::messages_reply::open(view, parent);
                }
            }
            // [x] opens the exchange picker: one row per typed ask with the
            // agent's reply, unread dot on unseen answers, enter jumps to
            // the pane row where the prompt echoed (v127).
            ModalKey::Byte(b'x') => b.open_picker(),
            ModalKey::Byte(b'\t') => {
                // In the chats column Tab cycles the tab; elsewhere it
                // steps the column.
                if b.col == Col::Chats {
                    b.col2 = match b.col2 {
                        ChatTab::Chats => ChatTab::System,
                        ChatTab::System => ChatTab::Archive,
                        ChatTab::Archive => ChatTab::Chats,
                    };
                    b.cursors[1] = 0;
                } else {
                    b.col = b.col.next();
                }
            }
            ModalKey::Byte(b'r') if b.col == Col::Thread => retry_selected(view),
            ModalKey::Byte(b'm') => open_chat_popup(view),
            ModalKey::Byte(b'y') => copy_bubble(view, false),
            ModalKey::Byte(b'Y') => copy_bubble(view, true),
            _ => {}
        }
    }
    Ok(StdinFlow::Continue)
}

/// The active column's row count.
fn column_len(b: &MessagesBoard, col: Col) -> usize {
    match col {
        Col::Tree => b.tree_rows().len(),
        Col::Chats => b.active_chat_rows().len(),
        Col::Thread => thread_len(b),
    }
}

/// The Thread column's navigable length: the asks list on the asks row, a
/// You thread's items, else the conversation rows.
fn thread_len(b: &MessagesBoard) -> usize {
    match b.sel_thread.as_deref() {
        Some("asks") => match b.asks_view {
            AsksView::Topics => b.asks_topics().len(),
            _ => b.asks_items().len(),
        },
        Some(sel) => match sel.strip_prefix("you:") {
            Some(sid) => b.you_items(sid).len(),
            None => b.conversation_rows().len(),
        },
        None => b.conversation_rows().len(),
    }
}

/// Enter on the active column's row.
async fn act(
    view: &mut View,
    sock: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<(), String> {
    let Some(b) = view.messages_board.as_mut() else {
        return Ok(());
    };
    match b.col {
        Col::Tree => {
            let rows = b.tree_rows();
            let Some(row) = rows.get(b.cursors[0]) else {
                return Ok(());
            };
            match row {
                TreeRow::Asks { .. } => {
                    b.sel_thread = Some("asks".to_string());
                    b.cursors[2] = 0;
                    b.col = Col::Thread;
                }
                TreeRow::Channel(scope) => {
                    b.sel_thread = Some(format!("channel:{scope}"));
                    b.cursors[2] = b.conversation_rows().len().saturating_sub(1);
                    b.col = Col::Thread;
                }
                TreeRow::Agent { key, .. } => {
                    b.sel_agent = Some(key.clone());
                    b.sel_thread = None;
                    b.col = Col::Chats;
                }
            }
        }
        Col::Chats => {
            // Enter resolves through active_chat_rows: the You tab's rows
            // and the agent tabs' share one path.
            let rows = b.active_chat_rows();
            let Some(row) = rows.get(b.cursors[1]) else {
                return Ok(());
            };
            match row {
                ChatRow::SystemEntry { arm } => {
                    b.sel_thread = Some(format!("system:{arm}"));
                    b.cursors[2] = b.conversation_rows().len().saturating_sub(1);
                    b.col = Col::Thread;
                }
                ChatRow::YouThread {
                    session_id,
                    last_ts,
                    ..
                } => {
                    // The card reads the mark as it stood; the new mark is
                    // the newest stamp shown, worker mail included.
                    let key = format!("you:{session_id}");
                    let before = b.read_marks().get(&key).cloned();
                    b.you_seen = before.map(|m| (session_id.clone(), m));
                    let newest = you_thread::newest_stamp(&b.you_item_views(session_id));
                    let mark = [newest.as_str(), last_ts.as_str()]
                        .into_iter()
                        .chain(b.you_seen.as_ref().map(|(_, m)| m.as_str()))
                        .max()
                        .unwrap_or_default()
                        .to_string();
                    b.mark_read(&key, &mark);
                    b.sel_thread = Some(key);
                    b.cursors[2] = b.you_items(session_id).len().saturating_sub(1);
                    b.col = Col::Thread;
                }
                ChatRow::Thread { chat_id, ts, .. } => {
                    b.mark_read(chat_id, ts);
                    b.sel_thread = Some(chat_id.clone());
                    b.cursors[2] = b.conversation_rows().len().saturating_sub(1);
                    b.col = Col::Thread;
                }
            }
        }
        Col::Thread => {
            // Enter on the topic list drills into that topic's asks; the
            // flat list and Topic mode keep the reply path below.
            if b.sel_thread.as_deref() == Some("asks") && b.asks_view == AsksView::Topics {
                if let Some(t) = b.asks_topics().get(b.cursors[2]) {
                    b.asks_view = AsksView::Topic(t.name.clone());
                    b.cursors[2] = 0;
                }
                return Ok(());
            }
            if let Some(sid) = b
                .sel_thread
                .clone()
                .and_then(|s| s.strip_prefix("you:").map(String::from))
            {
                b.toggle_you_band(&sid);
                return Ok(());
            }
            if let Some(sent) = selected_sent_row(b).filter(|r| text_of(r, "state") == "parked") {
                return submit_parked(view, sock, &sent).await;
            }
            let row = b
                .conversation_rows()
                .get(b.cursors[2])
                .map(|row| (**row).clone());
            if let Some(row) = row {
                super::messages_reply::open(view, row);
            }
        }
    }
    Ok(())
}

/// d on a chat-list or chat row: the session details modal. In the thread
/// column it opens on the other party.
fn open_detail(view: &mut View) {
    let key = {
        let Some(b) = view.messages_board.as_ref() else {
            return;
        };
        match b.col {
            Col::Tree => b.tree_rows().get(b.cursors[0]).and_then(tree_row_agent_key),
            Col::Chats => b.sel_agent.clone().and_then(|a| {
                b.chat_rows(&a).get(b.cursors[1]).and_then(|row| match row {
                    ChatRow::Thread { partner_key, .. } => Some(partner_key.clone()),
                    ChatRow::SystemEntry { .. } | ChatRow::YouThread { .. } => None,
                })
            }),
            Col::Thread => b
                .conversation_rows()
                .get(b.cursors[2])
                .and_then(|row| {
                    let me = b.sel_agent.as_deref().unwrap_or("");
                    let from = text_of(row, "from_key");
                    let to = text_of(row, "to_key");
                    Some(if from == me {
                        to.to_string()
                    } else {
                        from.to_string()
                    })
                })
                .filter(|k| !k.is_empty()),
        }
    };
    if let Some(key) = key {
        super::messages_detail::open(view, key);
    }
}

/// `m` (or the title's `...`): a one-row popup naming the thread's chat id.
fn open_chat_popup(view: &mut View) {
    let Some(b) = view.messages_board.as_ref() else {
        return;
    };
    let Some(sel) = b.sel_thread.as_deref() else {
        return;
    };
    let value = sel.to_string();
    let label = match sel.strip_prefix("channel:") {
        Some(scope) => format!("channel {scope}"),
        None => "chat".to_string(),
    };
    let rows = vec![PopupRow::Info { label, value }];
    let popup = Popup::new(rows, Anchor::Center)
        .title("conversation")
        .footer("esc close")
        .plain_body();
    if let Some(b) = view.messages_board.as_mut() {
        b.detail = Some(super::messages_detail::SessionDetail {
            popup,
            // A conversation popup carries no session key and never
            // receives a token answer: the empty key matches nothing.
            key: String::new(),
            tokens_pending: false,
        });
    }
}

/// `y` copies the selected bubble's fmail id; `Y` copies its whole body. On
/// a You thread it copies the typed message, or the typed-and-reply pair.
fn copy_bubble(view: &mut View, whole_body: bool) {
    let Some(b) = view.messages_board.as_ref() else {
        return;
    };
    if let Some(sid) = b.sel_thread.as_deref().and_then(|s| s.strip_prefix("you:")) {
        let items = b.you_items(sid);
        let Some(item) = items.get(b.cursors[2]) else {
            return;
        };
        let typed = text_of(item, "typed_text").to_string();
        let value = if whole_body {
            let reply = text_of(item, "reply_text");
            if reply.is_empty() {
                typed
            } else {
                format!("{typed}\n\n{reply}")
            }
        } else {
            typed
        };
        if !value.is_empty() {
            super::feed_detail::copy_value(view, value);
        }
        return;
    }
    // The last rung for a stuck message: its text, to paste by hand into
    // the recipient's session.
    if let Some(sent) =
        selected_sent_row(b).filter(|r| matches!(text_of(r, "state"), "parked" | "failed"))
    {
        let body = text_of(&sent, "body").to_string();
        if !body.is_empty() {
            super::feed_detail::copy_value(view, body);
        }
        return;
    }
    let row = b
        .conversation_rows()
        .get(b.cursors[2])
        .map(|row| (**row).clone());
    let Some(row) = row else {
        return;
    };
    let id = text_of(&row, "id").to_string();
    let body = text_of(&row, "body").to_string();
    let value = if whole_body { body } else { id };
    if value.is_empty() {
        return;
    }
    super::feed_detail::copy_value(view, value);
}

/// The line under a sent message: its delivery state, and for a stuck one
/// the cause and the keys that act on it. Submit or retry comes first; copy
/// and paste by hand is the last rung, offered once a retry failed too.
fn state_line(r: &Value) -> Option<(String, TextStyle)> {
    let to = match text_of(r, "to") {
        "" => "the recipient",
        to => to,
    };
    let reason = reason_words(text_of(r, "state_reason"), to);
    let failures = r.get("state_failures").and_then(Value::as_u64).unwrap_or(0);
    let delivered = if failures > 0 {
        "delivered on retry"
    } else {
        "delivered"
    };
    match text_of(r, "state") {
        "" => None,
        "accepted-new-turn" => Some((
            format!("{delivered}: {to} took it as a new turn"),
            TextStyle::Meta,
        )),
        "accepted-steer" => Some((
            format!("{delivered}: {to} read it mid-turn"),
            TextStyle::Meta,
        )),
        "parked" => Some(("parked \u{b7} enter submit".to_string(), TextStyle::Meta)),
        "failed" => {
            let cause = if reason.is_empty() {
                String::new()
            } else {
                format!(": {reason}")
            };
            // No-break spaces hold the keys on one line when the cause wraps.
            let (head, keys) = if failures > 1 {
                ("retry failed", " \u{b7} r retry \u{b7} y copy")
            } else {
                ("failed", " \u{b7} r retry")
            };
            let keys = keys.trim_start().replace(' ', "\u{a0}");
            Some((format!("{head}{cause} {keys}"), TextStyle::ERROR))
        }
        word => Some((word.to_string(), TextStyle::Meta)),
    }
}

/// A lane's failure reason in words. The lanes join their reason tokens
/// with `;`, so the first token with a phrase wins; an unknown token reads
/// with its hyphens as spaces.
fn reason_words(reason: &str, to: &str) -> String {
    let phrase = |token: &str| -> Option<String> {
        Some(match token {
            "no-pane-ref" => format!("{to} has no pane to type into"),
            "not-confirmed" => format!("{to} did not show it in a turn"),
            "no-recipient" => format!("no agent named {to} is registered"),
            "bus-only" => format!("{to} takes mail only, never typed text"),
            "attach-failed" => format!("could not attach to {to}'s pane"),
            "no-confirm-source" => format!("{to}'s harness cannot confirm a turn"),
            "io-error" => "the pane connection broke".to_string(),
            "unsafe-text" => "the text holds characters a pane cannot take".to_string(),
            "no-binary" => "the harness program is missing".to_string(),
            t if t.starts_with("mux-send-failed") => "the pane refused the text".to_string(),
            _ => return None,
        })
    };
    let tokens = || reason.split(';').map(str::trim).filter(|t| !t.is_empty());
    tokens()
        .find_map(phrase)
        .or_else(|| tokens().next().map(|t| t.replace('-', " ")))
        .unwrap_or_default()
}

/// The selected thread row when it is a message this agent sent, with its
/// delivery state: the target of r, enter-on-parked and the copy rung.
fn selected_sent_row(b: &MessagesBoard) -> Option<Value> {
    if b.sel_thread
        .as_deref()
        .is_some_and(|s| s.starts_with("you:"))
    {
        return None;
    }
    let mine = b.sel_agent.as_deref()?;
    let row = b
        .conversation_rows()
        .get(b.cursors[2])
        .map(|r| (**r).clone())?;
    (text_of(&row, "from_key") == mine).then_some(row)
}

/// Enter on a parked sent message: one Enter into the recipient's pane, so
/// the text already waiting there submits. A resend would type it twice.
async fn submit_parked(
    view: &mut View,
    sock: &mut (impl tokio::io::AsyncWrite + Unpin),
    row: &Value,
) -> Result<(), String> {
    let session = text_of(row, "to_key").to_string();
    let name = view
        .messages_board
        .as_ref()
        .map(|b| b.participant_name(&session))
        .unwrap_or_else(|| session.clone());
    let Some((pane, expected_identity)) =
        super::messages_reply::endpoint_pane(view, &name, &session)
    else {
        view.set_notice(format!(
            "submit: {name} has no pane on screen; open a portal first, or press y to copy the message"
        ));
        return Ok(());
    };
    let request_id = view.next_reply_request_id;
    view.next_reply_request_id = view.next_reply_request_id.wrapping_add(1).max(1);
    write_msg(
        sock,
        &ClientMsg::PaneInput(crate::proto::pane_input::PaneInputRequest {
            request_id,
            pane,
            expected_identity,
            bytes: b"\r".to_vec(),
        }),
    )
    .await
    .map_err(|e| format!("submit input send failed: {e}"))?;
    view.health.input(std::time::Instant::now());
    view.set_notice(format!(
        "submit sent to {name}; the state moves once its turn record holds the message"
    ));
    Ok(())
}

/// r on a failed sent message: run the live ladder again for the same
/// message id, off the input path, and report the result as a notice.
fn retry_selected(view: &mut View) {
    let Some(row) = view.messages_board.as_ref().and_then(selected_sent_row) else {
        return;
    };
    let state = text_of(&row, "state");
    if state != "failed" {
        view.set_notice(format!("r retries a failed message; this one is {state}"));
        return;
    }
    let id = text_of(&row, "id").to_string();
    let to = match text_of(&row, "to") {
        "" => "the recipient".to_string(),
        to => to.to_string(),
    };
    let tx = view.reply_notice_tx.clone();
    view.set_notice(format!("retrying {id}"));
    tokio::spawn(async move {
        let out = tokio::process::Command::new(crate::digest_overlay::fno_agent_bin())
            .args(["mail-threads", "retry", &id])
            .output()
            .await;
        let notice = match out {
            Ok(out) => retry_notice(&String::from_utf8_lossy(&out.stdout), &to),
            Err(e) => format!("retry could not run: {e}; press y to copy the message"),
        };
        if let Some(tx) = tx {
            let _ = tx.send(notice);
        }
    });
}

/// The notice for one retry answer: the state it reached, or the cause and
/// the next step when it failed again.
fn retry_notice(stdout: &str, to: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(stdout.trim()) else {
        return "retry gave no answer; press y to copy the message".to_string();
    };
    let reason = reason_words(text_of(&v, "reason"), to);
    match text_of(&v, "state") {
        "failed" => format!(
            "retry failed: {reason}. Next: r to try again, or y to copy it and paste it into the recipient's session"
        ),
        "refused" => format!("retry did not run: {reason}"),
        word => format!("retry: {word}"),
    }
}

/// The agent key a chat-list row resolves to, for the details modal.
fn tree_row_agent_key(row: &TreeRow) -> Option<String> {
    match row {
        TreeRow::Agent { key, .. } => Some(key.clone()),
        TreeRow::Asks { .. } | TreeRow::Channel(_) => None,
    }
}

/// Mouse: a tap selects; a tap on the row already selected acts like
/// Enter. The click map mirrors the paint's geometry (strip at row 0,
/// each column's header line at row 1).
pub(crate) async fn mouse(
    view: &mut View,
    rep: crate::mouse::MouseReport,
    sock: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<(), String> {
    if !matches!(
        rep.kind,
        crate::proto::MouseKind::Press(crate::proto::MouseButton::Left)
    ) {
        if matches!(rep.kind, MouseKind::WheelUp | MouseKind::WheelDown) {
            wheel(view, rep);
        }
        return Ok(());
    }
    view.region_owner = super::region_focus::RegionOwner::Board;
    if rep.row == 0 {
        // The bell keeps the tab bar's right seat, painted under this strip:
        // its click routes before the words act (R15).
        if bell::button_at(view, rep.row, rep.col) {
            if matches!(rep.kind, MouseKind::Press(MouseButton::Left)) {
                apply_hit(view, ChromeHit::Bell(bell::Hit::Toggle), sock).await?;
            }
            return Ok(());
        }
        // The strip row: only its words act (R15).
        for (start, w, view_switch) in view.top_row_spans() {
            if (rep.col as usize) >= start && (rep.col as usize) < start + w {
                apply_hit(view, ChromeHit::TopRow(view_switch), sock).await?;
            }
        }
        return Ok(());
    }
    if view
        .messages_board
        .as_ref()
        .is_some_and(|b| b.detail.is_some() || b.reply.is_some())
    {
        // Modals own the pointer; clicking outside dismisses a detail card.
        if let Some(d) = view.messages_board.as_ref().and_then(|b| b.detail.as_ref()) {
            if !d.popup.render(view.term).contains(rep.row, rep.col) {
                if let Some(b) = view.messages_board.as_mut() {
                    b.detail = None;
                }
            }
        }
        return Ok(());
    }
    let (tree_w, part_w) = split(view.term.1 as usize, &view.edge_sizes);
    let col = col_at(view, rep.col as usize);
    if let Some(b) = view.messages_board.as_mut() {
        b.col = col;
    }
    let body_h = (view.term.0 as usize).saturating_sub(3);
    if rep.row == 1 {
        // A strip's own labels switch tabs (items 5, 7 and 8); the thread
        // column's title affordances were handled above.
        let hit = |span: std::ops::Range<usize>, rel: usize| span.contains(&rel);
        if view.messages_board.is_none() {
            return Ok(());
        }
        match col {
            Col::Tree => {
                // The filter row: `a All · b Broadcasts` (item 5).
                let rel = rep.col as usize;
                let spans = tab_spans(1, &["All", "Broadcasts"], 4);
                if hit(spans[0].clone(), rel) {
                    if let Some(b) = view.messages_board.as_mut() {
                        b.filter = ListFilter::All;
                        b.cursors[0] = 0;
                    }
                } else if hit(spans[1].clone(), rel) {
                    if let Some(b) = view.messages_board.as_mut() {
                        b.filter = ListFilter::Broadcasts;
                        b.cursors[0] = 0;
                    }
                }
                return Ok(());
            }
            Col::Chats => {
                let rel = (rep.col as usize).saturating_sub(tree_w);
                let spans = tab_spans(0, &["Chats", "System", "Archive"], 0);
                let tab = if hit(spans[0].clone(), rel) {
                    Some(ChatTab::Chats)
                } else if hit(spans[1].clone(), rel) {
                    Some(ChatTab::System)
                } else if hit(spans[2].clone(), rel) {
                    Some(ChatTab::Archive)
                } else {
                    None
                };
                if let Some(tab) = tab {
                    if let Some(b) = view.messages_board.as_mut() {
                        b.col2 = tab;
                        b.cursors[1] = 0;
                    }
                }
                return Ok(());
            }
            Col::Thread => {}
        }
    }
    if rep.row == 2 && col == Col::Tree {
        // The All filter's tab strip: `Agents · <sort> | Archive` (item 5).
        let hit = |span: std::ops::Range<usize>, rel: usize| span.contains(&rel);
        let Some(board) = view.messages_board.as_ref() else {
            return Ok(());
        };
        if board.filter == ListFilter::All {
            let label = match board.sort_mode {
                SortMode::Last => "Agents · last",
                SortMode::Alpha => "Agents · a-z",
            };
            let spans = tab_spans(0, &[label, "Archive"], 1);
            let rel = rep.col as usize;
            if hit(spans[0].clone(), rel) {
                if let Some(b) = view.messages_board.as_mut() {
                    b.list_tab = ListTab::Agents;
                }
            } else if hit(spans[1].clone(), rel) {
                if let Some(b) = view.messages_board.as_mut() {
                    b.list_tab = ListTab::Archive;
                }
            }
            return Ok(());
        }
    }
    let index = match col {
        Col::Tree => {
            let Some(board) = view.messages_board.as_ref() else {
                return Ok(());
            };
            // Rows start after the column's own prefix lines (strips,
            // status, skeleton or not-read note, spacer), so the row index
            // reads off the painted line against that prefix.
            let rows_len = board.tree_rows().len();
            let lines = board.tree_column(tree_w);
            let start_line = lines.len().saturating_sub(rows_len);
            let (scroll, _) = column_rect(lines.len(), body_h, start_line + board.cursors[0]);
            (rep.row as usize)
                .checked_sub(1)
                .map(|i| i + scroll)
                .and_then(|line| line.checked_sub(start_line))
        }
        Col::Chats => {
            let Some(board) = view.messages_board.as_ref() else {
                return Ok(());
            };
            let rows_len = board.active_chat_rows().len();
            let lines = board.chats_column(part_w);
            let start_line = lines.len().saturating_sub(rows_len);
            let (scroll, _) = column_rect(lines.len(), body_h, start_line + board.cursors[1]);
            (rep.row as usize)
                .checked_sub(1)
                .map(|i| i + scroll)
                .and_then(|line| line.checked_sub(start_line))
        }
        Col::Thread => {
            let (tree_w, part_w) = split(view.term.1 as usize, &view.edge_sizes);
            let thread_w = (view.term.1 as usize).saturating_sub(tree_w + part_w);
            let Some(board) = view.messages_board.as_ref() else {
                return Ok(());
            };
            if rep.row == 1 {
                // The title line: the name and [i] open the detail modal,
                // ... opens the chat-id popup (item 10).
                let title = board.thread_title();
                let rel = (rep.col as usize).saturating_sub(tree_w + part_w);
                let name_len = title.text.find("  [i]").unwrap_or(title.text.len());
                let at = |span: std::ops::Range<usize>| span.contains(&rel);
                if at(0..name_len) || at(name_len + 2..name_len + 5) {
                    open_detail(view);
                    return Ok(());
                }
                if at(name_len + 7..name_len + 10) {
                    open_chat_popup(view);
                }
                return Ok(());
            }
            let main_w = thread_w.saturating_sub(board.side_w(thread_w));
            if (rep.col as usize) >= tree_w + part_w + main_w {
                return Ok(());
            }
            let (lines, owners) = board.thread_lines(main_w);
            let follow = lines
                .iter()
                .rposition(|line| line.band)
                .unwrap_or_else(|| lines.len().saturating_sub(1));
            let painted_body_h = (view.term.0 as usize).saturating_sub(2);
            let (start, _) = column_rect(lines.len(), painted_body_h, follow);
            (rep.row as usize)
                .checked_sub(1)
                .map(|i| i + start)
                .and_then(|line| owners.get(line).copied().flatten())
        }
    };
    let Some(b) = view.messages_board.as_mut() else {
        return Ok(());
    };
    let in_range = match col {
        Col::Tree => index.is_some_and(|i| i < b.tree_rows().len()),
        Col::Chats => index.is_some_and(|i| i < b.active_chat_rows().len()),
        Col::Thread => index.is_some_and(|i| i < thread_len(b)),
    };
    if !in_range {
        return Ok(());
    }
    let i = index.unwrap_or(0);
    let slot = match col {
        Col::Tree => 0,
        Col::Chats => 1,
        Col::Thread => 2,
    };
    if col == Col::Thread {
        let row = b.conversation_rows().get(i).map(|row| (**row).clone());
        b.cursors[2] = i;
        if let Some(row) = row {
            // A bubble tap selects and copies its fmail id (AC18-HP); the
            // reply composer opens from Enter, never a tap.
            let id = text_of(&row, "id").to_string();
            if !id.is_empty() {
                super::feed_detail::copy_value(view, id);
            }
        }
        return Ok(());
    }
    if b.cursors[slot] != i {
        b.cursors[slot] = i;
        return Ok(());
    }
    act(view, sock).await
}

/// The column under a pointer x: the click map and the wheel share it, so
/// the two can never disagree on the split.
fn col_at(view: &View, x: usize) -> Col {
    let (tree_w, part_w) = split(view.term.1 as usize, &view.edge_sizes);
    if x < tree_w {
        Col::Tree
    } else if x < tree_w + part_w {
        Col::Chats
    } else {
        Col::Thread
    }
}

/// The wheel steps the pointer column's cursor three rows a tick (the file
/// viewer's WHEEL_ROWS); the paint follows the cursor, so the column
/// scrolls. Focus stays put: a scroll is not a click, and the sideline's
/// own wheel arm never moves it either. The detail modal's popup owns the
/// wheel over itself (the keys modal's rule); the reply dock takes none.
/// The asks views need no arm of their own: their rows are the Thread
/// column's.
fn wheel(view: &mut View, rep: crate::mouse::MouseReport) {
    const WHEEL_ROWS: usize = 3;
    let down = matches!(rep.kind, MouseKind::WheelDown);
    // Resolved before the board borrow starts: col_at takes the whole
    // &View, and a call cannot borrow against the live as_mut() the way a
    // direct field read can.
    let col = col_at(view, rep.col as usize);
    let Some(b) = view.messages_board.as_mut() else {
        return;
    };
    if b.reply.is_some() {
        return;
    }
    if b.detail
        .as_ref()
        .is_some_and(|d| d.popup.render(view.term).contains(rep.row, rep.col))
    {
        if let Some(d) = b.detail.as_mut() {
            let delta = if down {
                WHEEL_ROWS as isize
            } else {
                -(WHEEL_ROWS as isize)
            };
            d.popup.scroll_by(delta);
        }
        return;
    }
    if b.detail.is_some() {
        return;
    }
    let len = column_len(b, col);
    let cur = match col {
        Col::Tree => &mut b.cursors[0],
        Col::Chats => &mut b.cursors[1],
        Col::Thread => &mut b.cursors[2],
    };
    *cur = if down {
        (*cur + WHEEL_ROWS).min(len.saturating_sub(1))
    } else {
        cur.saturating_sub(WHEEL_ROWS)
    };
}

#[cfg(test)]
#[path = "tests/messages_fixture.rs"]
mod fixtures;

#[cfg(test)]
mod refresh_policy {
    use super::read_due;
    use std::time::Duration;

    const A: (usize, u64, u64) = (1, 10, 100);
    const B: (usize, u64, u64) = (2, 20, 200);

    #[test]
    fn a_transcript_only_move_reads_once_a_minute() {
        let now = Some((A, B));
        let polls: Vec<bool> = (0..13u64)
            .map(|i| {
                read_due(
                    false,
                    now.as_ref(),
                    Some(A),
                    Some(A),
                    Some(Duration::from_secs(i * 5)),
                )
            })
            .collect();
        assert_eq!(polls.iter().filter(|due| **due).count(), 1);
        assert_eq!(polls.last(), Some(&true), "the read lands at the 60s poll");
    }

    #[test]
    fn a_chats_move_reads_at_once_and_a_still_store_never_does() {
        let moved = Some((B, A));
        assert!(read_due(
            false,
            moved.as_ref(),
            Some(A),
            Some(A),
            Some(Duration::ZERO)
        ));
        let still = Some((A, A));
        assert!(!read_due(false, still.as_ref(), Some(A), Some(A), None));
        assert!(read_due(true, still.as_ref(), Some(A), Some(A), None));
    }
}

fn board_now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}
