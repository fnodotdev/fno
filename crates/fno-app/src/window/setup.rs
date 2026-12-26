//! First setup in the window. The wizard's own flow runs on a thread of its
//! own and asks through [`AppHost`]; each question comes here as a typed
//! event, and one reply goes back. Nothing here knows a question's words.

use std::sync::mpsc;

use fno::setup_host::{self, Cancel, Check, End, Host, Phase, Run, WireOut};
use fno::setup_messaging::Ask;
use fno::setup_run::{ApplyHost, Landed};
use fno::wizard::{self, Conf, Hidden, Pick, Prompter, State, StepRow, Ticks};
use gpui::ScrollHandle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::*;
use crate::setup_page::{self, Kind, Page, Question};

/// The most a pasted token or address holds.
const FIELD_MAX: usize = 4096;

/// What a click or a key on a setup page does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetupAct {
    /// Pick this choice, or tick it.
    Choose(usize),
    Continue,
    Back,
    /// Skip setup, with the safe defaults.
    SkipAll,
    /// Leave setup, or skip the one question once the changes are approved.
    Close,
    /// Look again for `fno`, or for the other run.
    Check,
    Copy(String),
    Report,
    NewSession,
}

/// The answer to one question. No `Debug`: it can hold a secret.
pub(super) enum Reply {
    Pick(usize),
    Ticks(Vec<usize>),
    Text(String),
    Back,
    Cancel,
    SkipAll,
}

/// What the flow tells the window.
pub(super) enum Event {
    At {
        rows: Vec<StepRow>,
        back: bool,
        app_open: bool,
    },
    Phase(Phase),
    Note(String),
    Working(String),
    Ask(Question),
    Landed(Landed),
    End(End),
}

/// The setup pages' state.
pub(super) struct Setup {
    page: Page,
    rows: Vec<StepRow>,
    back: bool,
    app_open: bool,
    /// Set once the person approved the changes.
    phase: Option<Phase>,
    /// The notes on this page, and those the next page will show.
    notes: Vec<String>,
    heard: Vec<String>,
    landed: Vec<Landed>,
    cursor: Option<usize>,
    field: ui::LineField,
    scroll: ScrollHandle,
    /// Where the question on the page takes its one answer.
    reply: Option<mpsc::Sender<Reply>>,
    /// The question is answered and the next event is on its way.
    sent: bool,
    cancel: Cancel,
    /// A shot answers each question by itself up to the state it wants.
    pub(super) shot: Option<crate::SetupShot>,
    _events: Option<Task<()>>,
    _quit: Option<Subscription>,
}

impl Setup {
    pub(super) fn new(page: Page) -> Setup {
        Setup {
            page,
            rows: Vec::new(),
            back: false,
            app_open: false,
            phase: None,
            notes: Vec::new(),
            heard: Vec::new(),
            landed: Vec::new(),
            cursor: None,
            field: ui::LineField::new(FIELD_MAX),
            scroll: ScrollHandle::new(),
            reply: None,
            sent: false,
            cancel: Cancel::default(),
            shot: None,
            _events: None,
            _quit: None,
        }
    }

    pub(super) fn page(&self) -> &Page {
        &self.page
    }

    fn send(&mut self, reply: Reply) {
        if self.sent || !matches!(self.page, Page::Ask(_)) {
            return;
        }
        if let Some(to) = &self.reply {
            // A closed door means the flow ended; its End event is next.
            self.sent = to.send(reply).is_ok();
        }
    }

    /// Show the next page. What was typed for the last one is dropped, and
    /// a note stays until a page that waits for the person has shown it.
    fn turn(&mut self, page: Page) {
        self.sent = false;
        self.notes = match page {
            Page::Working(_) => self.heard.clone(),
            _ => std::mem::take(&mut self.heard),
        };
        self.field = ui::LineField::new(FIELD_MAX);
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.page = page;
    }

    fn ask(&mut self, q: Question) {
        self.cursor = q.start;
        let secret = q.kind == Kind::Secret;
        self.turn(Page::Ask(q));
        if secret {
            self.field = ui::LineField::masked(FIELD_MAX);
        }
    }

