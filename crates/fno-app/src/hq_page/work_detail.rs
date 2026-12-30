//! What one question or one node says on the Work page.

use gpui::{div, prelude::*, px, rgb, Context, Div};

use super::work::{plan_color, plan_glyph, plan_state, wave_cell, Row, Section};
use super::{
    chat_action, detail_body, fact, heading, host_name, leave, link_fact, open_buttons, prose,
    seat_on, status_glyph, waiting, Act,
};
use crate::answer;
use crate::ui::{self, Role};
use crate::window::{Action, AnswerState, Root};
use fno::app_api::web_hq::{OpenQuestion, WorkRow};

/// The description's cut, in characters.
const DETAILS_CHARS: usize = 1_500;

pub(super) fn render(
    root: &Root,
    section: Section,
    row: Row,
    beside: bool,
    cx: &mut Context<Root>,
) -> Div {
    let out = detail_body().when(!beside, |d| {
        d.child(leave(
            "hq-work-back",
            "‹ Work",
            Act::CloseItem,
            &root.palette,
            cx,
        ))
    });
    match row {
        Row::Question(q) => question(out, q, root, cx),
        Row::Node(n) => node(out, section, n, root, cx),
    }
}

fn title(text: &str, root: &Root) -> Div {
    ui::text(text.to_string(), Role::Title, &root.palette)
        .font_family(ui::PROSE)
        .py_1()
}

fn node(out: Div, section: Section, n: &WorkRow, root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let id = n.id.as_deref().unwrap_or_default();
    let status = n.status.as_deref().unwrap_or_default();
    let waves = wave_cell(n.waves, n.current_wave);
    let now = fno::app_api::digest_overlay::now_secs();
    let where_ = [
        Some(section.name()),
        Some(id),
        n.epic.as_deref(),
        n.project.as_deref(),
    ];
    let where_ = where_.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let state = ui::role(div(), Role::Body, &p)
        .flex()
        .flex_row()
        .gap_2()
        .child(
            div()
                .text_color(rgb(plan_color(status, &p)))
                .child(plan_glyph(status).to_string()),
        )
        .child(plan_state(status))
        .child(ui::text(format!("· {waves}"), Role::Meta, &p));
    let chat = chat_action(root, n.session_id.as_deref());

    let agent = div().flex().flex_col().child(heading("Agent", &p));
    let agent = match (seat_on(&root.board, id), &n.holder) {
        (Some((m, s)), _) => {
            let glyph = div()
                .text_color(rgb(super::map::state_color(&p, s.status)))
                .child(status_glyph(s.status).to_string());
            let name = div()
                .flex()
                .flex_row()
                .gap_2()
                .child(glyph)
                .child(format!("{}, {}", s.name, s.status));
            let active = s.last_message_at.as_deref().map(|at| ui::age(at, now));
            agent
                .child(fact("name", name, &p))
                .child(fact("machine", host_name(m), &p))
                .children(
                    active
                        .filter(|a| !a.is_empty())
                        .map(|a| fact("active", format!("{a} ago"), &p)),
                )
        }
        (None, Some(holder)) => agent.child(fact("name", holder.clone(), &p)),
        (None, None) => agent.child(ui::quiet("No agent works on this now.", &p)),
    };

    let pr = n.pr.map(|number| {
        let state = n.pr_state.as_ref().map(|s| format!(" {s}"));
        let text = format!("#{number}{}", state.unwrap_or_default());
        link_fact("PR", text, n.pr_url.as_deref(), &p, cx)
    });
    let blocked = (!n.blocked_by.is_empty()).then(|| n.blocked_by.join(", "));
    let work = div()
        .flex()
        .flex_col()
        .child(heading("Work", &p))
        .children(n.priority.clone().map(|v| fact("priority", v, &p)))
        .child(fact("waves", waves, &p))
        .children(pr)
        .children(blocked.map(|v| fact("blocked by", v, &p)));

    let asked: Vec<&OpenQuestion> = root
        .board
        .questions_newest_first()
        .into_iter()
        .filter(|q| q.item.node.as_deref() == Some(id))
        .collect();
    out.child(ui::text(where_, Role::Fact, &p))
        .child(title(n.title.as_deref().unwrap_or(id), root))
        .child(state)
        .children(open_buttons(chat, n.plan_link(), &p, cx))
        .child(agent)
        .child(work)
        .children(waiting(&asked, &p, cx))
        .children(n.details.as_deref().map(|text| {
            div()
                .flex()
                .flex_col()
                .child(heading("What it is", &p))
                .child(prose(ui::cut(text, DETAILS_CHARS), &p))
        }))
}

