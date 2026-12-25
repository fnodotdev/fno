//! The diff comments a reviewer queues in the diff view, and the one
//! message they leave as.
use super::chat;
use super::chat::composer::Attachment;
use super::hq::ChatMailOutcome;
use super::keys;
use super::link::Link;
use super::window::{MailState, PendingMail, Root};
use fno::proto::chat_event::SessionKey;
use fno::proto::{self, ClientMsg};
use gpui::{ClipboardItem, Context};

/// One queued comment: the file, the line it names, whether that line is
/// a deleted one (whose number names the old file, not the new one the
/// agent reads), the words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub path: String,
    pub line: u64,
    pub deleted: bool,
    pub text: String,
}

/// The diff comments queued for one session, in queue order. Held in
/// memory, so a restart drops it; only a send clears it.
#[derive(Debug, Default, Clone)]
pub struct Queue {
    rows: Vec<Comment>,
}

impl Queue {
    /// Queue one comment, in queue order.
    pub fn push(&mut self, row: Comment) {
        self.rows.push(row);
    }

    pub fn contains(&self, path: &str, line: u64, deleted: bool) -> bool {
        self.rows
            .iter()
            .any(|r| r.path == path && r.line == line && r.deleted == deleted)
    }

    pub fn toggle(&mut self, row: Comment) {
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| r.path == row.path && r.line == row.line && r.deleted == row.deleted)
        {
            self.rows.remove(i);
        } else {
            self.push(row);
        }
    }

    pub fn rows(&self) -> &[Comment] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The batch as one message: a header line, then one `path:line  text`
    /// line per comment, sorted by file then line, so one file's comments
    /// read in line order; a deleted line reads `path:line (deleted line)`,
    /// so the agent never reads its number against the new file. None when
    /// the queue is empty, so an empty send sends nothing. The queue itself
    /// keeps queue order; only the batch reads sorted.
    pub fn batch(&self) -> Option<String> {
        if self.rows.is_empty() {
            return None;
        }
        let mut rows = self.rows.clone();
        rows.sort_unstable_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
        let mut out = format!("Diff comments ({}):", self.rows.len());
        for r in &rows {
            out.push('\n');
            let mark = if r.deleted { " (deleted line)" } else { "" };
            out.push_str(&format!("{}:{}{}  {}", r.path, r.line, mark, r.text));
        }
        Some(out)
    }

    /// Empty the queue. The send runs it, never the queue itself.
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}

/// The send path both the chat draft and the diff-comment batch run,
/// extracted from the window so the two cannot drift.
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

    /// The refusal both send paths say when no pane hosts the session,
    /// named once so the chat draft and the comment batch cannot drift.
    pub(super) const PANE_SEND_REFUSAL: &str =
        "no pane on screen hosts this session: open its pane to send";

    /// The paste-then-Enter send the chat draft and the diff-comment batch
    /// both run, so the two cannot drift: the text goes through the pane's
    /// paste encoding (newlines flattened when the pane lacks bracketed
    /// paste), an attachment rides the harness's image stroke after its
    /// clipboard write, and Enter follows after the settle. Returns whether
    /// a turn was armed; a caller clears its draft or queue only on true.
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
            ClientMsg::PaneInput(proto::pane_input::PaneInputRequest {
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

    /// The diff view's Send feedback: the queue's batch as one
    /// paste-then-Enter to the session's pane. An empty queue sends
    /// nothing; with no pane hosting the session it refuses and keeps
    /// every comment; an armed send clears the queue.
    pub(super) fn send_feedback(&mut self, cx: &mut Context<Self>) {
        let (text, key) = match self.diff.as_ref() {
            Some(v) => match v.batch() {
                Some(t) => (t, v.recipient.clone()),
                None => return,
            },
            None => return,
        };
        let Some(((pane, identity), link)) = chat::target_pane(self, &key).zip(self.link.clone())
        else {
            self.say(Self::PANE_SEND_REFUSAL.into(), cx);
            return;
        };
        if self.deliver_feedback(pane, identity, link, text, None, key.harness.clone(), cx) {
            if let Some(v) = self.diff.as_mut() {
                v.queue.clear();
                v.selected.clear();
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(path: &str, line: u64, text: &str) -> Comment {
        Comment {
            path: path.into(),
            line,
            deleted: false,
            text: text.into(),
        }
    }

    #[test]
    fn two_comments_batch_into_one_message_in_line_order_then_clear() {
        let mut q = Queue::default();
        assert_eq!(q.batch(), None);
        // Queued out of line order: 40 first, 38 second. The batch must
        // still read the file's comments in line order.
        q.push(comment("src/app.rs", 40, "rename this"));
        // A comment on a deleted line says so, so the agent never reads
        // its old-file number against the new file.
        q.push(Comment {
            path: "src/app.rs".into(),
            line: 38,
            deleted: true,
            text: "delete that".into(),
        });
        let msg = q.batch().expect("a nonempty queue batches");
        // One header, then one row per comment, line order within the file:
        // two lines plus the header, joined by single newlines.
        let lines: Vec<&str> = msg.lines().collect();
        assert_eq!(lines.len(), 3, "one header plus one row per comment");
        let [header, delete_row, rename_row] = lines.as_slice() else {
            panic!("want 3 lines, got {}", lines.len())
        };
        assert_eq!(*header, "Diff comments (2):");
        assert_eq!(*delete_row, "src/app.rs:38 (deleted line)  delete that");
        assert_eq!(*rename_row, "src/app.rs:40  rename this");
        q.clear();
        assert_eq!(q.len(), 0);
        assert_eq!(q.batch(), None);
    }

    #[test]
    fn selection_toggles_by_file_line_and_side() {
        let mut q = Queue::default();
        let old = Comment {
            deleted: true,
            ..comment("src/app.rs", 38, "-old")
        };
        let new = comment("src/app.rs", 38, "+new");
        q.toggle(old.clone());
        q.toggle(new.clone());
        assert_eq!(q.len(), 2);
        q.toggle(old);
        assert_eq!(q.rows(), &[new]);
        assert!(q.batch().unwrap().contains("src/app.rs:38  +new"));
        q.clear();
        assert_eq!(q.batch(), None);
    }
}