    /// Move the picked choice by one, from the first when none is picked.
    fn step(&mut self, down: bool) {
        let Page::Ask(q) = &self.page else {
            return;
        };
        let last = q.choices.len().saturating_sub(1);
        self.cursor = Some(match self.cursor {
            None => 0,
            Some(at) if down => (at + 1).min(last),
            Some(at) => at.saturating_sub(1),
        });
    }

    fn choose(&mut self, i: usize) {
        let Page::Ask(q) = &mut self.page else {
            return;
        };
        if i >= q.choices.len() || matches!(q.kind, Kind::Line | Kind::Secret) {
            return;
        }
        self.cursor = Some(i);
        if q.kind == Kind::Tick {
            if let Some(tick) = q.ticks.get_mut(i) {
                *tick = !*tick;
            }
        }
    }

    /// Send what the page holds. Nothing picked sends nothing.
    fn answer(&mut self) {
        let Page::Ask(q) = &self.page else {
            return;
        };
        let reply = match q.kind {
            Kind::Pick => self.cursor.map(Reply::Pick),
            Kind::Tick => {
                let on = q.ticks.iter().enumerate().filter(|(_, on)| **on);
                Some(Reply::Ticks(on.map(|(i, _)| i).collect()))
            }
            Kind::Line | Kind::Secret => Some(Reply::Text(self.field.text().to_string())),
        };
        if let Some(reply) = reply {
            self.send(reply);
            self.field.clear();
        }
    }
}

/// Whether a launch opens on setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening {
    /// The normal window.
    Window,
    /// Setup is due and there is no `fno` to run it with.
    NoFno,
    Setup,
}

/// `stand_down` is a window that never sets up this Mac: one that watches a
/// remote host, a shot, or a test's.
pub(super) fn opening(
    stand_down: bool,
    needed: impl FnOnce() -> bool,
    has_fno: impl FnOnce() -> bool,
) -> Opening {
    if stand_down || !needed() {
        Opening::Window
    } else if has_fno() {
        Opening::Setup
    } else {
        Opening::NoFno
    }
}

impl Root {
    /// Open setup when this Mac needs it, before the first frame and again
    /// from "Check again". A Mac that no longer needs it gets the window.
    pub(super) fn offer_setup(&mut self, cx: &mut Context<Self>) {
        let stand_down =
            self.shot || self.watching_host().is_some() || std::env::var_os("FNO_E2E").is_some();
        let fno = fno::app_api::plugins_feed::fno_path();
        let opening = opening(stand_down, setup_host::first_run_needed, || fno.is_some());
        self.setup = match (opening, fno) {
            (Opening::Window, _) => None,
            (Opening::Setup, Some(fno)) => Some(self.start_setup(fno, cx)),
            _ => Some(Setup::new(Page::NoFno)),
        };
        cx.notify();
    }

    /// Run setup on its own thread, so a slow check never holds the window.
    fn start_setup(&mut self, fno: PathBuf, cx: &mut Context<Self>) -> Setup {
        let mut setup = Setup::new(Page::Working("Looking at this Mac".into()));
        let cancel = setup.cancel.clone();
        let flow = move |mut host: AppHost| {
            let run = Run {
                fno,
                root: setup_host::project_here(),
                cancel,
                preset: None,
                join: None,
                offer: true,
            };
            let end = setup_host::run(&mut host, &run);
            host.tell(Event::End(end));
        };
        self.run_setup(&mut setup, flow, cx);
        setup
    }

    /// Start `flow` on a thread and read its events into the window.
    pub(super) fn run_setup(
        &mut self,
        setup: &mut Setup,
        flow: impl FnOnce(AppHost) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (host, reply, events) = AppHost::pipe(setup.cancel.clone());
        setup.reply = Some(reply);
        setup._events = Some(Self::read_setup(events, cx));
        // A check's child outlives the app unless the thread gets a moment
        // to end it.
        let cancel = setup.cancel.clone();
        setup._quit = Some(cx.on_app_quit(move |_, cx| {
            cancel.set();
            cx.background_executor().timer(Duration::from_millis(120))
        }));
        let thread = std::thread::Builder::new().name("setup".into());
        if let Err(e) = thread.spawn(move || flow(host)) {
            setup.page = Page::Stopped(format!("The app could not start its setup thread: {e}."));
        }
    }

