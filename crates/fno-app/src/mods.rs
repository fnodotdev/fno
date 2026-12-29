//! Mods mode: the mods and layouts `fno config plugin ls --json`
//! lists, split into what you have (Installed) and what you could add
//! (Available), each with its preview image and rendered recipe, plus an
//! install row and the published gallery. A panel shows state, never a
//! toggle: an installed row carries a check, and the detail pane holds
//! Install, or Turn off and Uninstall. Turn off switches the mod off;
//! Uninstall removes the whole pack. The mux settings tab reads the same feed through
//! `plugins_feed`, so both hosts show one list.
//!
//! Reads, switches and pane launches run on one `fno-app-plugins` thread
//! and land through a reply channel, like the board poll. Install and open
//! run in a mux pane split beside the focused pane of the attached session,
//! so the consent card and its prompt stay the CLI's: the app never installs
//! on its own.

mod claude;
mod harness;
mod layouts;
mod switches;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};

use gpui::{div, img, prelude::*, px, rgb, Context, Div, ElementId, ObjectFit, Stateful};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::keys::Key;
use super::palette::Palette;
use super::ui::{self, Button, Edit, LineField, Role};
use super::window::{Action, MainView, Root};
use fno::app_api::client::node_detail::backlog_md::md_lines;
use fno::app_api::plugins_feed::{self as feed, Component, Published, ReadFailed, Shipped};
use fno_proto::pack::{Block as DeclaredBlock, View};

const MAX_URL: usize = 512;
const URL_HINT: &str = "https://github.com/owner/repo";
/// The tallest a preview draws, and the height held while it decodes: 16:9 at the widest.
const PREVIEW_RESERVE: f32 = 270.0;
/// The widest the preview draws, in logical pixels.
const PREVIEW_MAX: f32 = 480.0;

type Rows = Vec<(String, Component)>;

/// Work for the plugins thread.
pub(super) enum Ask {
    Claude(claude::Work),
    /// The installed list, asked for `project` when one is named: the read
    /// runs with the project as the child's cwd.
    Installed {
        project: Option<PathBuf>,
    },
    /// A pack this Mac has not installed, offered under Available (AC11-HP).
    ShippedPacks,
    Gallery,
    Recipe(String),
    /// Read and parse the view file at `path` (the selected mod's declared,
    /// resolved view path).
    View(String),
    Switch(String, bool),
    /// Write `target`'s project switch in `dir`: `Some(on)` sets the
    /// entry, `None` removes it so the machine switch decides again.
    ProjectSwitch {
        target: String,
        on: Option<bool>,
        dir: PathBuf,
    },
    /// Uninstall a pack through `fno config plugin remove`.
    Remove(String),
    /// Run `fno config plugin <args>` in a pane split beside `anchor` on
    /// `server`, and wait for the launcher to answer.
    Pane {
        args: Vec<String>,
        what: String,
        anchor: u64,
        server: String,
    },
    /// Graft `target`'s layout at `anchor`, or (`new_tab`) at a fresh tab's
    /// pane, through `fno mux layout graft --layout`. `dir` is the focused
    /// project's folder: the graft's switch check reads it.
    Layout {
        target: String,
        anchor: u64,
        server: String,
        new_tab: bool,
        dir: Option<PathBuf>,
    },
    /// Turn a shipped pack on through `config plugin activate <dir>`.
    Activate {
        pack_id: String,
        dir: String,
    },
}

/// What the plugins thread read or did.
pub(super) enum Reply {
    Claude(claude::Answer),
    /// The installed list and the project the read ran in, so a reply from
    /// a folder the operator left never paints.
    Installed(Option<PathBuf>, Result<feed::Installed, ReadFailed>),
    Gallery(Result<Vec<Published>, ReadFailed>),
    Recipe(String, Result<String, ReadFailed>),
    View(String, Result<View, ReadFailed>),
    Switched(String, bool, Result<(), ReadFailed>),
    ProjectSwitched(String, Option<bool>, Result<(), ReadFailed>),
    Removed(String, Result<(), ReadFailed>),
    Paned(String, Result<(), ReadFailed>),
    Layout(String, Result<Vec<String>, ReadFailed>),
    ShippedPacks(Result<Vec<Shipped>, ReadFailed>),
    Activated(String, Result<(), ReadFailed>),
}

/// What a reply asks of the window: a notice, and whether to show the
/// terminal where a new pane opened.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Landed {
    pub(super) notice: Option<String>,
    /// The notice reports a failure: it paints in the error color.
    pub(super) failed: bool,
    pub(super) terminal: bool,
}

/// Start the plugins thread. It ends when the page drops its sender.
pub(super) fn start() -> std::io::Result<(Sender<Ask>, UnboundedReceiver<Reply>)> {
    let (asks, ask_rx) = channel::<Ask>();
    let (out, replies) = unbounded_channel();
    std::thread::Builder::new()
        .name("fno-app-plugins".into())
        .spawn(move || {
            for ask in ask_rx {
                let reply = match ask {
                    // Each harness call runs on its own thread, so a slow one
                    // holds neither the others nor the mod reads.
                    Ask::Claude(work) => {
                        let sender = out.clone();
                        let failed = work.clone();
                        let started = std::thread::Builder::new()
                            .name("fno-app-harness".into())
                            .spawn(move || {
                                // A failed send means the page is gone.
                                drop(sender.send(Reply::Claude(claude::perform(work))));
                            });
                        match started {
                            Ok(_) => continue,
                            Err(e) => Reply::Claude(claude::start_failed(failed, e.to_string())),
                        }
                    }
                    Ask::Installed { project } => {
                        let read = match project.as_deref() {
                            Some(dir) => feed::fno_read_json_in(&feed::LS, dir),
                            None => feed::fno_read_json(&feed::LS),
                        };
                        Reply::Installed(project, feed::parse_installed(read))
                    }
                    Ask::Gallery => Reply::Gallery(feed::read_gallery()),
                    Ask::Recipe(path) => {
                        let text =
                            std::fs::read_to_string(&path).map_err(|e| ReadFailed(e.to_string()));
                        Reply::Recipe(path, text)
                    }
                    Ask::View(path) => {
                        let view = std::fs::read_to_string(&path)
                            .map_err(|e| ReadFailed(e.to_string()))
                            .and_then(|text| {
                                serde_json::from_str::<View>(&text)
                                    .map_err(|e| ReadFailed(e.to_string()))
                            })
                            .map(|mut view| {
                                feed::fill_live(&mut view);
                                view
                            });
                        Reply::View(path, view)
                    }
                    Ask::Switch(target, on) => {
                        let done = feed::switch(&target, on);
                        Reply::Switched(target, on, done)
                    }
                    Ask::ProjectSwitch { target, on, dir } => {
                        let done = switches::write(&target, on, &dir);
                        Reply::ProjectSwitched(target, on, done)
                    }
                    Ask::Remove(pack) => {
                        let done = feed::remove(&pack);
                        Reply::Removed(pack, done)
                    }
                    Ask::Pane {
                        args,
                        what,
                        anchor,
                        server,
                    } => {
                        let words: Vec<&str> = args.iter().map(String::as_str).collect();
                        let done = feed::run_in_pane(&words, &what, anchor, Some(&server));
                        Reply::Paned(what, done)
                    }
                    Ask::Layout {
                        target,
                        anchor,
                        server,
                        new_tab,
                        dir,
                    } => {
                        let done =
                            layouts::apply(&target, anchor, &server, new_tab, dir.as_deref());
                        Reply::Layout(target, done)
                    }
                    Ask::ShippedPacks => {
                        Reply::ShippedPacks(feed::parse_shipped(feed::fno_read_json(&feed::LS)))
                    }
                    Ask::Activate { pack_id, dir } => {
                        Reply::Activated(pack_id, feed::activate(&dir))
                    }
                };
                if out.send(reply).is_err() {
                    return;
                }
            }
        })?;
    Ok((asks, replies))
}

#[derive(Debug, Default, PartialEq)]
enum Gallery {
    #[default]
    Idle,
    Reading,
    Done(Result<Vec<Published>, ReadFailed>),
}

