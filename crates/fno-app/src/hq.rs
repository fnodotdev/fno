//! The command center reads, off the UI thread: the fleet, the open
//! questions and the backlog, the same three reads the web bridge feeds into
//! the shared HQ board. Answers go through `needs_overlay::answer`, the one
//! writer the TUI calls.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use fno::app_api::token_totals::{self, TokenTotals, TotalsError};
use fno::app_api::web_hq::Board;
use fno::backlog_model::Inputs;
use fno::needs_overlay::AnswerPick;
use fno::proto::chat_event::SessionKey;
use fno::proto::AgentRow;

/// The fleet and question reads, at the bridge's own cadence. Measured on
/// a 38-seat fleet: `needs` takes about 1 CPU-second a call, so a 10 s cycle
/// would hold a tenth of a core.
const POLL_EVERY: Duration = Duration::from_secs(60);
/// The backlog gather reads every graph row, the costliest of the three. The
/// board takes only titles and PR links from it, so it may lag.
const BACKLOG_EVERY: Duration = Duration::from_secs(300);

/// One slice of the token count, and how long until the next one: soon while
/// files are left to read, rarely once the count is whole.
const COUNT_SLICE: Duration = Duration::from_secs(20);
const COUNT_EVERY: Duration = Duration::from_secs(60);
const RECOUNT_EVERY: Duration = Duration::from_secs(3_600);

/// When the token count may read: while HQ is on screen in an active window.
/// `stop` is what the reader checks between two files.
#[derive(Default)]
pub struct CountGate {
    state: Mutex<GateState>,
    changed: Condvar,
    stop: AtomicBool,
}

#[derive(Default)]
struct GateState {
    on_screen: bool,
    active: bool,
    allowed: bool,
    closed: bool,
}

impl GateState {
    fn open(&self) -> bool {
        self.on_screen && self.active && self.allowed && !self.closed
    }
}

impl CountGate {
    fn set(&self, change: impl FnOnce(&mut GateState)) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut state);
        self.stop.store(!state.open(), Ordering::Relaxed);
        self.changed.notify_all();
    }

    pub fn set_on_screen(&self, on: bool) {
        self.set(|s| s.on_screen = on);
    }

    /// The count may read this user's transcripts at all. Off until told, so
    /// a shot's window starts no read.
    pub fn allow(&self) {
        self.set(|s| s.allowed = true);
    }

    /// End the count for good.
    pub fn close(&self) {
        self.set(|s| s.closed = true);
    }

    fn is_closed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
    }

    /// Wait until the count may read and `from` has come. False once closed.
    fn wait(&self, from: Instant) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.closed {
                return false;
            }
            let left = from.saturating_duration_since(Instant::now());
            let open = state.open();
            if open && left.is_zero() {
                return true;
            }
            // Shut, only a change can open it. Open, the clock can too.
            let nap = if open { left } else { RECOUNT_EVERY };
            state = self
                .changed
                .wait_timeout(state, nap)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The token count's own thread, behind everything else on the machine. It
/// hands each slice to the poll thread and never holds that thread up.
fn count_tokens(gate: &CountGate, asks: &tokio::sync::mpsc::WeakUnboundedSender<Ask>) {
    token_totals::lower_this_thread();
    let mut next = Instant::now();
    while gate.wait(next) {
        let pause = match token_totals::advance(COUNT_SLICE, &gate.stop) {
            Ok(totals) => {
                let whole = totals.is_whole();
                let sent = asks
                    .upgrade()
                    .filter(|_| !gate.is_closed())
                    .is_some_and(|asks| asks.send(Ask::Tokens(totals)).is_ok());
                if !sent {
                    return;
                }
                if whole {
                    RECOUNT_EVERY
                } else {
                    COUNT_EVERY
                }
            }
            Err(TotalsError::NoHome) => return,
            Err(TotalsError::Busy) => COUNT_EVERY,
            Err(TotalsError::Io(e)) => {
                eprintln!("fno-app: the token count failed: {e}");
                RECOUNT_EVERY
            }
        };
        next = Instant::now() + pause;
    }
}

