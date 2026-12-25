//! What one agent's pane says: who it is, what waits on the user, its last
//! message and its session facts. A row with no fact does not draw.

use gpui::{div, prelude::*, rgb, Context, Div};

use super::{
    chat_action, detail_body, fact, heading, host_name, leave, link_fact, open_buttons, prose,
    seat_of, status_glyph, waiting, waits_on, Act,
};
use crate::ui::{self, Role};
use crate::window::Root;
use fno::app_api::client::org_seats::{Machine, Seat, NO_LEAD};
use fno::app_api::web_hq::{Board, OpenQuestion};

/// The last message's cut, in characters.
const MESSAGE_CHARS: usize = 600;

/// One agent's facts, read once per paint.
struct Detail<'a> {
    seat: &'a Seat,
    /// "demo-host · lead lead1".
    place: String,
    title: String,
    /// Node id, epic and project.
    about: Vec<String>,
    plan: Option<String>,
    /// The name of the machine it runs on, when that is another one.
    elsewhere: Option<String>,
    waits: Vec<&'a OpenQuestion>,
    message: Option<(String, String)>,
    /// The session rows that have a fact, in order.
    session: Vec<(&'static str, String)>,
    pr: Option<(u64, Option<String>)>,
}

impl<'a> Detail<'a> {
    fn of(board: &'a Board, key: &str, now: u64) -> Option<Self> {
        let (m, lead, seat) = seat_of(board, key)?;
        let work = seat.work.as_ref();
        let node = work.map(|w| w.id.as_str());
        let row = board
            .plans()
            .iter()
            .chain(board.next())
            .find(|r| node.is_some() && r.id.as_deref() == node);
        let epic = work.and_then(|w| w.epic.clone());
        let about = [
            node.map(str::to_string),
            epic.map(|(id, title)| title.unwrap_or(id)),
            seat.project.clone(),
        ];
        let age = |stamp: &Option<String>| {
            let age = stamp.as_deref().map(|s| ui::age(s, now));
            age.filter(|a| !a.is_empty())
        };
        Some(Detail {
            place: place(m, lead, seat),
            title: work
                .and_then(|w| w.title.clone())
                .unwrap_or_else(|| seat.name.clone()),
            about: about.into_iter().flatten().collect(),
            plan: row.and_then(|r| r.plan_link()).map(str::to_string),
            elsewhere: (!m.local).then(|| host_name(m)),
            waits: waits_on(board, seat.session_id.as_deref(), node),
            message: seat.last_message.as_deref().map(|text| {
                let when =
                    age(&seat.last_message_at).map_or_else(String::new, |a| format!(" · {a} ago"));
                (when, ui::cut(text.trim(), MESSAGE_CHARS))
            }),
            session: [
                ("agent", Some(seat.name.clone())),
                ("harness", seat.harness.clone()),
                ("model", seat.model.clone()),
                ("alive", age(&seat.started_at)),
                ("context", seat.context_pct.map(|p| format!("{p}% used"))),
                ("tokens", seat.tokens.map(ui::count)),
                (
                    "cost",
                    seat.cost_cents
                        .map(|c| format!("${}.{:02}", c / 100, c % 100)),
                ),
            ]
            .into_iter()
            .filter_map(|(label, value)| Some((label, value?)))
            .collect(),
            pr: work.and_then(|w| Some((w.pr?, w.pr_url.clone()))),
            seat,
        })
    }
}

fn place(m: &Machine, lead: &str, seat: &Seat) -> String {
    let host = host_name(m);
    match (seat.role.is_some(), lead) {
        (true, _) => format!("{host} · lead"),
        (false, NO_LEAD) => host,
        (false, lead) => format!("{host} · lead {lead}"),
    }
}