/// A click in the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Act {
    Claude(claude::Click),
    Select(String),
    /// Turn `pack/mod` on (`true`) or off (`false`).
    Set(String, bool),
    /// The project switch: set it (`Some(on)`) or remove the entry so the
    /// machine switch decides again (`None`).
    Project(String, Option<bool>),
    /// Uninstall the pack: its tree and its record go.
    Uninstall(String),
    Confirm,
    /// Close the URL field; an armed confirm stays.
    CancelUrl,
    /// Drop the armed confirm; the URL field stays.
    CancelConfirm,
    /// Show `pack/mod` in a pane through `fno config plugin open`.
    Open(String),
    Install,
    Browse,
    /// A gallery row: open the URL field holding its URL.
    Pick(String),
    Submit,
    /// Apply `pack/id`'s layout: beside the focused pane, or (`true`) in a
    /// new tab.
    Layout(String, bool),
    /// Turn a shipped pack on: `(pack_id, dir)`.
    Activate(String, String),
}

/// The stable control id a click's [`Act`] ships to the usage events arm
/// (`fno::ui_usage`). One constant per control, never a label.
fn click_id(act: &Act) -> &'static str {
    match act {
        Act::Claude(_) => "mod_claude",
        Act::Select(_) => "mod_select",
        Act::Set(_, true) => "mod_add",
        Act::Set(_, false) => "mod_off",
        Act::Project(_, Some(true)) => "mod_project_on",
        Act::Project(_, Some(false)) => "mod_project_off",
        Act::Project(_, None) => "mod_project_machine",
        Act::Uninstall(_) => "mod_remove",
        Act::Confirm => "mod_confirm",
        Act::CancelUrl => "mod_cancel_url",
        Act::CancelConfirm => "mod_cancel_confirm",
        Act::Open(_) => "mod_open",
        Act::Install => "mod_install",
        Act::Browse => "mod_browse",
        Act::Pick(_) => "mod_pick",
        Act::Submit => "mod_submit",
        Act::Layout(_, false) => "mod_layout_add",
        Act::Layout(_, true) => "mod_layout_tab",
        Act::Activate(..) => "mod_activate",
    }
}

/// The page state: the last good rows, the last failed read, the selection
/// and its recipe, the open URL field, an armed code-mod confirm, the
/// switches still out and the install pane being watched.
#[derive(Default)]
pub(super) struct Page {
    claude: claude::Page,
    rows: Rows,
    error: Option<ReadFailed>,
    /// What the last good read named as ignored or unparsable (AC14),
    /// painted under the installed header.
    notes: Vec<String>,
    read: bool,
    reading: bool,
    /// The folder the rows answer: the focused workspace. A read asked for
    /// another folder never paints, and a switch re-asks the current one.
    focused: Option<PathBuf>,
    gallery: Gallery,
    selected: Option<String>,
    recipe: Option<(String, Result<String, ReadFailed>)>,
    view: Option<(String, Result<View, ReadFailed>)>,
    confirm: Option<String>,
    url: Option<LineField>,
    /// Targets whose switch the plugins thread has not answered yet.
    pending: HashSet<String>,
    watch: Watch,
    asks: Option<Sender<Ask>>,
    /// The session panel's view mod cards, by view path: `None` while the
    /// read is out.
    panel: HashMap<String, Option<Result<View, ReadFailed>>>,
    /// Packs this Mac has not installed, offered under Available (AC11-HP).
    shipped: Vec<Shipped>,
    shipped_error: Option<ReadFailed>,
}

/// The install pane, followed so the list re-reads when it closes.
#[derive(Debug, Default, PartialEq, Eq)]
enum Watch {
    #[default]
    Idle,
    /// An install was asked for; the panes the layout held before it.
    Awaiting(Vec<u64>),
    /// The install pane appeared; the list reads when it leaves the layout.
    Watching(u64),
}

fn target(pack: &str, c: &Component) -> String {
    format!("{pack}/{}", c.id)
}

fn native(c: &Component) -> bool {
    c.kind == "native"
}

/// A layout row, not a mod: `ls --json` gives a layout no `kind`.
fn is_layout(c: &Component) -> bool {
    c.kind.is_empty()
}

fn project_decides(c: &Component) -> bool {
    c.decided_by.as_deref() == Some("project")
}

/// What you have: built in, on here, or on for this Mac. Everything else is
/// Available.
fn installed(c: &Component) -> bool {
    native(c) || c.enabled || c.enabled_machine == Some(true)
}

/// The row's kind tag in plain words. "Runs code" is the one that changes
/// what adding the mod does to your machine.
fn kind_words(c: &Component) -> &'static str {
    match c.kind.as_str() {
        "native" => "Built in",
        _ if c.runs_code => "Runs code",
        "feed" => "Table",
        "run" => "Command",
        "view" => "View",
        _ => "Layout",
    }
}

/// What the Open button does for a mod that has a view to show. A native mod
/// opens in the app where the app has the view, and says where else.
fn native_open(target: &str) -> Action {
    match target.rsplit('/').next() {
        Some("backlog-board") => Action::Show(MainView::Orchestration),
        _ => Action::Notice("Open this view from the mux menu".into()),
    }
}

/// An enabled feed or command mod has a pane to show.
fn can_open(c: &Component) -> bool {
    native(c) || c.enabled && (c.kind == "feed" || c.kind == "run")
}

impl Page {
    pub(super) fn new(asks: Sender<Ask>) -> Page {
        Page {
            asks: Some(asks),
            ..Page::default()
        }
    }

    fn ask(&self, ask: Ask) -> bool {
        self.asks.as_ref().is_some_and(|a| a.send(ask).is_ok())
    }

    /// Installed, enabled view mods as `(target, title)`: what the session
    /// panel's "+ panel" row offers.
    pub(super) fn view_mods(&self) -> Vec<(String, String)> {
        self.rows
            .iter()
            .filter(|(_, c)| c.enabled && c.view.as_deref().is_some_and(|v| !v.is_empty()))
            .map(|(p, c)| (target(p, c), c.title.clone()))
            .collect()
    }

    /// Ask once for the view a panel card shows, reading the installed
    /// rows first when no read has landed.
    pub(super) fn want_panel_view(&mut self, want: &str) {
        if !self.read {
            self.read();
            return;
        }
        let path = self
            .rows
            .iter()
            .find(|(p, c)| target(p, c) == want)
            .and_then(|(_, c)| c.view.clone())
            .filter(|v| !v.is_empty());
        let Some(path) = path else { return };
        if !self.panel.contains_key(&path) && self.ask(Ask::View(path.clone())) {
            self.panel.insert(path, None);
        }
    }

    /// A panel card's title and view; no view while its read is out.
    pub(super) fn panel_view(
        &self,
        want: &str,
    ) -> (Option<String>, Option<Result<&View, ReadFailed>>) {
        let Some((_, c)) = self.rows.iter().find(|(p, c)| target(p, c) == want) else {
            let gone = self
                .read
                .then(|| Err(ReadFailed("not installed".to_string())));
            return (None, gone);
        };
        let view = c
            .view
            .as_ref()
            .and_then(|path| self.panel.get(path))
            .and_then(Option::as_ref)
            .map(|r| r.as_ref().map_err(Clone::clone));
        (Some(c.title.clone()), view)
    }

    /// Read the installed rows for the focused workspace, unless a read is
    /// already out.
    pub(super) fn read(&mut self) {
        if !self.reading
            && self.ask(Ask::Installed {
                project: self.focused.clone(),
            })
        {
            self.reading = true;
            self.ask(Ask::ShippedPacks);
        }
    }

    /// The focused workspace moved: point the page at the new folder and
    /// re-read. A read already out for the old folder lands stale and is
    /// dropped by [`Page::apply`], so no rows from a folder the operator
    /// left ever paint.
    pub(super) fn follow(&mut self, focused: Option<PathBuf>) {
        if self.focused != focused {
            self.focused = focused;
            self.read();
        }
    }