    fn read_setup(mut events: UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |root, cx| root.setup_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    pub(super) fn setup_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let Some(setup) = self.setup.as_mut() else {
            return;
        };
        match event {
            Event::At {
                rows,
                back,
                app_open,
            } => {
                // Back has somewhere to go once a step is behind.
                setup.back = back && rows.iter().any(|r| r.mark == wizard::Mark::Done);
                setup.rows = rows;
                setup.app_open = app_open;
            }
            Event::Phase(phase) => {
                setup.phase = Some(phase);
                setup.back = false;
                // A run that skipped ahead leaves no step to stand on.
                setup.rows.retain(|r| r.mark == wizard::Mark::Done);
                setup.turn(Page::Working(match phase {
                    Phase::GithubApp => "Opening GitHub".into(),
                    Phase::Apply { .. } => "Making the changes".into(),
                }));
            }
            Event::Note(text) => setup.heard.push(text),
            Event::Working(what) => setup.turn(Page::Working(what)),
            Event::Ask(q) => {
                let auto = setup.shot.map(|shot| setup_shot::auto(shot, &q));
                setup.ask(q);
                match auto {
                    Some(Some(reply)) => setup.send(reply),
                    // The frame shows a field with something in it.
                    Some(None) => setup.field.push(&"0".repeat(40)),
                    None => {}
                }
            }
            Event::Landed(row) => setup.landed.push(row),
            Event::End(End::Finished(done)) => {
                setup.phase = setup.phase.or(Some(Phase::Apply { app: None }));
                setup.turn(Page::Done(done));
            }
            Event::End(End::Busy(pid)) => setup.turn(Page::Stopped(format!(
                "Another setup run is live (process {pid}). Finish it or close it, then check again."
            ))),
            Event::End(End::NoFile { path, why }) => setup.turn(Page::Stopped(format!(
                "Setup cannot write {}: {why}.",
                path.display()
            ))),
            Event::End(End::Cancelled(_) | End::Unread { .. }) => self.close_setup(cx),
        }
        cx.notify();
    }

    /// Leave setup unfinished. It wrote nothing.
    fn close_setup(&mut self, cx: &mut Context<Self>) {
        self.setup = None;
        self.say(
            "Setup did not finish. It opens again the next time you open the app.".into(),
            cx,
        );
    }

    pub(crate) fn setup_act(&mut self, act: SetupAct, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.setup.as_mut() else {
            return;
        };
        match act {
            SetupAct::Choose(i) => setup.choose(i),
            SetupAct::Continue => setup.answer(),
            SetupAct::Back if setup.back => setup.send(Reply::Back),
            SetupAct::Back => {}
            SetupAct::SkipAll => setup.send(Reply::SkipAll),
            SetupAct::Close => match setup.page {
                Page::Ask(_) => setup.send(Reply::Cancel),
                // The flow ends itself once the running check stops.
                Page::Working(_) if setup.phase.is_none() => setup.cancel.set(),
                Page::Working(_) => {}
                Page::Done(_) => self.setup = None,
                Page::NoFno | Page::Stopped(_) => self.close_setup(cx),
            },
            SetupAct::Check => self.offer_setup(cx),
            SetupAct::Copy(line) => cx.write_to_clipboard(ClipboardItem::new_string(line)),
            SetupAct::Report => {
                if let Page::Done(done) = &setup.page {
                    cx.open_with_system(&done.report_file);
                }
            }
            SetupAct::NewSession => {
                self.setup = None;
                window.focus(&self.focus, cx);
                if self.offer.is_some() {
                    self.start_mux_then(true, cx);
                } else {
                    self.act(Action::OpenLaunch(None), cx);
                }
            }
        }
        cx.notify();
    }