pub enum Reply {
    /// The poll thread's board after a read. It folds off the UI thread.
    Board(Box<Board>),
    /// The answer door's receipt for question `id`.
    Answered { id: String, receipt: String },
    /// Why the answer door refused question `id`.
    Refused { id: String, why: String },
    /// The composer's send verdict: the porcelain's own line, or why the
    /// send never left.
    Mailed { ok: bool, text: String },
    /// The reply door's verdict. The reply comes back with it, so a refusal
    /// can hand the text to the composer again.
    MailReplied {
        reply: MailReply,
        verdict: fno::app_api::mail_door::MailVerdict,
    },
    /// The user's unread rows, `None` when the read broke: the badge hides
    /// on a broken read rather than showing a lying zero.
    MailUnread(Option<Vec<fno::app_api::mail_door::UnreadRow>>),
    /// The newest bus messages for the thread list, `None` when the read broke.
    MailThreads(Option<Vec<fno::app_api::mail_door::UnreadRow>>),
    /// The chat composer's mail-door send verdict for session `to`, echoed
    /// back so a reply for a chat the window has since left is dropped
    /// rather than applied to whatever chat now shows.
    ChatMailed {
        to: SessionKey,
        outcome: ChatMailOutcome,
    },
}

/// A chat composer mail send's outcome. `Unknown` is kept apart from
/// `Refused`: the child may have acted before its outcome became
/// unavailable, so replaying the paste fallback on it could duplicate a
/// turn that already landed.
pub enum ChatMailOutcome {
    Sent(String),
    Unknown,
    Refused(String),
}

/// The machine the app runs on, then its first lead: who the composer's
/// message routes to. A machine with no lead refuses the send.
pub fn owning_lead(fleet: Option<&fno::app_api::client::org_seats::Fleet>) -> Option<String> {
    let machine = fleet?.machines.iter().find(|m| m.local)?;
    machine.leads.first().map(|l| l.name.clone())
}

/// One HQ composer send to the owning lead. Awaited inline in the poll
/// loop: rarer than a chat send, so blocking on it is accepted.
async fn mail_hq(board: &Board, text: String) -> Reply {
    match owning_lead(board.fleet()) {
        None => Reply::Mailed {
            ok: false,
            text: "no lead on this machine".into(),
        },
        Some(lead) => {
            mailed(fno::app_api::mail_door::send(&lead, fno::app_api::mail_door::FROM, &text).await)
        }
    }
}

/// One chat composer mail send, off the poll loop: unlike `mail_hq`,
/// every chat send goes through this, so awaiting it inline would
/// stall the board refresh and every other ask for up to mail_door's own
/// timeout on each one. The verdict reports back through `out`.
fn spawn_chat_mail(out: UnboundedSender<Reply>, to: SessionKey, text: String) {
    tokio::spawn(async move {
        let sent = fno::app_api::mail_door::send(
            &to.session_id,
            fno::app_api::mail_door::FROM_CHAT,
            &text,
        )
        .await;
        let outcome = match sent {
            fno::app_api::mail_door::MailVerdict::Sent(receipt)
            | fno::app_api::mail_door::MailVerdict::Queued(receipt) => {
                ChatMailOutcome::Sent(receipt)
            }
            fno::app_api::mail_door::MailVerdict::Unknown => ChatMailOutcome::Unknown,
            fno::app_api::mail_door::MailVerdict::Refused(reason) => {
                ChatMailOutcome::Refused(reason)
            }
        };
        out.send(Reply::ChatMailed { to, outcome }).ok();
    });
}

enum Ask {
    Refresh,
    Answer {
        id: String,
        pick: AnswerPick,
    },
    Mail {
        text: String,
    },
    /// A slice of the token count landed.
    Tokens(TokenTotals),
    /// A chat composer send, addressed to its own session rather than the
    /// owning lead.
    ChatMail {
        to: SessionKey,
        text: String,
    },
    MailReply(MailReply),
}

/// One reply to a mail card: who wrote the mail, its id, and the answer.
#[derive(Debug, Clone, PartialEq)]
pub struct MailReply {
    pub sender: String,
    pub id: String,
    pub text: String,
}

/// Read the fleet and the questions, and the backlog unless `backlog` is
/// given, together, and record them into `board`. Returns the backlog read
/// so a caller can reuse it.
pub async fn read(
    board: &mut Board,
    agents: &[AgentRow],
    backlog: Option<Arc<Inputs>>,
) -> Arc<Inputs> {
    let graph = fno::backlog_view::graph_path();
    let gather = async {
        match backlog {
            Some(b) => b,
            None => Arc::new(fno::backlog_model::gather(&graph, agents.to_vec()).await),
        }
    };
    let (fleet, questions, mine, requests, backlog) = tokio::join!(
        fno::app_api::client::org_seats::read_fleet(),
        fno::needs_overlay::questions_now(),
        fno::needs_overlay::mine_now(),
        fno::requests_model::gather(),
        gather,
    );
    let measured_at = chrono::Utc::now().timestamp().max(0) as u64;
    board.record(fleet, questions, mine, &backlog, measured_at, agents);
    board.record_requests(requests);
    backlog
}