    fn can_show_everything_in_use(&self) -> bool {
        self.read
            && self.error.is_none()
            && self.gallery == Gallery::Idle
            && self.shipped.is_empty()
    }

    /// The installed list landed. A reply for a folder the operator left is
    /// dropped and the focused one is asked again.
    fn installed_landed(
        &mut self,
        project: Option<PathBuf>,
        read: Result<feed::Installed, ReadFailed>,
    ) {
        self.reading = false;
        if project != self.focused {
            self.read();
            return;
        }
        self.read = true;
        match read {
            Ok(list) => {
                self.rows = list.rows;
                self.notes = list.notes;
                self.error = None;
            }
            // The last good rows stay under the failed read's line.
            Err(e) => self.error = Some(e),
        }
    }

    /// Store what the plugins thread sent.
    pub(super) fn apply(&mut self, reply: Reply) -> Landed {
        let mut landed = Landed::default();
        match reply {
            Reply::Claude(answer) => {
                self.claude.apply(answer);
            }
            Reply::Installed(project, read) => self.installed_landed(project, read),
            Reply::Gallery(read) => self.gallery = Gallery::Done(read),
            Reply::Recipe(path, text) => {
                // A reply for a row the user already left is dropped.
                if self.selected_component().is_some_and(|c| c.recipe == path) {
                    self.recipe = Some((path, text));
                }
            }
            Reply::View(path, view) => {
                if let Some(slot) = self.panel.get_mut(&path) {
                    *slot = Some(view.clone());
                }
                // Same drop rule as the recipe: a reply for a row the user
                // already left is dropped.
                if self
                    .selected_component()
                    .is_some_and(|c| c.view.as_deref() == Some(path.as_str()))
                {
                    self.view = Some((path, view));
                }
            }
            Reply::Switched(target, on, done) => {
                self.pending.remove(&target);
                self.read();
                landed.failed = done.is_err();
                landed.notice = Some(match done {
                    Ok(()) => format!("{target} {}", if on { "added" } else { "removed" }),
                    Err(e) => e.0,
                });
            }
            Reply::ProjectSwitched(target, asked, done) => {
                self.pending.remove(&target);
                self.read();
                landed.failed = done.is_err();
                landed.notice = Some(switches::notice(&target, asked, &done));
            }
            Reply::Removed(pack, done) => {
                self.pending.remove(&pack);
                self.read();
                landed.failed = done.is_err();
                landed.notice = Some(match done {
                    Ok(()) => format!("{pack} uninstalled"),
                    Err(e) => e.0,
                });
            }
            Reply::Paned(what, Ok(())) => {
                landed.notice = Some(format!("{what} opened in a pane"));
                landed.terminal = true;
            }
            Reply::Paned(_, Err(e)) => {
                self.watch = Watch::Idle;
                landed.failed = true;
                landed.notice = Some(e.0);
            }
            Reply::Layout(target, done) => {
                self.pending.remove(&target);
                landed.failed = done.is_err();
                landed.terminal = done.is_ok();
                landed.notice = Some(match done {
                    Ok(fallbacks) if fallbacks.is_empty() => format!("{target} applied"),
                    Ok(fallbacks) => format!("{target} applied; {}", fallbacks.join(", ")),
                    Err(e) => e.0,
                });
            }
            Reply::ShippedPacks(read) => match read {
                Ok(rows) => {
                    self.shipped = rows;
                    self.shipped_error = None;
                }
                Err(e) => self.shipped_error = Some(e),
            },
            Reply::Activated(pack_id, done) => {
                self.pending.remove(&pack_id);
                landed.failed = done.is_err();
                if done.is_ok() {
                    self.read();
                }
                landed.notice = Some(match done {
                    Ok(()) => format!("{pack_id} activated"),
                    Err(e) => e.0,
                });
            }
        }
        landed
    }

    /// The layout's panes changed: follow an install pane from its first
    /// frame to its exit, and read the list once when it leaves.
    pub(super) fn layout(&mut self, panes: &[u64]) {
        match &self.watch {
            Watch::Awaiting(before) => {
                if let Some(new) = panes.iter().find(|p| !before.contains(p)) {
                    self.watch = Watch::Watching(*new);
                }
            }
            Watch::Watching(id) if !panes.contains(id) => {
                self.watch = Watch::Idle;
                self.read();
            }
            _ => {}
        }
    }

    /// The rows in the order the list shows them: Installed, then Available.
    fn order(&self) -> Vec<usize> {
        let side = |yes: bool| {
            self.rows
                .iter()
                .enumerate()
                .filter(move |(_, (_, c))| installed(c) == yes)
                .map(|(i, _)| i)
        };
        side(true).chain(side(false)).collect()
    }

    /// The selected row's target and what a Space press does: Add (`true`)
    /// or Remove (`false`). A built-in mod has neither. The press flips
    /// this Mac's switch; the shown state stays the project's answer.
    fn selected_action(&self) -> Option<(String, bool)> {
        let c = self.selected_component().filter(|c| !native(c))?;
        let machine_on = c.enabled_machine.unwrap_or(c.enabled);
        Some((self.selected.clone()?, !machine_on))
    }

    /// The selected row's target when it can show a pane.
    fn selected_open(&self) -> Option<String> {
        self.selected_component().filter(|c| can_open(c))?;
        self.selected.clone()
    }

    /// Move the selection one row, stopping at either end, and fetch its
    /// recipe.
    fn step(&mut self, down: bool) {
        let order = self.order();
        let at = self.selected.as_deref().and_then(|want| {
            order
                .iter()
                .position(|&i| self.rows.get(i).is_some_and(|(p, c)| target(p, c) == want))
        });
        let to = match (at, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1).min(order.len().saturating_sub(1)),
            (Some(i), false) => i.saturating_sub(1),
        };
        let row = order.get(to).and_then(|&i| self.rows.get(i));
        if let Some(want) = row.map(|(p, c)| target(p, c)) {
            if self.selected.as_deref() != Some(want.as_str()) {
                self.select(want);
            }
        }
    }

    fn selected_component(&self) -> Option<&Component> {
        let want = self.selected.as_deref()?;
        self.rows
            .iter()
            .find(|(p, c)| target(p, c) == want)
            .map(|(_, c)| c)
    }

    fn select(&mut self, want: String) {
        self.recipe = None;
        self.view = None;
        self.selected = Some(want);
        let chosen = self.selected_component();
        if let Some(path) = chosen.map(|c| c.recipe.clone()) {
            if !path.is_empty() {
                self.ask(Ask::Recipe(path));
            }
        }
        if let Some(path) = chosen.and_then(|c| c.view.clone()) {
            if !path.is_empty() {
                self.ask(Ask::View(path));
            }
        }
    }

    /// An Install or Turn off press. Installing a code mod arms a confirm and runs
    /// nothing. A press on a mod whose answer is still out does nothing.
    fn press(&mut self, want: String, on: bool) {
        if self.pending.contains(&want) {
            return;
        }
        let code = self
            .rows
            .iter()
            .any(|(p, c)| target(p, c) == want && c.runs_code);
        if on && code {
            self.confirm = Some(want);
        } else {
            self.set(want, on);
        }
    }

    /// Apply `target`'s layout at `anchor` on `server`, unless it is already
    /// out.
    fn apply_layout(&mut self, target: String, anchor: u64, server: String, new_tab: bool) {
        if self.pending.contains(&target) {
            return;
        }
        if self.ask(Ask::Layout {
            target: target.clone(),
            anchor,
            server,
            new_tab,
            dir: self.focused.clone(),
        }) {
            self.pending.insert(target);
        }
    }

    /// Turn a shipped pack on, unless it is already out.
    fn activate(&mut self, pack_id: String, dir: String) {
        if self.pending.contains(&pack_id) {
            return;
        }
        if self.ask(Ask::Activate {
            pack_id: pack_id.clone(),
            dir,
        }) {
            self.pending.insert(pack_id);
        }
    }

    fn set(&mut self, want: String, on: bool) {
        if self.ask(Ask::Switch(want.clone(), on)) {
            self.pending.insert(want);
        }
    }

    /// The lines the armed confirm shows: the argv and the short commit.
    fn confirm_lines(&self) -> Option<(String, Vec<String>)> {
        let want = self.confirm.as_deref()?;
        let (pack, c) = self.rows.iter().find(|(p, c)| target(p, c) == want)?;
        let argv = c.run.as_deref().map(feed::shell_words).unwrap_or_default();
        let mut lines = vec![format!("Runs code: {argv}")];
        if !c.commit.is_empty() {
            lines.push(format!(
                "From commit {}",
                c.commit.get(..12).unwrap_or(&c.commit)
            ));
        }
        Some((target(pack, c), lines))
    }

    /// The URL to install: none when the field is empty or starts with `-`.
    fn url_to_install(&self) -> Option<String> {
        let url = self
            .url
            .as_ref()
            .map(|f| f.text())
            .unwrap_or_default()
            .trim();
        (!url.is_empty() && !url.starts_with('-')).then(|| url.to_string())
    }

    /// A key while the URL field is open. Text keys never leave this page.
    pub(super) fn edit(&mut self, key: &str, text: Option<&str>) -> Edit {
        self.url
            .as_mut()
            .map_or(Edit::Typed, |field| field.edit(key, text))
    }
}