    /// Every key while setup is up. None reaches the window behind it.
    pub(super) fn setup_key(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(setup) = self.setup.as_mut() else {
            return;
        };
        let kind = match &setup.page {
            Page::Ask(q) => Some(q.kind),
            _ => None,
        };
        let typing = matches!(kind, Some(Kind::Line | Kind::Secret));
        let done = matches!(setup.page, Page::Done(_));
        let shut = matches!(setup.page, Page::NoFno | Page::Stopped(_));
        if key.cmd {
            let act = match key.key {
                // The window has no pane to close, so ⌘W closes the window.
                "q" | "w" => return self.cmd_action(Shortcut::Quit, window, cx),
                "v" if typing && !setup.sent => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        setup.field.push(&text);
                    }
                    return cx.notify();
                }
                "[" => SetupAct::Back,
                "n" if done => SetupAct::NewSession,
                _ => return,
            };
            return self.setup_act(act, window, cx);
        }
        let act = match key.key {
            "escape" => SetupAct::Close,
            "enter" if done => SetupAct::NewSession,
            "enter" if shut => SetupAct::Check,
            "enter" => SetupAct::Continue,
            _ if typing && !setup.sent && !key.ctrl => {
                setup.field.edit(key.key, key.key_char);
                return cx.notify();
            }
            "up" | "down" => {
                setup.step(key.key == "down");
                return cx.notify();
            }
            "space" if kind == Some(Kind::Tick) => match setup.cursor {
                Some(at) => SetupAct::Choose(at),
                None => return,
            },
            digit => match digit.parse::<usize>() {
                Ok(n @ 1..=9) => SetupAct::Choose(n - 1),
                _ => return,
            },
        };
        self.setup_act(act, window, cx);
    }

    /// The whole window while setup is up. With none of the window's own
    /// actions attached, ⌘K, ⌘/ and ⌘, do nothing.
    pub(super) fn setup_view(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette;
        let Some(setup) = self.setup.as_ref() else {
            return div();
        };
        let view = setup_page::View {
            page: &setup.page,
            rows: &setup.rows,
            phase: setup.phase,
            app_open: setup.app_open,
            notes: &setup.notes,
            landed: &setup.landed,
            cursor: setup.cursor,
            field: setup.field.shown(),
            back: setup.back,
            scroll: &setup.scroll,
            width: f32::from(self.width),
        };
        setup_page::render(&view, &p, cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_any_mouse_down(cx.listener(|root, _, window, cx| window.focus(&root.focus, cx)))
    }
}

/// The flow's side of the pipe: every question blocks its thread until the
/// window answers.
pub(super) struct AppHost {
    events: UnboundedSender<Event>,
    replies: mpsc::Receiver<Reply>,
    cancel: Cancel,
    skip: bool,
}

impl AppHost {
    pub(super) fn pipe(cancel: Cancel) -> (AppHost, mpsc::Sender<Reply>, UnboundedReceiver<Event>) {
        let (events, from_flow) = unbounded_channel();
        let (to_flow, replies) = mpsc::channel();
        let host = AppHost {
            events,
            replies,
            cancel,
            skip: false,
        };
        (host, to_flow, from_flow)
    }

    /// Tell the window. A window that is gone has nothing to hear.
    pub(super) fn tell(&self, event: Event) {
        self.events.send(event).ok();
    }

    fn question(&mut self, q: Question) -> Reply {
        if self.cancel.is_set() {
            return Reply::Cancel;
        }
        self.tell(Event::Ask(q));
        match self.replies.recv() {
            Ok(Reply::SkipAll) => {
                self.skip = true;
                Reply::Cancel
            }
            Ok(reply) => reply,
            Err(_) => Reply::Cancel,
        }
    }

    fn yes_no(&mut self, screen: &'static str, prompt: &str, start: Option<usize>) -> Conf {
        let reply = self.question(Question {
            screen,
            prompt: prompt.into(),
            kind: Kind::Pick,
            choices: vec!["Yes".into(), "No".into()],
            start,
            ticks: Vec::new(),
        });
        match reply {
            Reply::Pick(0) => Conf::Yes,
            Reply::Pick(_) => Conf::No,
            Reply::Back => Conf::Back,
            _ => Conf::Cancel,
        }
    }

    fn typed(&mut self, screen: &'static str, prompt: &str, kind: Kind) -> Reply {
        self.question(Question {
            screen,
            prompt: prompt.into(),
            kind,
            choices: Vec::new(),
            start: None,
            ticks: Vec::new(),
        })
    }
}

fn owned(options: &[&str]) -> Vec<String> {
    options.iter().map(|o| o.to_string()).collect()
}

impl Prompter for AppHost {
    fn confirm(&mut self, screen: &'static str, prompt: &str, default: bool) -> Conf {
        self.yes_no(screen, prompt, Some(usize::from(!default)))
    }

