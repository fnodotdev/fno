//! The answer sheet: one question, its choices, a free-text answer, over a
//! dimmed window. The key sheet's overlay look: a centered panel, the title
//! and an esc hint on top, the choices headed in the accent, the recommended
//! one marked with the accent chevron and its tag, a field for the user's
//! own words, and Answer/Later. Esc, Later or a click outside closes it;
//! Answer submits the picked choice with the typed words as notes, or the
//! words alone, the option path the board rows already ride.

use gpui::{
    div, prelude::*, px, rgb, rgba, Context, Div, ElementId, FontWeight, MouseButton, Stateful,
};

use super::chat::composer::Draft;
use super::hq_page::Page;
use super::keys::Key;
use super::ui::{self, Role};
use super::window::{Action, AnswerState, MainView, Root};
use fno::needs_overlay::{AnswerPick, QuestionItem, QuestionOption};

/// The sheet panel's width.
const SHEET_W: f32 = 560.0;

/// The sheet's held state: which question, which choice the user picked,
/// and what they typed. `pick` feeds Action::PickAnswer; the draft feeds
/// the words path.
pub(super) struct Sheet {
    pub(super) id: String,
    pub(super) pick: Option<u32>,
    pub(super) draft: Draft,
    /// The question shows on the HQ Work page, not over the window.
    pub(super) inline: bool,
    /// The user clicked into an inline question's field, so it has the keys.
    pub(super) typing: bool,
}

impl Sheet {
    /// A fresh sheet for one question: nothing picked, nothing typed.
    pub(super) fn new(id: String) -> Self {
        Self {
            id,
            pick: None,
            draft: Draft::default(),
            inline: false,
            typing: false,
        }
    }

    /// The sheet of a question the Work page shows.
    pub(super) fn inline(id: String) -> Self {
        Self {
            inline: true,
            ..Self::new(id)
        }
    }
}

/// True while a sheet covers the window.
pub(super) fn covers(root: &Root) -> bool {
    root.answer.as_ref().is_some_and(|s| !s.inline)
}

/// True when typed keys and a paste belong to the sheet. An inline question
/// has them only after a click into its field, while it is on screen: the
/// message row under it keeps them otherwise.
pub(super) fn takes_keys(root: &Root) -> bool {
    let Some(sheet) = root.answer.as_ref() else {
        return false;
    };
    let on_screen = || {
        root.main == MainView::Orchestration
            && root.hq.page == Page::Work
            && root.board.questions().iter().any(|q| q.item.id == sheet.id)
    };
    !sheet.inline || (sheet.typing && on_screen())
}

/// The sheet over a dimmed window. The body reads the board's open list; a
/// question that left it renders the gone state, so a sheet opened on a
/// stale row explains itself instead of dying quietly.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let q = root
        .answer
        .as_ref()
        .and_then(|s| root.board.questions().iter().find(|q| q.item.id == s.id));
    let body = match q {
        Some(q) => sheet(&q.item, root, cx),
        None => gone(root, cx),
    };
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x0000_0066))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|root, _, _, cx| root.act(Action::CloseAnswer, cx)),
        )
        .child(body)
}

/// The sheet's gone state: the board no longer lists the question, so the
/// panel explains itself instead of dying quietly.
fn gone(root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    div()
        .id("answer-sheet")
        .flex()
        .flex_col()
        .gap_2()
        .w(px(SHEET_W))
        .px_4()
        .py_3()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel))
        .font_family(ui::MONO)
        .text_size(px(ui::BODY))
        .child(ui::text("the question left the board", Role::Meta, &p))
        .child(
            ui::button("answer-later-gone", "Later", ui::Button::Quiet, &p)
                .on_click(cx.listener(|root, _, _, cx| root.act(Action::CloseAnswer, cx))),
        )
}

