//! The diff comments a reviewer queues in the diff view, and the one
//! message they leave as.
use super::chat;
use super::chat::composer::Attachment;
use super::hq::ChatMailOutcome;
use super::keys;
use super::link::Link;
use super::window::{MailState, Root};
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
        // A send already in flight owns the single `mail_fallback` slot;
        // a second mail dispatch before its verdict lands would overwrite
        // it with this turn's text, losing the first turn's own fallback.
        let busy = matches!(self.chat.mail, Some(MailState::Sending));
        let mailable = attachment.is_none() && !text.is_empty() && !busy;
        let mailed = mailable
            && self
                .poller
                .as_ref()
                .is_some_and(|poller| poller.mail_chat(key.session_id.clone(), text.clone()));
        if mailed {
            self.chat.mail = Some(MailState::Sending);
            self.chat.mail_fallback = Some(chat::MailFallback {
                pane,
                identity,
                link,
                text,
                harness: key.harness.clone(),
            });
        } else {
            if mailable {
                self.chat.mail = Some(MailState::Refused(
                    "no poll thread: pasted instead (fallback)".into(),
                ));
            }
            self.deliver_feedback(
                pane,
                identity,
                link,
                text,
                attachment,
                key.harness.clone(),
                cx,
            );
        }
        if !sent.is_empty() {
            self.chat.pending.push(sent);
        }
    }

    /// A chat composer mail send's verdict, for session `to`. A chat
    /// parked, or restored, since the send carries its own mail state
    /// along (`chat::Parked`), so this still applies correctly if the
    /// window has come back to it; a reply for a session no longer shown
    /// anywhere is dropped.
    pub(super) fn on_chat_mailed(
        &mut self,
        to: String,
        outcome: ChatMailOutcome,
        cx: &mut Context<Self>,
    ) {
        if self.chat.key.as_ref().map(|k| k.session_id.as_str()) != Some(to.as_str()) {
            return;
        }
        match outcome {
            ChatMailOutcome::Sent(text) => {
                self.chat.mail = Some(MailState::Sent(text));
                self.chat.mail_fallback = None;
            }
            // The child may have acted before its outcome became
            // unavailable: replaying the paste here could send the turn
            // twice, so this drops the fallback unplayed.
            ChatMailOutcome::Unknown => {
                self.chat.mail = Some(MailState::Refused("Delivery outcome unknown.".into()));
                self.chat.mail_fallback = None;
            }
            ChatMailOutcome::Refused(text) => {
                if let Some(fb) = self.chat.mail_fallback.take() {
                    self.chat.mail = Some(MailState::Refused(format!(
                        "{text} — pasted instead (fallback)"
                    )));
                    self.deliver_feedback(
                        fb.pane,
                        fb.identity,
                        fb.link,
                        fb.text,
                        None,
                        fb.harness,
                        cx,
                    );
                } else {
                    self.chat.mail = Some(MailState::Refused(text));
                }
            }
        }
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
            Some(v) => match v.queue.batch() {
                Some(t) => (t, v.key.clone()),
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
    fn an_empty_queue_batches_nothing() {
        let q = Queue::default();
        assert_eq!(q.batch(), None);
    }
}