/// A click: switch, select, ask for a read, or run an install or open in a
/// pane beside the focused one. The window shows that pane once the launcher
/// says it exists.
pub(super) fn act(root: &mut Root, act: Act, cx: &mut Context<Root>) {
    fno::ui_usage::click("app", click_id(&act));
    match act {
        Act::Claude(click) => claude::act(root, click),
        Act::Select(t) => root.ext.select(t),
        Act::Set(t, on) => root.ext.press(t, on),
        Act::Project(t, on) => switches::press(&mut root.ext, t, on),
        Act::Uninstall(pack) => {
            if !root.ext.pending.contains(&pack) && root.ext.ask(Ask::Remove(pack.clone())) {
                root.ext.pending.insert(pack);
            }
        }
        Act::Confirm => {
            if let Some(t) = root.ext.confirm.take() {
                root.ext.set(t, true);
            }
        }
        Act::CancelUrl => root.ext.url = None,
        Act::CancelConfirm => root.ext.confirm = None,
        Act::Open(t)
            if root
                .ext
                .rows
                .iter()
                .any(|(p, c)| target(p, c) == t && native(c)) =>
        {
            root.act(native_open(&t), cx)
        }
        Act::Open(t) => pane(root, vec!["open".into(), t.clone()], t, false),
        Act::Install => root
            .ext
            .url
            .get_or_insert_with(|| LineField::new(MAX_URL))
            .clear(),
        Act::Browse => {
            if root.ext.ask(Ask::Gallery) {
                root.ext.gallery = Gallery::Reading;
            }
        }
        Act::Pick(install) => {
            let url = install.rsplit(' ').next().unwrap_or_default();
            root.ext.url = Some(LineField::seeded(url, MAX_URL));
        }
        Act::Submit => match root.ext.url_to_install() {
            Some(url) => {
                root.ext.url = None;
                let what = format!("Install {url}");
                pane(root, vec!["install".into(), url], what, true);
            }
            None => return root.say("Type a git URL".into(), cx),
        },
        Act::Layout(target, new_tab) => {
            let (anchor, server) = (root.layout.focus, root.session.clone());
            root.ext.apply_layout(target, anchor, server, new_tab);
        }
        Act::Activate(pack_id, dir) => {
            root.ext.activate(pack_id, dir);
        }
    }
    cx.notify();
}

/// Ask the plugins thread for a pane beside the focused one. An install
/// also arms the watch that re-reads the list when its pane closes.
fn pane(root: &mut Root, args: Vec<String>, what: String, install: bool) {
    let before: Vec<u64> = root.layout.panes.iter().map(|(id, _)| *id).collect();
    let ask = Ask::Pane {
        args,
        what,
        anchor: root.layout.focus,
        server: root.session.clone(),
    };
    if root.ext.ask(ask) && install {
        root.ext.watch = Watch::Awaiting(before);
    }
}

/// A key in the view. True when the page took it.
pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) -> bool {
    if root.ext.claude.section != 0 {
        return claude::key(root, key, cx);
    }
    if root.ext.url.is_some() {
        let text = key.key_char.filter(|_| !key.ctrl && !key.cmd);
        match root.ext.edit(key.key, text) {
            Edit::Close => act(root, Act::CancelUrl, cx),
            Edit::Submit => act(root, Act::Submit, cx),
            Edit::Typed => cx.notify(),
        }
        return true;
    }
    if key.ctrl || key.cmd {
        return false;
    }
    let page = &mut root.ext;
    match key.key {
        "escape" if page.confirm.is_some() => act(root, Act::CancelConfirm, cx),
        "enter" if page.confirm.is_some() => act(root, Act::Confirm, cx),
        "up" | "down" => {
            page.step(key.key == "down");
            cx.notify();
        }
        "space" => match page.selected_action() {
            Some((want, on)) => act(root, Act::Set(want, on), cx),
            None => return false,
        },
        "o" => match page.selected_open() {
            Some(want) => act(root, Act::Open(want), cx),
            None => return false,
        },
        "i" => act(root, Act::Install, cx),
        _ => return false,
    }
    true
}

/// A paste while the view shows goes to the URL field, or nowhere.
pub(super) fn paste(root: &mut Root, text: &str, cx: &mut Context<Root>) {
    if root.ext.claude.section == 1 {
        root.ext.claude.install.edit("", Some(text));
        cx.notify();
        return;
    }
    if root.ext.url.is_some() {
        root.ext.edit("", Some(text));
        cx.notify();
    }
}

fn named(prefix: &'static str, i: usize) -> ElementId {
    ElementId::NamedInteger(prefix.into(), i as u64)
}

/// A click handler that runs `on` through [`act`].
fn on(
    on: Act,
    cx: &mut Context<Root>,
) -> Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static> {
    Box::new(cx.listener(move |root, _, _, cx| act(root, on.clone(), cx)))
}

/// The `pack/id` column's width: the longest id shown, held to a bound.
fn id_chars(rows: &Rows) -> usize {
    rows.iter()
        .map(|(p, c)| target(p, c).chars().count())
        .max()
        .unwrap_or(0)
        .min(30)
}

/// One mod or layout on one line: a check when you have it, its title, its
/// `pack/id` and its kind. The whole row selects it, and the band covers
/// the whole row.
fn row(i: usize, pack: &str, c: &Component, root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let want = target(pack, c);
    let chosen = root.ext.selected.as_deref() == Some(want.as_str());
    let pending = root.ext.pending.contains(&want);
    let kind = kind_words(c);
    ui::clickable(ui::row(named("ext-row", i), chosen, &p), &p)
        .on_click(on(Act::Select(want.clone()), cx))
        .when(pending, |d| d.opacity(0.5))
        .child(
            div()
                .w(root.adv * 2.0)
                .flex_none()
                .text_color(rgb(p.accent))
                .child(if installed(c) { "✓" } else { "" }),
        )
        .child(ui::clamp(c.title.clone(), Role::Name, &p))
        .child(ui::cell(
            want,
            id_chars(&root.ext.rows),
            false,
            Role::Meta,
            &p,
            root.adv,
        ))
        .child(
            div()
                .w(root.adv * 10.0)
                .flex_none()
                .flex()
                .flex_row()
                .justify_end()
                .child(ui::tag(
                    kind,
                    if c.runs_code { p.warn } else { p.muted },
                    &p,
                )),
        )
}