fn question(out: Div, open: &OpenQuestion, root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let q = &open.item;
    let now = fno::app_api::digest_overlay::now_secs();
    let asked = match answer::subtitle(q, root, now) {
        Some(who) => format!("Question · asked by {who}"),
        None => "Question".to_string(),
    };
    let asker = q.asker.as_ref().and_then(|a| a.session_id.as_deref());
    let session = q.origin.as_ref().and_then(|o| o.session_id.as_deref());
    let session = session.or(asker);
    let chat = chat_action(root, session);
    let mut out = out
        .child(ui::text(asked, Role::Fact, &p))
        .child(title(&q.title, root))
        .children(answer::body_text(q).map(|b| prose(b.to_string(), &p).py_1()))
        .child(heading("Answer", &p));
    let state = root.answers.get(&q.id);
    if let Some(AnswerState::Refused(why)) = state {
        out = out.child(
            ui::text(format!("answer refused: {why}"), Role::Fact, &p).text_color(rgb(p.error)),
        );
    }
    if let Some(line) = answer::progress(state) {
        out = out.child(ui::quiet(line, &p));
    } else {
        for o in &q.options {
            let pick = Action::Hq(Act::Pick(o.n));
            out = out.child(
                div()
                    .mb_1()
                    .rounded(px(4.0))
                    .bg(rgb(p.raised))
                    .child(answer::choice_row(o, q, pick, root, cx)),
            );
        }
        let mut send = div().flex().flex_row().gap_2().pt_3().child(
            ui::button("hq-send-answer", "Send answer", ui::Button::Primary, &p)
                .on_click(cx.listener(|root, _, _, cx| root.act(Action::Hq(Act::SendAnswer), cx))),
        );
        if let Some(chat) = chat {
            send = send.child(
                ui::button("hq-question-chat", "Open chat", ui::Button::Quiet, &p)
                    .on_click(cx.listener(move |root, _, _, cx| root.act(chat.clone(), cx))),
            );
        }
        out = out
            .child(
                answer::field(q, root)
                    .id("hq-answer-field")
                    .cursor_text()
                    .on_click(
                        cx.listener(|root, _, _, cx| root.act(Action::Hq(Act::TypeAnswer), cx)),
                    ),
            )
            .child(send);
    }
    let why = q.recommendation.as_ref().filter(|r| !r.why.is_empty());
    let out = out.children(why.map(|r| {
        div()
            .flex()
            .flex_col()
            .child(heading(format!("Why option {}", r.option), &p))
            .child(prose(r.why.clone(), &p))
    }));
    let about = [q.node.clone(), q.node_title.clone()];
    let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let facts = [
        ("node", Some(about).filter(|a| !a.is_empty())),
        ("machine", q.host.clone()),
        ("no answer", q.on_silence.clone()),
    ];
    let mut facts = facts
        .into_iter()
        .filter_map(|(label, value)| Some((label, value?)))
        .peekable();
    if facts.peek().is_none() {
        return out;
    }
    let mut section = div().flex().flex_col().child(heading("About", &p));
    for (label, value) in facts {
        section = section.child(fact(label, value, &p));
    }
    out.child(section)
}
