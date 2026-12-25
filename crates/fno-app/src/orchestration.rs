//! The HQ view: one page over the message row. `hq_page` draws the pages;
//! this file routes the row's draft to the owning lead and the keys to
//! whichever of the two takes them.

use gpui::{div, prelude::*, rgb, Context, Div};

use super::chat::composer::Draft;
use super::hq_page::{self, Act};
use super::keys::Key;
use super::ui::{self, Role};
use super::window::{Action, MailState, Root};

/// The HQ composer: a hairline-split row under the page, a `to:` chip
/// naming the owning lead, the draft line with a caret, and the send state.
/// Enter routes the draft through the poll thread's mail door.
fn composer(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let target = super::hq::owning_lead(root.board.fleet())
        .unwrap_or_else(|| "no lead on this machine".into());
    let mut out = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .pb_2()
        .pt_1()
        .border_t_1()
        .border_color(rgb(p.border));
    match &root.mail {
        Some(MailState::Sending) => {
            out = out.child(ui::text("sending", Role::Meta, &p).text_color(rgb(p.muted)))
        }
        Some(MailState::Sent(v)) => {
            out = out.child(ui::text(v.clone(), Role::Meta, &p).text_color(rgb(p.ok)))
        }
        // The HQ composer never falls back to a paste: it has no pane to
        // paste into. Kept for MailState's exhaustive match.
        Some(MailState::Pasted(v)) => {
            out = out.child(ui::text(v.clone(), Role::Meta, &p).text_color(rgb(p.muted)))
        }
        Some(MailState::Refused(v)) => {
            out = out.child(ui::text(v.clone(), Role::Fact, &p).text_color(rgb(p.error)))
        }
        None => {}
    }
    let draft = root.board_draft.text();
    let (body, role) = if draft.is_empty() {
        ("message the lead".to_string(), Role::Meta)
    } else {
        (draft.to_string(), Role::Body)
    };
    out.child(
        div()
            .id("hq-message")
            // A question's own field gives the keys back on this click.
            .on_click(cx.listener(|root, _, _, cx| root.act(Action::Hq(Act::TypeMessage), cx)))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(ui::tag(format!("to: {target}"), p.accent, &p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .child(ui::text(body, role, &p))
                    .when(!super::answer::takes_keys(root), |d| {
                        d.child(div().text_color(rgb(p.faint)).child("|"))
                    }),
            ),
    )
}

/// A key in orchestration mode edits the mail draft. An IME draft takes the
/// keys.
pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) {
    if root.board_draft.marked().is_some() {
        return;
    }
    let (shift, cmd) = (key.shift, key.cmd);
    // An empty message row leaves the page its own keys.
    if root.board_draft.is_empty() && !cmd && hq_page::key(root, key.key) {
        cx.stop_propagation();
        cx.notify();
        return;
    }
    match key.key {
        "enter" if !shift && !cmd && !key.ctrl => {
            // A whitespace draft stays put, as chat's submit does; a real
            // one goes out through the same action a click would take, so
            // the send records its usage event.
            if !root.board_draft.text().trim().is_empty() {
                let text = root.board_draft.take();
                root.act(Action::Mail(text), cx);
            }
        }
        "escape" if !root.board_draft.is_empty() => {
            root.board_draft = Draft::default();
            cx.stop_propagation();
            cx.notify();
        }
        "backspace" => root.board_draft.backspace(),
        "delete" => root.board_draft.delete(),
        "left" => root.board_draft.left(shift),
        "right" => root.board_draft.right(shift),
        "home" => root.board_draft.home(shift),
        "end" => root.board_draft.end(shift),
        _ => {
            // Only real text lands in the one-line draft: named keys kept
            // their control characters (shift-enter's `\r`, tab's `\t`),
            // which would ship to the mail door verbatim.
            if let Some(ch) = key
                .key_char
                .filter(|t| !cmd && !key.ctrl && !t.chars().any(char::is_control))
            {
                root.board_draft.replace_selection(ch);
                cx.stop_propagation();
            } else {
                return;
            }
        }
    }
    cx.notify();
}

/// The open page, with the message row under it.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(hq_page::render(root, cx))
        .child(composer(root, cx))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_composer_routes_to_the_local_machines_first_lead() {
        use fno::app_api::client::org_seats::{Fleet, Lead, Machine};
        let mut m = Machine::default();
        m.local = true;
        m.leads = vec![
            Lead {
                name: "philip".into(),
                seats: vec![],
            },
            Lead {
                name: "gus".into(),
                seats: vec![],
            },
        ];
        let fleet = Fleet {
            machines: vec![m],
            ..Default::default()
        };
        assert_eq!(
            super::super::hq::owning_lead(Some(&fleet)).as_deref(),
            Some("philip")
        );
        assert_eq!(super::super::hq::owning_lead(None), None);
    }
}