/// The armed code-mod confirm: the one box the view keeps, in the needs-you
/// color, because what it guards runs code on this machine.
fn confirm(root: &Root, cx: &mut Context<Root>) -> Option<Div> {
    let p = root.palette;
    let (want, lines) = root.ext.confirm_lines()?;
    let mut ask = div()
        .flex()
        .flex_col()
        .gap_1()
        .mx_3()
        .my_2()
        .p_3()
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(p.warn))
        .child(ui::text(format!("Install {want}?"), Role::Heading, &p).text_color(rgb(p.warn)));
    for line in lines {
        ask = ask.child(ui::text(line, Role::Body, &p));
    }
    Some(
        ask.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .pt_1()
                .child(
                    ui::button("ext-confirm", "Install and let it run", Button::Primary, &p)
                        .on_click(on(Act::Confirm, cx)),
                )
                .child(
                    ui::button("ext-cancel", "Cancel", Button::Quiet, &p)
                        .on_click(on(Act::CancelConfirm, cx)),
                )
                .children(root.picking.then(|| ui::kbd("⏎ esc", &p))),
        ),
    )
}

/// The install field, or the two ways to find more.
fn more(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let page = &root.ext;
    let out = div().flex().flex_col().gap_2().px_3().pt_3();
    match &page.url {
        None => out.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    ui::button("ext-install", "Install from URL", Button::Quiet, &p)
                        .on_click(on(Act::Install, cx)),
                )
                // Badge rule: the key shows only while cmd is held. It
                // mounts in both states so the row never reflows when it
                // reveals.
                .child(
                    ui::kbd("I", &p)
                        .mr_3()
                        .opacity(if root.picking { 1.0 } else { 0.0 }),
                )
                .when(page.gallery == Gallery::Idle, |d| {
                    d.child(
                        ui::button("ext-browse", "Browse published packs", Button::Quiet, &p)
                            .on_click(on(Act::Browse, cx)),
                    )
                }),
        ),
        Some(field) => out
            .child(
                div()
                    .h(px(26.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .bg(rgb(p.raised))
                    .text_color(rgb(if field.text().is_empty() {
                        p.faint
                    } else {
                        p.fg
                    }))
                    .child(if field.text().is_empty() {
                        format!("\u{258f}{URL_HINT}")
                    } else {
                        format!("{}\u{258f}", field.text())
                    }),
            )
            .child(ui::text(
                "The install opens in a pane, where its consent prompt runs.",
                Role::Meta,
                &p,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        ui::button("ext-submit", "Install", Button::Primary, &p)
                            .on_click(on(Act::Submit, cx)),
                    )
                    .child(
                        ui::button("ext-cancel-url", "Cancel", Button::Quiet, &p)
                            .on_click(on(Act::CancelUrl, cx)),
                    ),
            ),
    }
}

/// The published packs, one line each, under Available.
fn gallery(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let out = div().flex().flex_col();
    match &root.ext.gallery {
        Gallery::Idle => out,
        Gallery::Reading => out.child(ui::quiet("Reading the gallery...", &p).px_3()),
        Gallery::Done(Err(e)) => out.child(
            ui::text(e.0.clone(), Role::Meta, &p)
                .text_color(rgb(p.error))
                .px_3(),
        ),
        Gallery::Done(Ok(repos)) if repos.is_empty() => {
            out.child(ui::quiet("No published packs yet", &p).px_3())
        }
        Gallery::Done(Ok(repos)) => out.children(repos.iter().enumerate().map(|(i, g)| {
            let install = g.install.clone();
            ui::clickable(ui::row(named("ext-pick", i), false, &p), &p)
                .on_click(on(Act::Pick(install), cx))
                .child(div().w(root.adv * 2.0).flex_none())
                .child(ui::clamp(g.name.clone(), Role::Name, &p))
                .child(ui::clamp(g.description.clone(), Role::Meta, &p))
                .when(!g.reviewed, |d| {
                    d.child(ui::tag("Not reviewed", p.warn, &p))
                })
                .child(ui::cell(
                    format!("{} stars", g.stars),
                    9,
                    true,
                    Role::Fact,
                    &p,
                    root.adv,
                ))
        })),
    }
}

fn list(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let page = &root.ext;
    let order = page.order();
    let have = page.rows.iter().filter(|(_, c)| installed(c)).count();
    let count = |n: usize| ui::role(div(), Role::Hint, &p).child(n.to_string());
    let mut out = div()
        .flex()
        .flex_col()
        .child(ui::section("Installed", &p).px_3().child(count(have)));
    // A failed read names itself under the header; the last good rows stay.
    if let Some(e) = &page.error {
        out = out.child(
            ui::text(e.0.clone(), Role::Meta, &p)
                .text_color(rgb(p.error))
                .px_3()
                .py_1(),
        );
    }
    // The profile's notes: one line per ignored or unparsable entry (AC14).
    for note in &page.notes {
        out = out.child(
            ui::text(format!("note: {note}"), Role::Meta, &p)
                .px_3()
                .py_1(),
        );
    }
    out = out.children(confirm(root, cx));
    if !page.read {
        out = out.child(ui::quiet("Reading...", &p).px_3());
    } else if page.rows.is_empty() && page.error.is_none() {
        out = out.child(ui::quiet("No mods or layouts installed", &p).px_3());
    }
    for (n, &i) in order.iter().enumerate() {
        if n == have {
            out = out.child(
                ui::section("Available", &p)
                    .px_3()
                    .child(count(order.len() - have)),
            );
        }
        if let Some((pack, c)) = page.rows.get(i) {
            out = out.child(row(i, pack, c, root, cx));
        }
    }
    if have == order.len() {
        out = out.child(ui::section("Available", &p).px_3());
        if page.can_show_everything_in_use() {
            out = out.child(ui::quiet("Everything installed is in use", &p).px_3());
        }
    }
    out.child(shipped(root, cx))
        .child(gallery(root, cx))
        .child(more(root, cx))
}

/// Packs this Mac has not installed, each one press away from on (AC11-HP):
/// a fresh Mac's `rows` is empty, so this is the one row it has to press.
fn shipped(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let page = &root.ext;
    let mut out = div().flex().flex_col();
    if let Some(e) = &page.shipped_error {
        out = out.child(
            ui::text(e.0.clone(), Role::Meta, &p)
                .text_color(rgb(p.error))
                .px_3()
                .py_1(),
        );
    }
    out.children(page.shipped.iter().enumerate().map(|(i, s)| {
        let pending = root.ext.pending.contains(&s.pack_id);
        let titles: Vec<&str> = s
            .mods
            .iter()
            .chain(&s.layouts)
            .map(|c| c.title.as_str())
            .collect();
        ui::row(named("ext-shipped", i), false, &p)
            .when(pending, |d| d.opacity(0.5))
            .child(div().w(root.adv * 2.0).flex_none())
            .child(ui::clamp(titles.join(", "), Role::Name, &p))
            .child(ui::clamp(s.pack_id.clone(), Role::Meta, &p))
            .child(
                div().flex_none().flex().flex_row().justify_end().child(
                    ui::button(named("ext-activate", i), "Activate", Button::Primary, &p)
                        .on_click(on(Act::Activate(s.pack_id.clone(), s.dir.clone()), cx)),
                ),
            )
    }))
}

/// A recipe split at its fence lines: prose the view wraps and code it draws
/// in the terminal font.
#[derive(Debug, PartialEq, Eq)]
enum Block {
    Prose(String),
    Code(Vec<String>),
}

fn recipe_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut code: Option<Vec<String>> = None;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        match (&mut code, fence) {
            (Some(_), true) => blocks.extend(code.take().map(Block::Code)),
            (Some(lines), false) => lines.push(line.to_string()),
            (None, true) => {
                if !prose.is_empty() {
                    blocks.push(Block::Prose(prose.join("\n")));
                    prose.clear();
                }
                code = Some(Vec::new());
            }
            (None, false) => prose.push(line),
        }
    }
    blocks.extend(code.map(Block::Code));
    if !prose.is_empty() {
        blocks.push(Block::Prose(prose.join("\n")));
    }
    blocks
}

/// The part of a recipe a user reads: the body of its "What it shows"
/// section. The rest of a recipe is for the person who maintains the mod.
fn what_it_shows(text: &str) -> Option<String> {
    let mut body: Vec<&str> = Vec::new();
    let mut on = false;
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            if on {
                break;
            }
            on = head.trim().eq_ignore_ascii_case("What it shows");
        } else if on {
            body.push(line);
        }
    }
    let body = body.join("\n");
    (!body.trim().is_empty()).then(|| body.trim().to_string())
}

