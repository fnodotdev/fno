//! The mail actions of the chat and the right pane: band and body folds,
//! the card's Reply banner, and opening the Mail panel.

use gpui::Context;

use super::right_pane;
use super::window::{Action, MailState, MainView, Root};

impl Root {
    pub(super) fn mail_act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::ToggleMailBand(i) => {
                let open = &mut self.chat.conv.band_open;
                if !open.remove(&i) {
                    open.insert(i);
                }
                self.chat.list.splice(i..i + 1, 1);
            }
            Action::ToggleMailBody(b, m) => {
                let open = &mut self.chat.conv.mail_open;
                if !open.remove(&(b, m)) {
                    open.insert((b, m));
                }
                self.chat.list.splice(b..b + 1, 1);
            }
            Action::ReplyMail { sender, id } => self.mail_reply = Some((sender, id)),
            Action::MailReplyCancel => self.mail_reply = None,
            Action::OpenMail => {
                self.right.mode = right_pane::Mode::Mail;
                self.right.saved.open = true;
                // A view with no right pane would swallow the click.
                if !right_pane::mounted(self) {
                    self.show(MainView::Chat, cx);
                }
            }
            _ => {}
        }
    }

    /// A reply banner routes the draft through the mail reply door: the
    /// message id is the address, the pane path never runs. True when the
    /// draft was taken as a reply.
    pub(super) fn send_mail_reply(&mut self) -> bool {
        let Some((_sender, reply_id)) = self.mail_reply.take() else {
            return false;
        };
        let text = self.chat.draft.take();
        let sent = self
            .poller
            .as_ref()
            .is_some_and(|poller| poller.mail_reply(&reply_id, text));
        self.mail = Some(if sent {
            MailState::Sending
        } else {
            MailState::Refused("no board poll: cannot reply".into())
        });
        true
    }
}