/// What the user reads when the door cannot say whether the mail left.
pub(crate) const UNKNOWN_OUTCOME: &str =
    "Delivery outcome unknown. Check the recipient before sending again.";

/// A mail door's verdict as the reply the window shows.
fn mailed(verdict: fno::app_api::mail_door::MailVerdict) -> Reply {
    use fno::app_api::mail_door::MailVerdict;
    match verdict {
        MailVerdict::Sent(text) | MailVerdict::Queued(text) => Reply::Mailed { ok: true, text },
        MailVerdict::Unknown => Reply::Mailed {
            ok: false,
            text: UNKNOWN_OUTCOME.into(),
        },
        MailVerdict::Refused(text) => Reply::Mailed { ok: false, text },
    }
}

/// The user's mail rides the board's beat: the unread rows for the badge and
/// the recent rows for the thread list. A broken read sends `None`. False
/// when the window is gone.
async fn send_mail(out: &UnboundedSender<Reply>) -> bool {
    let unread = fno::app_api::mail_door::unread(None).await;
    if out.send(Reply::MailUnread(unread)).is_err() {
        return false;
    }
    let threads = fno::app_api::mail_door::threads().await;
    out.send(Reply::MailThreads(threads)).is_ok()
}

/// One card reply, beside the poll loop so a slow door never holds a read.
fn spawn_mail_reply(out: UnboundedSender<Reply>, reply: MailReply) {
    tokio::spawn(async move {
        let verdict = fno::app_api::mail_door::reply(&reply.id, &reply.text).await;
        // A closed window has nobody left to tell.
        out.send(Reply::MailReplied { reply, verdict }).ok();
    });
}

/// The poll thread's handle. Dropping it stops the thread at its next wake.
pub struct Poller {
    asks: UnboundedSender<Ask>,
    roster: Arc<Mutex<Vec<AgentRow>>>,
    active: Arc<AtomicBool>,
    gate: Arc<CountGate>,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.gate.close();
    }
}