/// The selected row: its title and purpose, its state and the one action
/// that changes it, its preview image and its recipe.
fn detail(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let page = &root.ext;
    let Some(want) = page.selected.as_deref() else {
        return div().pt_4().child(ui::quiet(
            "Select a mod or layout to see its preview and recipe",
            &p,
        ));
    };
    let Some(c) = page.selected_component() else {
        return div()
            .pt_4()
            .child(ui::quiet(format!("{want} is no longer installed"), &p));
    };
    let mut out = div()
        .flex()
        .flex_col()
        .gap_2()
        .pt_4()
        .child(ui::text(c.title.clone(), Role::Heading, &p))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(ui::text(want.to_string(), Role::Meta, &p))
                .child(ui::tag(
                    kind_words(c),
                    if c.runs_code { p.warn } else { p.muted },
                    &p,
                )),
        );
    if !c.summary.is_empty() {
        out = out.child(
            ui::text(c.summary.clone(), Role::Body, &p)
                .font_family(ui::PROSE)
                .text_size(px(13.0)),
        );
    }
    // State first, then the one action that changes it. The row keeps its
    // height whether or not Open shows, so Preview never jumps.
    let pending = page.pending.contains(want);
    let mut controls = div()
        .min_h(px(26.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .when(pending, |d| d.opacity(0.5));
    controls = if native(c) {
        controls
    } else if c.enabled_machine.unwrap_or(c.enabled) {
        let pack = want.split_once('/').map_or(want, |(pack, _)| pack);
        // Beside a project's own answer, the button names which switch it is.
        let off = if project_decides(c) {
            "Turn off on this Mac"
        } else {
            "Turn off"
        };
        controls
            .child(ui::tag("✓ Installed", p.accent, &p))
            .child(
                ui::button("ext-off", off, Button::Quiet, &p)
                    .on_click(on(Act::Set(want.to_string(), false), cx)),
            )
            .child(
                ui::button("ext-remove", "Uninstall", Button::Quiet, &p)
                    .on_click(on(Act::Uninstall(pack.to_string()), cx)),
            )
    } else {
        // A project can have a row on that this Mac keeps off: it is here
        // already, so the press is this Mac's switch and not an install.
        let label = if c.enabled || project_decides(c) {
            "Turn on for this Mac"
        } else {
            "Install"
        };
        controls.child(
            ui::button("ext-add", label, Button::Primary, &p)
                .on_click(on(Act::Set(want.to_string(), true), cx)),
        )
    };
    if can_open(c) {
        controls = controls
            .child(
                ui::button("ext-open", "Open", Button::Quiet, &p)
                    .on_click(on(Act::Open(want.to_string()), cx)),
            )
            .when(root.picking, |c| c.child(ui::kbd("O", &p)));
    }
    out = out.child(controls);
    if let Some(line) = switches::notes(want, c, &p) {
        out = out.child(line);
    }
    if let Some(project) = switches::controls(want, c, page, &p, cx) {
        out = out.child(project.when(pending, |d| d.opacity(0.5)));
    }
    if is_layout(c) && c.enabled {
        out = out.child(layouts::buttons(want, pending, &p, cx));
    }
    if !c.preview.is_empty() {
        let (path, error, faint, ground) = (c.preview.clone(), p.error, p.faint, p.bg);
        let caption = if installed(c) {
            "An example with invented rows."
        } else {
            "An example with invented rows, so you can see the shape before you install it."
        };
        out = out
            .child(ui::section("Preview", &p))
            .child(ui::text(caption, Role::Meta, &p));
        // The image takes its aspect height from gpui, capped at the reserve.
        // Until it decodes, the loading and fallback elements hold the reserve
        // so the recipe does not jump up on a failed load.
        out = out.child(
            // The preview sits in a bordered, inset well, so a dark terminal
            // block never meets the paper ground bare.
            div()
                .w(px(PREVIEW_MAX + 10.0))
                .max_w_full()
                .p(px(4.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.panel))
                .child(
                    img(PathBuf::from(&c.preview))
                        .w(px(PREVIEW_MAX))
                        .max_w_full()
                        .max_h(px(PREVIEW_RESERVE))
                        .bg(rgb(ground))
                        .object_fit(ObjectFit::Contain)
                        .with_loading(move || {
                            div()
                                .w_full()
                                .h(px(PREVIEW_RESERVE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(rgb(faint))
                                .child("Loading preview...")
                                .into_any_element()
                        })
                        .with_fallback(move || {
                            div()
                                .w_full()
                                .h(px(PREVIEW_RESERVE))
                                .bg(rgb(ground))
                                .text_color(rgb(error))
                                .child(format!("Cannot draw {path}"))
                                .into_any_element()
                        }),
                ),
        );
    }
    if !c.recipe.is_empty() {
        out = match &page.recipe {
            Some((_, Ok(text))) => match what_it_shows(text) {
                Some(shows) => {
                    let mut body = div().flex().flex_col().gap_1();
                    for block in recipe_blocks(&shows) {
                        match block {
                            Block::Prose(segment) => {
                                // The column wraps the text; no pre-wrap column.
                                for line in md_lines(&segment, usize::MAX) {
                                    body = body.child(
                                        ui::text(line.text.clone(), Role::Body, &p)
                                            .min_h(px(8.0))
                                            .font_family(ui::PROSE)
                                            .text_size(px(13.0)),
                                    );
                                }
                            }
                            Block::Code(lines) => {
                                for line in lines {
                                    body =
                                        body.child(ui::text(line, Role::Body, &p).min_h(px(8.0)));
                                }
                            }
                        }
                    }
                    out.child(ui::section("What it shows", &p)).child(body)
                }
                None => out,
            },
            Some((path, Err(e))) => out.child(
                ui::text(format!("Cannot read {path}: {e}"), Role::Meta, &p)
                    .text_color(rgb(p.error)),
            ),
            None => out.child(ui::quiet("Reading the recipe...", &p)),
        };
    }
    // A view mod draws its declared blocks here, in order; it opens no
    // pane, so no Open action shows for it.
    if c.view.as_deref().is_some_and(|path| !path.is_empty()) {
        out = match &page.view {
            Some((_, Ok(view))) => {
                let mut body = div().flex().flex_col().gap_1();
                if let Some(title) = &view.title {
                    body = body.child(ui::text(title.clone(), Role::Heading, &p));
                }
                for block in &view.blocks {
                    body = body.child(view_block(block, &p));
                }
                out.child(ui::section("View", &p)).child(body)
            }
            Some((path, Err(e))) => out.child(
                ui::text(format!("Cannot read {path}: {e}"), Role::Meta, &p)
                    .text_color(rgb(p.error)),
            ),
            None => out.child(ui::quiet("Reading the view...", &p)),
        };
    }
    out
}

/// One declared block, drawn with the recipe prose's own font and sizes.
/// Prose (Text, List, KeyValue) wraps: a failed live read pushes its
/// failure message as a Text block (plugins_feed.rs:212), and truncating
/// would drop its content. Table rows stay single-line and truncate, the
/// way a grid row should.
pub(super) fn view_block(block: &DeclaredBlock, p: &Palette) -> Div {
    let prose = |line: String| {
        ui::text(line, Role::Body, p)
            .font_family(ui::PROSE)
            .text_size(px(13.0))
    };
    // The row wrapper keeps truncate's own bounds inside the block column,
    // and the styling lives on the inner div so the recipe font and size
    // survive.
    let table_row = |line: String| {
        div().flex().flex_row().w_full().min_w_0().child(
            ui::role(div(), Role::Body, p)
                .w_full()
                .truncate()
                .font_family(ui::PROSE)
                .text_size(px(13.0))
                .child(line),
        )
    };
    match block {
        DeclaredBlock::Heading { text } => ui::text(text.clone(), Role::Heading, p),
        DeclaredBlock::Text { text } => prose(text.clone()),
        DeclaredBlock::List { items, .. } => {
            let mut out = div().flex().flex_col();
            for item in items {
                out = out.child(prose(format!("•  {item}")));
            }
            out
        }
        DeclaredBlock::Table { columns, rows, .. } => {
            let mut out = div().flex().flex_col();
            let header: Vec<String> = columns.iter().map(|c| c.title.clone()).collect();
            out = out.child(div().flex().flex_row().w_full().min_w_0().child(ui::clamp(
                header.join("   "),
                Role::Meta,
                p,
            )));
            for row in rows {
                let cells: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        row.get(c.key.trim_start_matches('/'))
                            .cloned()
                            .unwrap_or_default()
                    })
                    .collect();
                out = out.child(table_row(cells.join("   ")));
            }
            out
        }
        DeclaredBlock::KeyValue { entries } => {
            let mut out = div().flex().flex_col();
            for entry in entries {
                out = out.child(prose(format!("{}: {}", entry.key, entry.value)));
            }
            out
        }
    }
}

/// The list and the selected row's detail, side by side, each scrolling on
/// its own and set apart by space alone. The bottom pad keeps the last row
/// whole above the window edge.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(claude::sections(root, cx))
        .child(if root.ext.claude.section == 0 {
            render_fno(root, cx)
        } else {
            claude::render(root, cx)
        })
}

