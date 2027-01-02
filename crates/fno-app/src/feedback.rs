//! How words reach a worker's pane: the chat draft's paste, and the diff
//! comments' send, which waits for the server to confirm it.
use super::chat;
use super::chat::composer::Attachment;
use super::diff_notes::{batch, queued, DiffId, NoteState, Store};
use super::hq::ChatMailOutcome;
use super::keys;
use super::link::Link;
use super::window::{MailState, MainView, PendingMail, Root};
use fno::proto::chat_event::SessionKey;
use fno::proto::pane_input::{PaneInputRequest, PaneInputResult};
use fno::proto::{ClientMsg, Command};
use gpui::{ClipboardItem, Context, Task};
use std::path::PathBuf;
use std::time::Duration;

/// How long a diff send waits for the server's word: the mail door's bound.
const CONFIRM_WAIT: Duration = Duration::from_secs(20);

/// The diff comments and the one send they may have in flight. It lives on
/// the Root, outside the diff view, so no change of view loses a comment.
#[derive(Default)]
pub struct Review {
    pub store: Store,
    pub send: Option<Outbound>,
    /// How the last send of a diff ended, until the next one starts.
    pub said: Option<(DiffId, Said)>,
    _clock: Option<Task<()>>,
}

/// One batch on its way to a worker.
pub struct Outbound {
    pub id: DiffId,
    /// The comments in it. They stay queued until the server confirms.
    pub notes: Vec<u64>,
    /// The worker's name.
    pub to: String,
    pane: u64,
    identity: String,
    text: String,
    /// The pane to give the focus back to.
    back: Option<u64>,
    step: Step,
}

/// What a send waits for. The app knows the paste mode of the focused pane
/// alone, so the worker's pane takes the focus first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The layout that puts the worker's pane in focus.
    Focus,
    /// The server's word on the text, by request.
    Text(u64),
    /// Its word on Enter.
    Enter(u64),
}

/// How a send ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub to: String,
    pub count: usize,
    pub end: End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The server took the text and Enter.
    Sent,
    /// It took nothing, for this reason.
    Refused(String),
    /// It took the text and refused Enter.
    NotSubmitted,
    /// No word came back: the text may have landed.
    NotConfirmed,
}

impl Said {
    /// The one line the send bar shows.
    pub fn line(&self) -> String {
        let s = if self.count == 1 { "" } else { "s" };
        let n = format!("{} comment{s}", self.count);
        let to = &self.to;
        match &self.end {
            End::Sent => format!("Sent {n} to {to}."),
            End::Refused(why) => format!("{to} did not take it: {why}. {n} kept."),
            End::NotSubmitted => {
                format!("The text is in the input of {to}, not submitted. {n} kept.")
            }
            End::NotConfirmed => {
                format!("{to} did not confirm. {n} kept. Check the chat before you send again.")
            }
        }
    }
}

/// The diff comments' send: focus the worker's pane, paste in that pane's
/// mode, then Enter once the text is confirmed.
impl Root {
    /// Keep the comments in `path`, and an open draft too when the app
    /// quits or the window closes. A shot and a test window never call it.
    pub(super) fn open_notes(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (store, why) = Store::open(path);
        self.review.store = store;
        if let Some(why) = why {
            self.say(why.to_string(), cx);
        }
        cx.on_app_quit(|root, _| {
            root.stash_notes();
            async {}
        })
        .detach();
        cx.on_release(|root, _| root.stash_notes()).detach();
    }

    fn stash_notes(&mut self) {
        super::diff_view::stash(self, super::diff_view::Leave::Away);
        if let Err(e) = self.review.store.save() {
            eprintln!("fno-app: {e}");
        }
    }

    /// Write the comments. A failure says so; the comments stay in memory.
    pub(super) fn save_notes(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.review.store.save() {
            self.say(e.to_string(), cx);
        }
    }

    /// Whether the send in flight holds this comment, so its card is locked.
    pub(super) fn sending(&self, id: &DiffId, note: u64) -> bool {
        let send = self.review.send.as_ref();
        send.is_some_and(|s| s.id == *id && s.notes.contains(&note))
    }

