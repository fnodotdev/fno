//! The mail actions of the chat and the right pane: band and body folds,
//! the card's Reply banner, and opening the Mail panel.

use gpui::Context;

use fno::app_api::mail_door::MailVerdict;

use super::hq::MailReply;
use super::right_pane;
use super::window::{MainView, Root};

/// What a click on a mail band, card, reply banner or the Mail icon does.
#[derive(Debug, Clone, PartialEq)]
pub enum MailAct {
    /// Open or close one band.
    ToggleBand(usize),
    /// Open or close one mail body inside a band: (band row, turn).
    ToggleBody(usize, usize),
    /// The card's Reply: the composer answers this message.
    Reply { sender: String, id: String },
    /// Drop the reply banner.
    ReplyCancel,
    /// Open the Mail panel in the right pane.
    Open,
}

impl MailAct {
    pub fn click_id(&self) -> &'static str {
        match self {
            MailAct::ToggleBand(_) => "toggle_mail_band",
            MailAct::ToggleBody(..) => "toggle_mail_body",
            MailAct::Reply { .. } => "reply_mail",
            MailAct::ReplyCancel => "mail_reply_cancel",
            MailAct::Open => "open_mail",
        }
    }
}

impl Root {
    pub(super) fn mail_act(&mut self, action: MailAct, cx: &mut Context<Self>) {
        match action {
            MailAct::ToggleBand(i) => {
                let open = &mut self.chat.conv.band_open;
                if !open.remove(&i) {
                    open.insert(i);
                }
                self.chat.list.splice(i..i + 1, 1);
            }
            MailAct::ToggleBody(b, m) => {
                let open = &mut self.chat.conv.mail_open;
                if !open.remove(&(b, m)) {
                    open.insert((b, m));
                    // A run of one has no fold yet. Mark it open, so the next
                    // mail that joins never hides the card being read.
                    self.chat.conv.band_open.insert(b);
                }
                self.chat.list.splice(b..b + 1, 1);
            }
            MailAct::Reply { sender, id } => self.chat.reply = Some((sender, id)),
            MailAct::ReplyCancel => self.chat.reply = None,
            MailAct::Open => {
                self.right.mode = right_pane::Mode::Mail;
                self.right.saved.open = true;
                // A view with no right pane would swallow the click.
                if !right_pane::mounted(self) {
                    self.show(MainView::Chat, cx);
                }
            }
        }
    }

    /// A reply banner routes the draft through the mail reply door: the
    /// message id is the address, the pane path never runs. True when the
    /// banner owned this send; the draft stays put if it could not leave.
    pub(super) fn send_mail_reply(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((sender, id)) = self.chat.reply.clone() else {
            return false;
        };
        if self.chat.draft.attachment().is_some() || !self.chat.draft.files().is_empty() {
            self.say(
                "A mail reply carries text only: remove the attachment".into(),
                cx,
            );
            return true;
        }
        let reply = MailReply {
            sender,
            id,
            text: self.chat.draft.text().to_string(),
        };
        if self.poller.as_ref().is_some_and(|p| p.mail_reply(reply)) {
            self.chat.draft.take();
            self.chat.reply = None;
        } else {
            self.say("no board poll: cannot reply".into(), cx);
        }
        true
    }

    /// The reply door answered. A refused reply returns to the composer, or
    /// to the clipboard when the user has typed something new since.
    pub(super) fn mail_replied(
        &mut self,
        reply: MailReply,
        verdict: MailVerdict,
        cx: &mut Context<Self>,
    ) {
        let why = match verdict {
            MailVerdict::Sent(receipt) | MailVerdict::Queued(receipt) => {
                return self.say(receipt, cx)
            }
            // The mail may have left, so the text is not handed back.
            MailVerdict::Unknown => return self.say(super::hq::UNKNOWN_OUTCOME.into(), cx),
            MailVerdict::Refused(why) => why,
        };
        let sender = reply.sender.clone();
        if self.chat.draft.is_empty() && self.chat.reply.is_none() {
            self.chat.draft.replace_selection(&reply.text);
            self.chat.reply = Some((reply.sender, reply.id));
            self.say(format!("Reply to {sender} not sent: {why}"), cx);
        } else {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(reply.text));
            self.say(
                format!("Reply to {sender} not sent, text copied: {why}"),
                cx,
            );
        }
    }
}