    fn confirm_explicit(&mut self, screen: &'static str, prompt: &str) -> Conf {
        self.yes_no(screen, prompt, None)
    }

    fn select(
        &mut self,
        screen: &'static str,
        prompt: &str,
        options: &[&str],
        default: usize,
    ) -> Pick {
        let reply = self.question(Question {
            screen,
            prompt: prompt.into(),
            kind: Kind::Pick,
            choices: owned(options),
            start: Some(default),
            ticks: Vec::new(),
        });
        match reply {
            Reply::Pick(i) => Pick::Ok(i),
            Reply::Back => Pick::Back,
            _ => Pick::Cancel,
        }
    }

    fn checklist(
        &mut self,
        screen: &'static str,
        prompt: &str,
        options: &[&str],
        defaults: &[usize],
    ) -> Ticks {
        let reply = self.question(Question {
            screen,
            prompt: prompt.into(),
            kind: Kind::Tick,
            choices: owned(options),
            start: Some(0),
            ticks: (0..options.len()).map(|i| defaults.contains(&i)).collect(),
        });
        match reply {
            Reply::Ticks(on) => Ticks::Ok(on),
            Reply::Back => Ticks::Back,
            _ => Ticks::Cancel,
        }
    }

    fn secret(&mut self, screen: &'static str, prompt: &str) -> Hidden {
        match self.typed(screen, prompt, Kind::Secret) {
            Reply::Text(text) if text.is_empty() => Hidden::Skipped,
            Reply::Text(text) => Hidden::Value(text),
            Reply::Back => Hidden::Back,
            _ => Hidden::Cancel,
        }
    }

    fn note(&mut self, screen: &'static str, text: &str) {
        // These two tell a terminal reader what prints next.
        if !matches!(screen, "apply" | "done") {
            self.tell(Event::Note(text.into()));
        }
    }

    /// The step list shows the count.
    fn count(&mut self, _screen: &'static str, _step: usize, _of: usize) {}

    fn progress(&mut self, screen: &'static str, label: &str) {
        if screen != "apply" {
            self.tell(Event::Working(label.into()));
        }
    }
}

/// The chat channels' questions, through the same pages.
struct ChatAsk<'a>(&'a mut AppHost);

impl Ask for ChatAsk<'_> {
    fn say(&mut self, text: &str) {
        self.0.tell(Event::Note(text.into()));
    }

    fn line(&mut self, prompt: &str) -> Option<String> {
        match self.0.typed("messaging", prompt, Kind::Line) {
            Reply::Text(text) => Some(text.trim().to_string()),
            _ => None,
        }
    }

    fn secret(&mut self, prompt: &str) -> Option<String> {
        match self.0.typed("messaging", prompt, Kind::Secret) {
            Reply::Text(text) => Some(text.trim().to_string()).filter(|t| !t.is_empty()),
            _ => None,
        }
    }
}

impl ApplyHost for AppHost {
    fn ask(&mut self) -> Box<dyn Ask + '_> {
        Box::new(ChatAsk(self))
    }

    fn landed(&mut self, row: &Landed) {
        self.tell(Event::Landed(row.clone()));
    }
}

impl Host for AppHost {
    fn at(&mut self, state: &State) {
        self.tell(Event::At {
            rows: wizard::step_rows(state),
            back: state.back_allowed(),
            app_open: wizard::app_exchange_open(state),
        });
    }

    fn phase(&mut self, phase: Phase) {
        self.tell(Event::Phase(phase));
    }

    fn checks(&self) -> Box<dyn Fn(Check<'_>)> {
        let events = self.events.clone();
        Box::new(move |check| {
            if let Check::Started { harness, model } = check {
                let name = wizard::harness_label(harness);
                let with = model.map(|m| format!(" with {m}")).unwrap_or_default();
                events
                    .send(Event::Working(format!("Testing {name}{with}")))
                    .ok();
            }
        })
    }

    fn wiring(&mut self) -> WireOut {
        WireOut::Rows
    }

    fn line(&mut self, text: &str) {
        self.tell(Event::Working(text.into()));
    }

    fn skip_asked(&self) -> bool {
        self.skip
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod setup_tests;