    /// Send the queued comments to worker `to`, named `name`.
    pub(super) fn send_review(
        &mut self,
        id: DiffId,
        to: &SessionKey,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.review.send.is_some() {
            return;
        }
        let notes = self.review.store.notes(&id);
        let Some(text) = batch(&id.cwd, notes) else {
            return;
        };
        let ids = queued(notes).map(|n| n.id).collect();
        let Some((pane, identity)) = chat::target_pane(self, to).filter(|_| self.link.is_some())
        else {
            self.say(Self::PANE_SEND_REFUSAL.into(), cx);
            return;
        };
        let back = (self.layout.focus != pane).then_some(self.layout.focus);
        self.review.said = None;
        self.review.send = Some(Outbound {
            id,
            notes: ids,
            to: name,
            pane,
            identity,
            text,
            back,
            step: Step::Focus,
        });
        self.review._clock = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CONFIRM_WAIT).await;
            this.update(cx, |root, cx| {
                root.lose_review("its pane did not take the focus", cx)
            })
            .ok();
        }));
        if back.is_some() {
            self.send_for_review(ClientMsg::Command(Command::FocusPane(pane)), cx);
        } else {
            self.paste_review(cx);
        }
    }

    /// A layout landed. The server sends a pane's modes before the layout
    /// that focuses it, so `modes` describes the worker's pane by now.
    pub(super) fn review_on_layout(&mut self, cx: &mut Context<Self>) {
        let focus = self.layout.focus;
        let ready = |s: &Outbound| s.step == Step::Focus && s.pane == focus;
        if self.review.send.as_ref().is_some_and(ready) {
            self.paste_review(cx);
        }
    }

    fn paste_review(&mut self, cx: &mut Context<Self>) {
        let (modes, request_id) = (self.modes, self.next_request());
        let Some(s) = self.review.send.as_mut() else {
            return;
        };
        s.step = Step::Text(request_id);
        // Unbracketed, each newline would type Enter and submit early.
        let text = if modes.bracketed_paste {
            s.text.clone()
        } else {
            s.text.replace('\n', " ")
        };
        let text = s.input(request_id, keys::paste(&text, modes));
        let back = s.back.take();
        self.send_for_review(text, cx);
        if let Some(pane) = back {
            self.send(ClientMsg::Command(Command::FocusPane(pane)));
        }
    }

    /// The server's word on one pane write. One that no diff send waits
    /// for is chat's or an answer's: a refusal shows as a notice.
    pub(super) fn on_pane_input(&mut self, reply: PaneInputResult, cx: &mut Context<Self>) {
        let PaneInputResult {
            request_id,
            pane_id,
            result,
        } = reply;
        let step = self.review.send.as_ref().map(|s| s.step);
        match (step, result) {
            (Some(Step::Text(id)), Ok(())) if id == request_id => self.submit_review(cx),
            (Some(Step::Text(id)), Err(why)) if id == request_id => {
                self.end_review(End::Refused(why), cx);
            }
            (Some(Step::Enter(id)), Ok(())) if id == request_id => self.end_review(End::Sent, cx),
            (Some(Step::Enter(id)), Err(_)) if id == request_id => {
                self.end_review(End::NotSubmitted, cx);
            }
            (_, Err(why)) => self.say(format!("send to pane {pane_id} failed: {why}"), cx),
            (_, Ok(())) => {}
        }
    }

    /// The text landed: Enter follows after the settle, as chat's does.
    fn submit_review(&mut self, cx: &mut Context<Self>) {
        let request_id = self.next_request();
        let Some(s) = self.review.send.as_mut() else {
            return;
        };
        s.step = Step::Enter(request_id);
        let enter = s.input(request_id, b"\r".to_vec());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(chat::SUBMIT_SETTLE).await;
            this.update(cx, |root, cx| {
                let step = root.review.send.as_ref().map(|s| s.step);
                if step == Some(Step::Enter(request_id)) {
                    root.send_for_review(enter, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The link closed or the wait ran out. Text the server may have taken
    /// is not confirmed; a send that never got its pane was refused.
    pub(super) fn lose_review(&mut self, unfocused: &str, cx: &mut Context<Self>) {
        let end = match self.review.send.as_ref().map(|s| s.step) {
            None => return,
            Some(Step::Focus) => End::Refused(unfocused.into()),
            Some(Step::Text(_) | Step::Enter(_)) => End::NotConfirmed,
        };
        self.end_review(end, cx);
    }

    fn end_review(&mut self, end: End, cx: &mut Context<Self>) {
        self.review._clock = None;
        let Some(s) = self.review.send.take() else {
            return;
        };
        if end == End::Sent {
            for note in &s.notes {
                if let Some(note) = self.review.store.note_mut(&s.id, *note) {
                    note.state = NoteState::Sent { to: s.to.clone() };
                }
            }
            self.save_notes(cx);
        }
        let said = Said {
            to: s.to,
            count: s.notes.len(),
            end,
        };
        let shown = self.main == MainView::Diff && self.diff.as_ref().is_some_and(|v| v.id == s.id);
        if !shown {
            self.say(said.line(), cx);
        }
        self.review.said = Some((s.id, said));
        super::diff_view::sync(self);
        cx.notify();
    }

    /// `--shot-diff`: a send in flight, or how one ended.
    pub(super) fn seed_shot_send(&mut self, id: DiffId, notes: Vec<u64>, end: Option<End>) {
        let to = "demo".to_string();
        match end {
            Some(end) => {
                let count = notes.len();
                self.review.said = Some((id, Said { to, count, end }));
            }
            None => {
                self.review.send = Some(Outbound {
                    id,
                    notes,
                    to,
                    pane: 0,
                    identity: String::new(),
                    text: String::new(),
                    back: None,
                    step: Step::Focus,
                });
            }
        }
    }

    fn next_request(&mut self) -> u64 {
        let id = self.chat.next_request;
        self.chat.next_request += 1;
        id
    }

    /// `send`, and the end of the send in flight when the link died of it.
    fn send_for_review(&mut self, msg: ClientMsg, cx: &mut Context<Self>) {
        self.send(msg);
        if self.link.is_none() {
            self.lose_review("the connection closed", cx);
        }
    }
}

impl Outbound {
    fn input(&self, request_id: u64, bytes: Vec<u8>) -> ClientMsg {
        ClientMsg::PaneInput(PaneInputRequest {
            request_id,
            pane: self.pane,
            expected_identity: self.identity.clone(),
            bytes,
        })
    }
}

/// The chat draft's send.
impl Root {
    /// Send the draft through the mail door, addressed to the session's own
    /// mailbox, once a pane to fall back to has already resolved. An
    /// attachment has no mail form and keeps the direct paste-then-Enter
    /// path; a plain text send keeps it too, as the fallback a definite
    /// mail refusal or a dead poll thread replays at once (a merely
    /// unknown outcome never replays one, to avoid sending a turn twice).
    /// Focus moving in between changes nothing. The draft leaves the
    /// composer only after the pane resolved, so a refused send keeps it.
    pub(super) fn submit_chat(&mut self, cx: &mut Context<Self>) {
        if self.refuse_remote_action(cx) {
            return;
        }
        if self.chat.closed.is_some() {
            return;
        }
        let attach_now = self.chat.draft.attachment().cloned();
        if self.chat.draft.text().trim().is_empty()
            && attach_now.is_none()
            && self.chat.draft.files().is_empty()
        {
            return;
        }
        let Some(key) = self.chat.key.clone() else {
            self.say(Self::PANE_SEND_REFUSAL.into(), cx);
            return;
        };
        let Some(((pane, identity), link)) = chat::target_pane(self, &key).zip(self.link.clone())
        else {
            self.say(Self::PANE_SEND_REFUSAL.into(), cx);
            return;
        };
        let attachment = self.chat.draft.take_attachment();
        let files = self.chat.draft.take_files();
        let mut text = self.chat.draft.take();
        for file in files {
            if let Some(path) = file.quoted_path() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&path);
            }
        }
        let sent = text.clone();
        // A send already in flight for this session owns its one pending
        // entry; a second mail dispatch before the first verdict lands
        // would overwrite the text its own refusal needs to fall back to.
        let busy = self
            .chat_mail
            .get(&key)
            .is_some_and(|p| p.state == MailState::Sending);
        let mailable = attachment.is_none() && !text.is_empty() && !busy;
        let mailed = mailable
            && self
                .poller
                .as_ref()
                .is_some_and(|poller| poller.mail_chat(key.clone(), text.clone()));
        if mailed {
            let harness = key.harness.clone();
            self.chat_mail.insert(
                key,
                PendingMail {
                    state: MailState::Sending,
                    text,
                    harness,
                },
            );
        } else {
            // armed names only whether there was a turn to paste, not
            // whether the pane or the link later took it: deliver_feedback's
            // own send runs async and drops a link failure in silence
            // (feedback.rs's `.ok()` on the final Enter). So the line never
            // claims a confirmed send - "pasted", not "sent".
            let armed = self.deliver_feedback(
                pane,
                identity,
                link,
                text,
                attachment,
                key.harness.clone(),
                cx,
            );
            if mailable {
                let state = if armed {
                    MailState::Pasted("no poll thread — pasted".into())
                } else {
                    MailState::Refused(format!("no poll thread — {}", Self::PANE_SEND_REFUSAL))
                };
                self.chat_mail.insert(
                    key.clone(),
                    PendingMail {
                        state,
                        text: String::new(),
                        harness: String::new(),
                    },
                );
            }
        }
        if !sent.is_empty() {
            self.chat.pending.push(sent);
        }
    }

    /// A chat composer mail send's verdict, for session `to`, looked up by
    /// key rather than the shown chat: a session parked, backgrounded, or
    /// since reopened still gets its own pending entry's verdict applied.
    /// A session with no entry (never sent, or already resolved) is
    /// dropped. A refusal re-resolves the pane fresh, rather than trusting
    /// one resolved at send time, since the layout may have moved on by
    /// the time the verdict lands.
    pub(super) fn on_chat_mailed(
        &mut self,
        to: SessionKey,
        outcome: ChatMailOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.chat_mail.get(&to) else {
            return;
        };
        let (text, harness) = (pending.text.clone(), pending.harness.clone());
        let state = match outcome {
            ChatMailOutcome::Sent(text) => MailState::Sent(text),
            // The child may have acted before its outcome became
            // unavailable: replaying the paste here could send the turn
            // twice, so this drops the fallback unplayed.
            ChatMailOutcome::Unknown => MailState::Refused("Delivery outcome unknown.".into()),
            ChatMailOutcome::Refused(reason) => {
                match chat::target_pane(self, &to).zip(self.link.clone()) {
                    // armed only means there was a turn to paste: see the
                    // same note in submit_chat. Never claim "sent".
                    Some(((pane, identity), link)) => {
                        if self.deliver_feedback(pane, identity, link, text, None, harness, cx) {
                            MailState::Pasted(format!("{reason} — pasted"))
                        } else {
                            MailState::Refused(format!("{reason} — {}", Self::PANE_SEND_REFUSAL))
                        }
                    }
                    None => MailState::Refused(format!("{reason} — {}", Self::PANE_SEND_REFUSAL)),
                }
            }
        };
        if let Some(pending) = self.chat_mail.get_mut(&to) {
            pending.state = state;
        }
        cx.notify();
    }

    /// Consumes a pending `--shot-mail` request once `sync_chat` has set a
    /// chat key: `Root` is built before the world's first layout lands, so
    /// seeding at construction time finds no key yet.
    pub(super) fn seed_shot_mail_if_ready(&mut self) {
        if self.chat.key.is_some() {
            if let Some(mail) = self.shot_mail.take() {
                self.seed_shot_mail(mail);
            }
        }
    }

    /// `--shot-mail`: seed the shown chat's send state for a demo frame.
    /// A no-op with no chat key (nothing shown to key the entry on).
    pub(super) fn seed_shot_mail(&mut self, mail: crate::MailShot) {
        let Some(key) = self.chat.key.clone() else {
            return;
        };
        let state = match mail {
            crate::MailShot::Sending => MailState::Sending,
            crate::MailShot::Sent => MailState::Sent("mailed the lead".into()),
            crate::MailShot::Pasted => MailState::Pasted("no lead on this machine — pasted".into()),
            crate::MailShot::Refused => MailState::Refused(format!(
                "no lead on this machine — {}",
                Self::PANE_SEND_REFUSAL
            )),
        };
        self.chat_mail.insert(
            key,
            PendingMail {
                state,
                text: String::new(),
                harness: String::new(),
            },
        );
    }

    pub(super) fn attach_chat_path(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if !path.is_file() {
            self.say("Choose a file to attach".into(), cx);
            return;
        }
        self.chat.draft.attach(Attachment::file(path));
        self.chat_moved(cx);
    }

    pub(super) fn pick_chat_attachment(&mut self, cx: &mut Context<Self>) {
        let key = self.chat.key.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach file".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            drop(this.update(cx, |root, cx| {
                if root.chat.key != key {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        for path in paths {
                            root.attach_chat_path(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => root.say(
                        "The file picker did not open. Try attaching again.".into(),
                        cx,
                    ),
                }
            }));
        })
        .detach();
    }

    /// The refusal every send path says when no pane hosts the session.
    pub(super) const PANE_SEND_REFUSAL: &str =
        "no pane on screen hosts this session: open its pane to send";

    /// Chat's paste-then-Enter send: the text goes through the pane's
    /// paste encoding (newlines flattened when the pane lacks bracketed
    /// paste), an attachment rides the harness's image stroke after its
    /// clipboard write, and Enter follows after the settle. Returns whether
    /// a turn was armed; a caller clears its draft only on true.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn deliver_feedback(
        &mut self,
        pane: u64,
        identity: String,
        link: Link,
        text: String,
        attachment: Option<Attachment>,
        harness: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut text = text;
        // Unbracketed, each newline would type Enter and submit early.
        if !self.modes.bracketed_paste {
            text = text.replace('\n', " ");
        }
        let id = self.chat.next_request;
        let mut next = id + 1;
        self.chat.next_request += if attachment.is_some() { 3 } else { 2 };
        let input = |request_id, bytes| {
            ClientMsg::PaneInput(PaneInputRequest {
                request_id,
                pane,
                expected_identity: identity.clone(),
                bytes,
            })
        };
        if !text.is_empty() {
            self.send(input(id, keys::paste(&text, self.modes)));
        }
        // The image rides as a keystroke, never as pane bytes: the clipboard
        // is restored on the main thread first, so the user's next copy never
        // clobbers it mid-send. The stroke precedes Enter with its own settle,
        // so the harness reads the clipboard before the submit lands.
        let stroke = match (attachment.as_ref(), Self::image_paste_key(&harness)) {
            (Some(att), Some(bytes)) => {
                let image = gpui::Image::from_bytes(att.format, (*att.bytes).clone());
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                let msg = input(next, bytes.to_vec());
                next += 1;
                Some(msg)
            }
            (Some(_), None) => {
                self.say(
                    format!("no verified image paste for {harness}; the text went alone"),
                    cx,
                );
                None
            }
            (None, _) => None,
        };
        // Enter only when a turn exists to submit: text typed, or an image
        // pasted onto the harness. An image-only draft on a harness with no
        // verified stroke sends nothing, so a bare Enter never submits the
        // pane's stale input.
        let enter = (!text.is_empty() || stroke.is_some()).then(|| input(next, b"\r".to_vec()));
        let armed = enter.is_some();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(chat::SUBMIT_SETTLE).await;
            if let Some(msg) = stroke {
                if link.send(&msg).is_err() {
                    return; // the link died: an Enter would type into a dead pane
                }
                cx.background_executor().timer(chat::SUBMIT_SETTLE).await;
            }
            if let Some(enter) = enter {
                link.send(&enter).ok();
            }
        })
        .detach();
        armed
    }

    /// The keystroke each harness TUI reads the clipboard image with, where
    /// verified. All three read Ctrl+V: claude's `chat:imagePaste`, and
    /// codex (0.166.0) plus opencode measured live on 2026-11-18 in a tmux
    /// probe: the byte inserts the clipboard image into their composers.
    fn image_paste_key(harness: &str) -> Option<&'static [u8]> {
        match harness {
            "claude" | "codex" | "opencode" => Some(b"\x16"),
            _ => None,
        }
    }
}