/// The sheet body for one open question.
fn sheet(q: &QuestionItem, root: &Root, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let state = root.answers.get(&q.id);
    let sending = matches!(
        state,
        Some(AnswerState::Sending(_)) | Some(AnswerState::SendingWords)
    );
    let now = fno::app_api::digest_overlay::now_secs();
    let mut out = div()
        .id("answer-sheet")
        .flex()
        .flex_col()
        .gap_1()
        .w(px(SHEET_W))
        .px_4()
        .py_3()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel))
        .font_family(ui::MONO)
        .text_size(px(ui::BODY))
        // A click on the panel stays on it: the scrim behind closes, this
        // panel does not.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(ui::cut(&q.title, 56)),
                )
                .child(ui::kbd("esc close", &p)),
        );
    if let Some(line) = subtitle(q, root, now) {
        out = out.child(ui::text(line, Role::Meta, &p));
    }
    if let Some(body) = body_text(q) {
        out = out.child(
            div()
                .font_family(ui::PROSE)
                .text_size(px(13.0))
                .text_color(rgb(p.fg))
                .child(body.to_string()),
        );
    }
    if !q.options.is_empty() {
        out = out.child(
            ui::role(div(), Role::Label, &p)
                .pt(px(10.0))
                .text_color(rgb(p.accent))
                .child("Choices"),
        );
    }
    for o in &q.options {
        out = out.child(choice_row(o, q, Action::PickAnswer(o.n), root, cx));
    }
    if let Some(AnswerState::Refused(why)) = state {
        let line = ui::text(format!("answer refused: {why}"), Role::Fact, &p);
        out = out.child(line.text_color(rgb(p.error)));
    }
    if !sending {
        out = out.child(field(q, root)).child(buttons(root, cx));
    }
    out
}

/// The question past its first line, which the title already shows.
pub(super) fn body_text(q: &QuestionItem) -> Option<&str> {
    let body = q.body.as_deref()?.trim();
    let rest = body.strip_prefix(q.title.as_str()).unwrap_or(body).trim();
    (!rest.is_empty()).then_some(rest)
}

/// Where a sent answer stands. None while the question still takes one.
pub(super) fn progress(state: Option<&AnswerState>) -> Option<String> {
    match state? {
        AnswerState::Sending(n) => Some(format!("sending option {n}…")),
        AnswerState::SendingWords => Some("sending your answer…".into()),
        AnswerState::Done(n) => Some(format!("answered: option {n}")),
        AnswerState::DoneWords => Some("answered".into()),
        AnswerState::Refused(_) => None,
    }
}

/// The sheet held for this question, if any.
fn held<'a>(q: &QuestionItem, root: &'a Root) -> Option<&'a Sheet> {
    root.answer.as_ref().filter(|s| s.id == q.id)
}

/// One choice row: the picked dot, the recommended chevron, the option's
/// text, and the recommended tag. A click runs `pick`; sending is apart.
pub(super) fn choice_row(
    o: &QuestionOption,
    q: &QuestionItem,
    pick: Action,
    root: &Root,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = root.palette;
    let sheet_pick = held(q, root).and_then(|s| s.pick);
    let recommended = q.recommendation.as_ref().map(|r| r.option);
    let picked = sheet_pick == Some(o.n);
    let is_rec = recommended == Some(o.n);
    let (glyph, glyph_color) = if picked {
        ("●".to_string(), p.accent)
    } else if is_rec {
        ("▸".to_string(), p.accent)
    } else {
        ("○".to_string(), p.faint)
    };
    let id = format!("answer-choice-{}", o.n);
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .px_2()
        .py(px(5.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .when(picked, |d| d.bg(rgb(p.row_fill)))
        .hover(move |s| s.bg(rgb(p.row_fill)))
        .active(move |s| s.bg(rgb(p.pressed)))
        .on_click(cx.listener(move |root, _, _, cx| root.act(pick.clone(), cx)))
        .child(
            div()
                .flex_none()
                .w(root.adv * 2.0)
                .text_color(rgb(glyph_color))
                .child(glyph),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_family(ui::PROSE)
                        .text_size(px(13.0))
                        .child(o.text.clone()),
                )
                .when_some(o.next.clone().filter(|n| !n.is_empty()), |d, next| {
                    d.child(ui::text(next, Role::Meta, &p))
                }),
        )
        .when(is_rec && !picked, |d| {
            d.child(ui::tag("Recommended", p.accent, &p))
        })
}

/// The free-text line: a raised field with the typed words or the
/// placeholder and a caret.
pub(super) fn field(q: &QuestionItem, root: &Root) -> Div {
    let p = root.palette;
    let sheet = held(q, root);
    let caret = sheet.is_some_and(|s| !s.inline || s.typing);
    let draft = sheet
        .map(|s| s.draft.text().trim().to_string())
        .unwrap_or_default();
    let (text, role) = if draft.is_empty() {
        ("or type your own answer".to_string(), Role::Hint)
    } else {
        (draft, Role::Body)
    };
    div()
        .mt_2()
        .px_2()
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(rgb(p.raised))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(ui::role(div().flex_1().min_w_0(), role, &p).child(text))
                .when(caret, |d| {
                    d.child(div().text_color(rgb(p.faint)).child("|"))
                }),
        )
}