impl Poller {
    /// Start the thread. It reads at once, then every [`POLL_EVERY`] while
    /// the window is active, and again right after each answer and each
    /// activation, so an answered question drops at once and a returning
    /// user sees fresh rows. The token count starts beside it, on a thread of
    /// its own that `gate` holds.
    pub fn start(gate: Arc<CountGate>) -> std::io::Result<(Poller, UnboundedReceiver<Reply>)> {
        let (asks, mut ask_rx) = unbounded_channel();
        let (out, replies) = unbounded_channel();
        let roster = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicBool::new(true));
        gate.set(|s| s.active = true);
        // Weak: this thread alone must not keep the poll thread waiting for
        // asks after the handle is gone.
        let (count_gate, count_asks) = (gate.clone(), asks.downgrade());
        let (shared, awake) = (roster.clone(), active.clone());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("fno-app-hq".into())
            .spawn(move || {
                rt.block_on(async move {
                    let mut backlog: Option<(Arc<Inputs>, Instant)> = None;
                    let mut board = Board::default();
                    let mut due = true;
                    let mut next = tokio::time::Instant::now();
                    loop {
                        if due {
                            next = tokio::time::Instant::now() + POLL_EVERY;
                            let agents = shared.lock().map(|r| r.clone()).unwrap_or_default();
                            let cached = backlog
                                .as_ref()
                                .filter(|(_, at)| at.elapsed() < BACKLOG_EVERY)
                                .map(|(b, _)| b.clone());
                            let fresh = cached.is_none();
                            let read_back = read(&mut board, &agents, cached).await;
                            if fresh {
                                backlog = Some((read_back, Instant::now()));
                            }
                            if out.send(Reply::Board(Box::new(board.clone()))).is_err() {
                                return;
                            }
                            if !send_mail(&out).await {
                                return;
                            }
                        }
                        due = match tokio::time::timeout_at(next, ask_rx.recv()).await {
                            Ok(None) => return,
                            Ok(Some(Ask::Refresh)) => true,
                            // No read is due for it, and the next one keeps
                            // its time.
                            Ok(Some(Ask::Tokens(totals))) => {
                                board.set_tokens(totals);
                                if out.send(Reply::Board(Box::new(board.clone()))).is_err() {
                                    return;
                                }
                                false
                            }
                            Ok(Some(Ask::Answer { id, pick })) => {
                                let reply = match fno::needs_overlay::answer(&id, pick).await {
                                    Ok(receipt) => Reply::Answered { id, receipt },
                                    Err(why) => Reply::Refused { id, why },
                                };
                                if out.send(reply).is_err() {
                                    return;
                                }
                                true
                            }
                            Ok(Some(Ask::Mail { text })) => {
                                if out.send(mail_hq(&board, text).await).is_err() {
                                    return;
                                }
                                true
                            }
                            Ok(Some(Ask::MailReply(reply))) => {
                                spawn_mail_reply(out.clone(), reply);
                                true
                            }
                            Ok(Some(Ask::ChatMail { to, text })) => {
                                spawn_chat_mail(out.clone(), to, text);
                                true
                            }
                            // An inactive window reads nothing until it returns.
                            Err(_) => {
                                next = tokio::time::Instant::now() + POLL_EVERY;
                                awake.load(Ordering::Relaxed)
                            }
                        };
                    }
                })
            })?;
        // With no thread for it, the strip shows no token figure.
        if let Err(e) = std::thread::Builder::new()
            .name("fno-app-tokens".into())
            .spawn(move || count_tokens(&count_gate, &count_asks))
        {
            eprintln!("fno-app: the token count did not start: {e}");
        }
        Ok((
            Poller {
                asks,
                roster,
                active,
                gate,
            },
            replies,
        ))
    }

    /// The roster the next backlog read joins sessions against.
    pub fn set_roster(&self, agents: &[AgentRow]) {
        if let Ok(mut r) = self.roster.lock() {
            *r = agents.to_vec();
        }
    }

    /// Pause the timed reads while the window is inactive; read at once
    /// when it becomes active again.
    pub fn set_active(&self, active: bool) {
        let was = self.active.swap(active, Ordering::Relaxed);
        self.gate.set(|s| s.active = active);
        if active && !was {
            let _ = self.asks.send(Ask::Refresh);
        }
    }

    /// One answer, a choice or the user's words, off the UI thread. The
    /// verdict comes back as [`Reply::Answered`] or [`Reply::Refused`].
    /// False when the poll thread is gone.
    pub fn answer(&self, id: String, pick: AnswerPick) -> bool {
        self.asks.send(Ask::Answer { id, pick }).is_ok()
    }

    /// Route one composer message to the owning lead, off the UI thread.
    /// The verdict comes back as [`Reply::Mailed`]. False when the poll
    /// thread is gone: the caller refuses up front instead of waiting on a
    /// receipt that never lands.
    pub fn mail(&self, text: String) -> bool {
        self.asks.send(Ask::Mail { text }).is_ok()
    }

    /// Route one card reply through the reply door, off the UI thread. The
    /// verdict comes back as [`Reply::MailReplied`]. Same refusal posture as
    /// [`Poller::mail`].
    pub fn mail_reply(&self, reply: MailReply) -> bool {
        self.asks.send(Ask::MailReply(reply)).is_ok()
    }

    /// Route one chat composer send to session `to`'s own mailbox, off the
    /// UI thread. The verdict comes back as [`Reply::ChatMailed`]. False
    /// when the poll thread is gone: the caller falls back to the paste
    /// path at once instead of waiting on a receipt that never lands.
    pub fn mail_chat(&self, to: SessionKey, text: String) -> bool {
        self.asks.send(Ask::ChatMail { to, text }).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::MainView;

    #[test]
    fn the_token_count_reads_only_while_hq_shows_in_an_active_window() {
        let gate = CountGate::default();
        let stopped = || gate.stop.load(Ordering::Relaxed);
        gate.set_on_screen(true);
        assert!(stopped(), "an inactive window counts nothing");
        gate.set(|s| s.active = true);
        assert!(stopped(), "a shot is never allowed to count");
        gate.allow();
        assert!(!stopped() && gate.wait(Instant::now()));
        gate.set_on_screen(false);
        assert!(stopped(), "leaving HQ stops the count at the next file");
        gate.set_on_screen(true);
        gate.close();
        assert!(stopped() && !gate.wait(Instant::now()));

        // A switch to a remote host ends the poll. The next one counts again.
        let mut page = crate::hq_page::State::default();
        page.allow_count();
        page.gate(MainView::Orchestration).close();
        let next = page.gate(MainView::Orchestration);
        next.set(|s| s.active = true);
        assert!(next.wait(Instant::now()));
    }
}