pub(super) fn seed_claude_shot(page: &mut Page, state: &str) {
    if state == "project" {
        switches::seed(page);
    } else {
        claude::seed(page, state);
    }
}

fn render_fno(root: &Root, cx: &mut Context<Root>) -> Div {
    let column = |id: &'static str| -> Stateful<Div> {
        div()
            .id(id)
            .h_full()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .pb_8()
    };
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap_6()
        .child(
            column("ext-list")
                .w(px(560.0))
                .flex_none()
                .child(list(root, cx)),
        )
        .child(
            column("ext-detail")
                .flex_1()
                .min_w_0()
                .pr_6()
                .child(detail(root, cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fno-panels (two built-in mods and a feed mod) plus a URL pack with a
    /// code mod, a feed mod and a layout.
    const LISTING: &[u8] = br#"{"packs": [
        {"pack_id": "fno-panels", "mods": [
            {"id": "backlog-board", "title": "Backlog board", "kind": "native", "enabled": true},
            {"id": "review-ledger", "title": "Review ledger", "kind": "feed", "enabled": true,
             "recipe": "/demo/RECIPE.md"},
            {"id": "decisions", "title": "Decisions", "kind": "native", "enabled": true},
            {"id": "notes", "title": "Notes", "kind": "view", "enabled": true,
             "recipe": "/demo/RECIPE.md", "view": "/demo/m/board-view.json"}]},
        {"pack_id": "demo-clock", "source": {"commit": "4f2a9c1e7b3d5a6f8e0c"}, "mods": [
            {"id": "clock", "title": "Clock", "kind": "run", "enabled": false, "runs_code": true,
             "run": ["sh", "-c", "while :; do date; done"]},
            {"id": "ci-feed", "title": "CI feed", "kind": "feed", "enabled": true}],
         "layouts": [{"id": "focus", "title": "Focus", "enabled": false}]}]}"#;

    fn page() -> (Page, std::sync::mpsc::Receiver<Ask>) {
        let (tx, rx) = channel();
        let mut page = Page::new(tx);
        page.apply(Reply::Installed(
            None,
            feed::parse_installed(Ok(LISTING.to_vec())),
        ));
        (page, rx)
    }

    #[test]
    fn a_code_mod_arms_a_confirm_naming_its_argv_before_any_enable() {
        let (mut page, rx) = page();
        // Installed (on or built in) lists first, then Available (off).
        let shown: Vec<_> = page
            .order()
            .into_iter()
            .filter_map(|i| page.rows.get(i))
            .map(|(p, c)| (target(p, c), installed(c)))
            .collect();
        let have = |t: &str, yes: bool| (t.to_string(), yes);
        assert_eq!(
            shown,
            [
                have("fno-panels/backlog-board", true),
                have("fno-panels/review-ledger", true),
                have("fno-panels/decisions", true),
                have("fno-panels/notes", true),
                have("demo-clock/ci-feed", true),
                have("demo-clock/clock", false),
                have("demo-clock/focus", false),
            ]
        );
        // Add on a code mod arms the confirm; only Confirm enables it.
        page.press("demo-clock/clock".into(), true);
        assert!(rx.try_recv().is_err(), "enable ran before the confirm");
        let (want, lines) = page.confirm_lines().unwrap();
        assert_eq!(want, "demo-clock/clock");
        assert_eq!(
            lines,
            [
                "Runs code: sh -c 'while :; do date; done'",
                "From commit 4f2a9c1e7b3d"
            ]
        );
        page.confirm = None;
        page.press("demo-clock/ci-feed".into(), false);
        assert!(matches!(rx.try_recv(), Ok(Ask::Switch(t, false)) if t == "demo-clock/ci-feed"));
    }

    #[test]
    fn a_pending_switch_takes_no_second_press_and_the_keys_stop_at_the_ends() {
        let (mut page, rx) = page();
        page.press("demo-clock/ci-feed".into(), false);
        page.press("demo-clock/ci-feed".into(), false);
        assert!(matches!(rx.try_recv(), Ok(Ask::Switch(..))));
        assert!(
            rx.try_recv().is_err(),
            "a second press sent a second switch"
        );
        page.apply(Reply::Switched("demo-clock/ci-feed".into(), false, Ok(())));
        assert!(page.pending.is_empty());

        for _ in 0..9 {
            page.step(true);
        }
        assert_eq!(page.selected.as_deref(), Some("demo-clock/focus"));
        for _ in 0..9 {
            page.step(false);
        }
        assert_eq!(page.selected.as_deref(), Some("fno-panels/backlog-board"));
        assert_eq!(
            page.selected_action(),
            None,
            "a built-in mod has no Install or Uninstall"
        );
        page.select("demo-clock/clock".into());
        assert_eq!(
            page.selected_action(),
            Some(("demo-clock/clock".into(), true))
        );
        assert_eq!(page.selected_open(), None, "a disabled mod has no pane");
        // The project keeps it off but this Mac has it on: the press acts on
        // this Mac's switch and turns it off.
        for (p, c) in page.rows.iter_mut() {
            if target(p, c) == "demo-clock/clock" {
                c.enabled_machine = Some(true);
            }
        }
        assert_eq!(
            page.selected_action(),
            Some(("demo-clock/clock".into(), false))
        );
        page.select("demo-clock/ci-feed".into());
        assert_eq!(page.selected_open().as_deref(), Some("demo-clock/ci-feed"));
    }

    #[test]
    fn the_detail_pane_reads_only_what_it_shows_and_a_native_mod_opens() {
        let recipe = "# Review ledger\n\nLead.\n\n## What it shows\n\nOne row per branch.\n\n## What it runs\n\nfno-agent\n";
        assert_eq!(
            what_it_shows(recipe).as_deref(),
            Some("One row per branch.")
        );
        assert_eq!(what_it_shows("# T\n\n## What it runs\n\nx\n"), None);
        assert_eq!(
            native_open("fno-panels/backlog-board"),
            Action::Show(MainView::Orchestration)
        );
    }

    #[test]
    fn an_install_pane_reads_the_list_once_when_it_closes() {
        let (mut page, rx) = page();
        page.layout(&[1, 2]);
        assert!(rx.try_recv().is_err(), "an idle view asked for a read");
        page.watch = Watch::Awaiting(vec![1, 2]);
        page.layout(&[1, 2]);
        page.layout(&[1, 2, 9]);
        assert_eq!(page.watch, Watch::Watching(9));
        assert!(rx.try_recv().is_err());
        page.layout(&[1, 2]);
        assert!(matches!(
            rx.try_recv(),
            Ok(Ask::Installed { project: None })
        ));
        assert!(matches!(rx.try_recv(), Ok(Ask::ShippedPacks)));
        page.layout(&[1]);
        assert!(rx.try_recv().is_err(), "the read ran twice");

        let landed = page.apply(Reply::Paned(
            "Install x".into(),
            Err(ReadFailed(
                "Install x did not open a pane: exit 2: no anchor".into(),
            )),
        ));
        assert!(!landed.terminal && landed.failed);
        assert!(landed.notice.is_some_and(|n| n.contains("exit 2")));
    }

    #[test]
    fn a_recipe_splits_at_its_fences_and_prose_stays_on_one_line() {
        let text = "Intro one. Intro two.\n```sh\nfno mux layout graft  a  b\n```\nAfter.";
        assert_eq!(
            recipe_blocks(text),
            [
                Block::Prose("Intro one. Intro two.".into()),
                Block::Code(vec!["fno mux layout graft  a  b".into()]),
                Block::Prose("After.".into()),
            ]
        );
        let lines = md_lines("Intro one. Intro two.", usize::MAX);
        assert_eq!(lines.len(), 1, "a paragraph wrapped with no width cap");
    }

    #[test]
    fn a_failed_read_keeps_the_last_good_rows() {
        let (mut page, _rx) = page();
        page.apply(Reply::Installed(
            None,
            Err(ReadFailed(
                "`fno config plugin ls --json` exited 1: boom".into(),
            )),
        ));
        assert_eq!(page.rows.len(), 7);
        assert!(page
            .error
            .as_ref()
            .is_some_and(|e| e.0.contains("exited 1")));
        page.apply(Reply::Installed(
            None,
            feed::parse_installed(Ok(LISTING.to_vec())),
        ));
        assert!(page.error.is_none());
    }

    #[test]
    fn pack_layout_a_press_activates_a_shipped_pack_and_reads_again() {
        let (mut page, rx) = page();
        page.apply(Reply::ShippedPacks(Ok(vec![feed::Shipped {
            pack_id: "fno-panels".into(),
            dir: "/stage/plugins/fno-panels".into(),
            mods: Vec::new(),
            layouts: Vec::new(),
        }])));
        assert_eq!(page.shipped.len(), 1);

        page.activate("fno-panels".into(), "/stage/plugins/fno-panels".into());
        assert!(matches!(
            rx.try_recv(),
            Ok(Ask::Activate { pack_id, dir })
                if pack_id == "fno-panels" && dir == "/stage/plugins/fno-panels"
        ));
        assert!(page.pending.contains("fno-panels"));

        page.reading = false;
        let landed = page.apply(Reply::Activated("fno-panels".into(), Ok(())));
        assert!(!landed.failed);
        assert!(landed.notice.as_deref() == Some("fno-panels activated"));
        assert!(!page.pending.contains("fno-panels"));
        assert!(matches!(
            rx.try_recv(),
            Ok(Ask::Installed { project: None })
        ));
        assert!(matches!(rx.try_recv(), Ok(Ask::ShippedPacks)));
    }

    #[test]
    fn a_reply_from_a_folder_the_operator_left_never_paints() {
        let (tx, rx) = channel();
        let mut page = Page::new(tx);
        page.follow(Some(PathBuf::from("/w1")));
        assert!(
            matches!(rx.try_recv(), Ok(Ask::Installed { project }) if project == Some(PathBuf::from("/w1"))),
            "follow asks the new folder"
        );
        assert!(matches!(rx.try_recv(), Ok(Ask::ShippedPacks)));
        page.apply(Reply::Installed(
            Some(PathBuf::from("/w2")),
            Err(ReadFailed("stale read".into())),
        ));
        assert!(!page.read, "the stale reply painted nothing");
        assert!(page.reading, "the page re-asked for the focused folder");
        assert!(
            matches!(rx.try_recv(), Ok(Ask::Installed { project }) if project == Some(PathBuf::from("/w1"))),
            "the re-ask names the focused folder"
        );
    }

    #[test]
    fn a_timed_out_installed_read_leaves_reading_and_keeps_the_error() {
        let (mut page, _rx) = page();
        page.reading = true;
        page.apply(Reply::Installed(
            None,
            Err(ReadFailed(
                "fno config plugin ls --json gave no answer in 1s".into(),
            )),
        ));
        assert!(!page.reading);
        assert!(page.read);
        assert_eq!(
            page.error.as_ref().map(|error| error.0.as_str()),
            Some("fno config plugin ls --json gave no answer in 1s")
        );
    }

    #[test]
    fn everything_in_use_requires_a_successful_installed_read() {
        let (tx, _rx) = channel();
        let mut page = Page::new(tx);
        page.apply(Reply::Installed(None, Ok(Default::default())));
        assert!(page.can_show_everything_in_use());

        page.apply(Reply::Installed(
            None,
            Err(ReadFailed("list failed".into())),
        ));
        assert!(page.read);
        assert!(page.error.is_some());
        assert!(!page.can_show_everything_in_use());
    }

    #[test]
    fn everything_in_use_hides_above_an_activate_row() {
        let (tx, _rx) = channel();
        let mut page = Page::new(tx);
        page.apply(Reply::Installed(None, Ok(Default::default())));
        assert!(page.can_show_everything_in_use());

        page.apply(Reply::ShippedPacks(Ok(vec![feed::Shipped {
            pack_id: "fno-panels".into(),
            dir: "/stage/plugins/fno-panels".into(),
            mods: Vec::new(),
            layouts: Vec::new(),
        }])));
        assert!(!page.can_show_everything_in_use());
    }

    #[test]
    fn a_recipe_reply_for_a_row_the_user_left_is_dropped() {
        let (mut page, rx) = page();
        page.select("fno-panels/review-ledger".into());
        assert!(matches!(rx.try_recv(), Ok(Ask::Recipe(p)) if p == "/demo/RECIPE.md"));
        page.select("demo-clock/clock".into());
        page.apply(Reply::Recipe("/demo/RECIPE.md".into(), Ok("# hi".into())));
        assert!(page.recipe.is_none());
    }

    #[test]
    fn a_view_mod_draws_in_the_pane_and_never_offers_open() {
        let (mut page, rx) = page();
        page.select("fno-panels/notes".into());
        assert!(matches!(rx.try_recv(), Ok(Ask::Recipe(p)) if p == "/demo/RECIPE.md"));
        assert!(matches!(rx.try_recv(), Ok(Ask::View(p)) if p == "/demo/m/board-view.json"));
        let c = page.selected_component().expect("the selected row");
        assert_eq!(kind_words(c), "View");
        assert_eq!(page.selected_open(), None, "a view mod opens no pane");

        page.select("demo-clock/ci-feed".into());
        page.apply(Reply::View(
            "/demo/m/board-view.json".into(),
            Err(ReadFailed("gone".into())),
        ));
        assert!(
            page.view.is_none(),
            "a reply for a row the user left is dropped"
        );

        page.select("fno-panels/notes".into());
        while rx.try_recv().is_ok() {}
        page.apply(Reply::View(
            "/demo/m/board-view.json".into(),
            Ok(View {
                title: Some("T".into()),
                blocks: Vec::new(),
            }),
        ));
        assert!(page.view.as_ref().is_some_and(|(_, r)| r.is_ok()));
    }

    #[test]
    fn the_url_field_types_edits_and_refuses_an_empty_or_dashed_value() {
        let (mut page, _rx) = page();
        assert!(page.url_to_install().is_none());
        page.url = Some(LineField::new(MAX_URL));
        assert_eq!(page.edit("a", Some("--x")), Edit::Typed);
        assert!(
            page.url_to_install().is_none(),
            "a value starting with - installs nothing"
        );
        page.edit("backspace", None);
        page.edit("backspace", None);
        page.edit("backspace", None);
        page.edit("h", Some("https://github.com/o/r"));
        assert_eq!(
            page.url_to_install().as_deref(),
            Some("https://github.com/o/r")
        );
        assert_eq!(page.edit("enter", None), Edit::Submit);
        assert_eq!(page.edit("escape", None), Edit::Close);
    }
}