/// Answer and Later.
fn buttons(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    div()
        .flex()
        .flex_row()
        .gap_2()
        .pt_1()
        .child(
            ui::button("answer-submit", "Answer", ui::Button::Primary, &p)
                .on_click(cx.listener(|root, _, _, cx| root.act(Action::SubmitAnswer, cx))),
        )
        .child(
            ui::button("answer-later", "Later", ui::Button::Quiet, &p)
                .on_click(cx.listener(|root, _, _, cx| root.act(Action::CloseAnswer, cx))),
        )
}

/// The sheet's subtitle: `handle · model · age`, the asker's model joined
/// off the live roster. A piece with no source drops out of the line.
pub(super) fn subtitle(q: &QuestionItem, root: &Root, now: u64) -> Option<String> {
    let asker = q.asker.as_ref()?;
    let model = asker
        .session_id
        .as_deref()
        .and_then(|sid| {
            root.layout
                .agents
                .iter()
                .find(|a| a.harness_session_id.as_deref() == Some(sid))
        })
        .map(|a| {
            fno::app_api::client::card_line::card_facts(a, now)
                .model
                .unwrap_or_else(|| a.harness.clone().unwrap_or_default())
        })
        .filter(|m| !m.is_empty());
    let mut parts: Vec<String> = Vec::new();
    parts.push(asker.handle.clone());
    if let Some(m) = model {
        parts.push(m);
    }
    let age = ui::age(&q.created_at, now);
    if !age.is_empty() {
        parts.push(format!("{age} ago"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The sheet's keys. True when the sheet took the key: escape closes, enter
/// submits, the editing keys and clean text land in the draft, the grammar
/// the board composer edits with. A cmd or ctrl key falls through, so the
/// shortcuts keep running under the sheet.
pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) -> bool {
    if !takes_keys(root) {
        return false;
    }
    let Some(sheet) = root.answer.as_mut() else {
        return false;
    };
    if sheet.draft.marked().is_some() {
        return true;
    }
    let (shift, cmd) = (key.shift, key.cmd);
    let mut action = None;
    match key.key {
        // The question stays on the page, so escape only leaves its field.
        "escape" if sheet.inline => sheet.typing = false,
        "escape" => action = Some(Action::CloseAnswer),
        "enter" if !shift && !cmd && !key.ctrl => action = Some(Action::SubmitAnswer),
        "backspace" => sheet.draft.backspace(),
        "delete" => sheet.draft.delete(),
        "left" => sheet.draft.left(shift),
        "right" => sheet.draft.right(shift),
        "home" => sheet.draft.home(shift),
        "end" => sheet.draft.end(shift),
        _ => {
            let clean = key
                .key_char
                .filter(|t| !cmd && !key.ctrl && !t.chars().any(char::is_control));
            match clean {
                Some(ch) => sheet.draft.replace_selection(ch),
                None => return false,
            }
        }
    }
    if let Some(a) = action {
        root.act(a, cx);
    }
    cx.notify();
    true
}

/// An answer sent or landed takes no second send; a refusal takes a retry.
pub(super) fn in_flight_or_done(state: Option<&AnswerState>) -> bool {
    matches!(
        state,
        Some(
            AnswerState::Sending(_)
                | AnswerState::SendingWords
                | AnswerState::Done(_)
                | AnswerState::DoneWords
        )
    )
}

/// The Answer button and Enter: the picked choice wins and the typed
/// words ride beside it as notes. The in-flight and answered states land
/// in the same map the board rows read, so every surface stops
/// double-answering together.
pub(super) fn submit(root: &mut Root, cx: &mut Context<Root>) {
    let Some(sheet) = root.answer.as_ref() else {
        return;
    };
    let (id, pick) = (sheet.id.clone(), sheet.pick);
    let words = sheet.draft.text().trim().to_string();
    if root.poller.is_none() {
        root.say("no board poll: cannot answer".into(), cx);
        return;
    }
    if in_flight_or_done(root.answers.get(&id)) {
        return;
    }
    let (answer, state) = if let Some(option) = pick {
        (
            AnswerPick::Option(option, (!words.is_empty()).then_some(words)),
            AnswerState::Sending(option),
        )
    } else if !words.is_empty() {
        (AnswerPick::Words(words), AnswerState::SendingWords)
    } else {
        root.say("pick a choice or type your answer".into(), cx);
        return;
    };
    let sent = root
        .poller
        .as_ref()
        .is_some_and(|poller| poller.answer(id.clone(), answer));
    if sent {
        root.answers.insert(id, state);
    } else {
        root.say("the board poll stopped: cannot answer".into(), cx);
    }
    cx.notify();
}