/// The pane for the agent behind `key`. `beside` is true when the map still
/// shows, so the way out reads Close and not a way back.
pub(super) fn render(root: &Root, key: &str, beside: bool, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let label = if beside { "× Close" } else { "‹ Fleet" };
    let out = detail_body().child(leave("hq-agent-close", label, Act::CloseAgent, &p, cx));
    let now = fno::app_api::digest_overlay::now_secs();
    let Some(d) = Detail::of(&root.board, key, now) else {
        let why = match root.board.fleet() {
            Some(_) => "This agent is gone",
            None => "reading…",
        };
        return out.child(ui::quiet(why, &p));
    };
    let chat = match d.elsewhere {
        Some(_) => None,
        None => chat_action(root, d.seat.session_id.as_deref()),
    };
    let state = ui::role(div(), Role::Fact, &p)
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x_1()
        .child(
            div()
                .text_color(rgb(super::map::state_color(&p, d.seat.status)))
                .child(status_glyph(d.seat.status).to_string()),
        )
        .child(format!("{} · {}", d.seat.status, d.place));
    let mut facts = div().flex().flex_col().child(heading("Session", &p));
    for (label, value) in d.session {
        facts = facts.child(fact(label, value, &p));
    }
    if let Some((number, url)) = &d.pr {
        facts = facts.child(link_fact(
            "PR",
            format!("#{number}"),
            url.as_deref(),
            &p,
            cx,
        ));
    }
    out.child(state)
        .child(
            ui::text(d.title, Role::Title, &p)
                .font_family(ui::PROSE)
                .py_1(),
        )
        .child(ui::text(d.about.join(" · "), Role::Meta, &p))
        .children(open_buttons(chat, d.plan.as_deref(), &p, cx))
        .children(d.elsewhere.map(|host| {
            ui::text(format!("On {host}. Open its chat there."), Role::Meta, &p).pt_3()
        }))
        .children(waiting(&d.waits, &p, cx))
        .children(d.message.map(|(when, text)| {
            div()
                .flex()
                .flex_col()
                .child(heading(format!("Last message{when}"), &p))
                .child(prose(text, &p))
        }))
        .child(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno::backlog_model::Inputs;
    use fno::needs_overlay::{QuestionItem, QuestionOrigin, QuestionsFold};
    use serde_json::json;

    #[test]
    fn a_detail_reads_only_the_facts_it_has() {
        let question = |id: &str, session: Option<&str>, node: Option<&str>| QuestionItem {
            id: id.into(),
            title: id.into(),
            state: "open".into(),
            node: node.map(str::to_string),
            origin: Some(QuestionOrigin {
                session_id: session.map(str::to_string),
                ..QuestionOrigin::default()
            }),
            ..QuestionItem::default()
        };
        let fold = QuestionsFold {
            items: vec![
                question("asked by it", Some("s-1"), None),
                question("on its node", None, Some("x-1")),
                question("asked by another", Some("s-2"), Some("x-1")),
            ],
            ..QuestionsFold::default()
        };
        let mut backlog = Inputs::default();
        backlog.rows = fno::node_row::rows_from_values(vec![json!({
            "id": "x-1", "title": "Rate limit the api", "status": "in_progress",
            "plan_path": "/v/p.md", "project": "shop"
        })]);
        let fleet = json!({"machines": [{"host": "u", "local": true, "fresh": true, "sessions": [
            {"name": "builder1", "session_id": "s-1", "harness": "claude", "node": "x-1",
             "status": "writing", "tokens": 25_000_000, "cost_cents": 870,
             "last_message": "On it.", "last_message_at": "2026-12-24T00:00:00Z"}
        ]}]});
        let mut board = Board::default();
        board.record(Ok(fleet), Ok(fold), None, &backlog, 1, &[]);
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-24T00:00:12Z").unwrap();
        let d = Detail::of(&board, "local/s-1", at.timestamp() as u64).unwrap();

        assert_eq!(d.title, "Rate limit the api");
        assert_eq!(d.about, ["x-1", "shop"]);
        assert_eq!(d.place, "u");
        assert!(d.plan.is_some() && d.elsewhere.is_none());
        let waits: Vec<&str> = d.waits.iter().map(|q| q.item.id.as_str()).collect();
        assert_eq!(waits.len(), 2);
        assert!(!waits.contains(&"asked by another"));
        assert_eq!(d.message, Some((" · 12s ago".into(), "On it.".into())));
        let rows: Vec<&str> = d.session.iter().map(|(label, _)| *label).collect();
        assert_eq!(rows, ["agent", "harness", "tokens", "cost"]);
        assert_eq!(d.pr, None);
        assert!(Detail::of(&board, "local/s-9", 0).is_none());
    }
}
