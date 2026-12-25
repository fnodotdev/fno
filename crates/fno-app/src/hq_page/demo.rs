//! What a shot's sample fleet holds. The rows are made up; the board that
//! reads them is the real one, so a shot paints the real fold. This is the
//! only place in HQ with sample figures.

use serde_json::{json, Value};

use super::{two_panes, work, Act, MapView, Metric, Page, Period};
use crate::window::Root;
use crate::HqShot;
use fno::app_api::token_totals::{TokenCell, TokenTotals};
use fno::app_api::web_hq::Board;
use fno::backlog_model::Inputs;
use fno::needs_overlay::{
    QuestionAsker, QuestionItem, QuestionOption, QuestionOrigin, QuestionRecommendation,
    QuestionsFold,
};
use fno::proto::{AgentBadge, AgentRow};

/// The board a shot shows, and the same agents as this window's own rows.
pub(crate) struct DemoFleet {
    pub(crate) board: Board,
    pub(crate) agents: Vec<AgentRow>,
}

/// Name, state, machine, project, node, harness, model.
type Agent = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const HERE: &str = "demo-host";
const THERE: &str = "studio";
const OPUS: &str = "claude-opus-5-6";
const SOL: &str = "gpt-6.1-sol";

const AGENTS: [Agent; 10] = [
    ("lead1", "writing", HERE, "shop", "", "claude", OPUS),
    (
        "builder1", "writing", HERE, "shop", "x-1111", "claude", OPUS,
    ),
    ("fixer", "writing", HERE, "shop", "x-5555", "codex", SOL),
    (
        "builder2", "writing", HERE, "shop", "x-2222", "claude", OPUS,
    ),
    ("reviewer", "quiet", HERE, "shop", "", "codex", SOL),
    (
        "scout",
        "quiet",
        HERE,
        "docs",
        "x-8888",
        "opencode",
        "glm-5.3-flash",
    ),
    (
        "tester1", "writing", THERE, "payments", "x-6666", "claude", OPUS,
    ),
    (
        "porter", "writing", THERE, "payments", "x-7777", "codex", SOL,
    ),
    (
        "writer",
        "parked",
        THERE,
        "docs",
        "x-4444",
        "claude",
        "claude-sonnet-5-6",
    ),
    (
        "runner",
        "quiet",
        THERE,
        "site",
        "",
        "claude",
        "claude-sonnet-5-6",
    ),
];

/// Id, title, status, waves, wave, epic, what it is.
type Plan = (
    &'static str,
    &'static str,
    &'static str,
    u64,
    u64,
    &'static str,
    &'static str,
);

const PLANS: [Plan; 7] = [
    ("x-1111", "Rate limit the checkout api per key", "in_progress", 3, 2, "x-eeee",
        "Each api key gets its own request budget at checkout, so one noisy partner cannot slow the rest."),
    ("x-2222", "Retry webhooks with backoff", "in_review", 2, 2, "x-ffff",
        "A failed webhook tries again after 1, 5 and 25 minutes."),
    ("x-3333", "Split the payments module out", "blocked", 3, 0, "x-9999",
        "Payments gets its own module and its own ledger."),
    ("x-4444", "Show tax per line on the receipt", "design", 0, 0, "",
        "Each line on the receipt names its own tax."),
    ("x-5555", "Show the declined card reason", "in_progress", 1, 1, "x-eeee",
        "A shopper sees why the bank said no."),
    ("x-6666", "Test refunds against both ledgers", "in_progress", 2, 1, "x-9999",
        "Every refund is checked in the old ledger and the new one."),
    ("x-7777", "Move refund rows to the new ledger", "in_progress", 2, 1, "x-9999",
        "Refund rows move over in batches of a thousand."),
];

const READY: [(&str, &str, &str, u64); 5] = [
    ("x-aaaa", "Add an audit log for refunds", "p1", 1),
    ("x-bbbb", "Cache product search for 60 seconds", "p2", 1),
    ("x-cccc", "Support Apple Pay on the checkout page", "p2", 2),
    ("x-dddd", "Move image resizing to a worker", "p3", 1),
    ("x-8888", "Document the refund audit flow", "p3", 1),
];

/// Asker, node, minutes ago, title, options, why the first is best.
type Ask = (
    &'static str,
    &'static str,
    i64,
    &'static str,
    &'static [&'static str],
    &'static str,
);

const ASKS: [Ask; 3] = [
    (
        "builder1",
        "x-1111",
        12,
        "Rotate the checkout key now, or after the sale?",
        &[
            "Rotate now",
            "Wait until Monday",
            "Rotate only the test key",
        ],
        "Two callers still use the old key. Both can switch today.",
    ),
    (
        "builder2",
        "x-2222",
        40,
        "Keep the old webhook path for one more release?",
        &["Keep it for one release", "Remove it now"],
        "One partner still calls it.",
    ),
    (
        "",
        "x-3333",
        125,
        "Which ledger owns refunds after the split?",
        &["Payments", "Orders"],
        "Payments already writes the refund rows.",
    ),
];

/// `n` agents: the first ten are named, and the rest fill the same projects.
fn agents(n: usize) -> Vec<(String, Agent)> {
    (0..n)
        .filter_map(|i| {
            let like = *AGENTS.get(i % AGENTS.len())?;
            // The two-agent fleet is a lead and a builder on this machine.
            let name = match i / AGENTS.len() {
                0 => like.0.to_string(),
                round => format!("{}-{}", like.0, round + 1),
            };
            Some((name, like))
        })
        .collect()
}

impl DemoFleet {
    /// `now` is the app's clock, which a shot freezes.
    pub(crate) fn new(count: usize, now: u64) -> DemoFleet {
        let agents = agents(count);
        let rows: Vec<AgentRow> = agents
            .iter()
            .enumerate()
            .filter(|(_, (_, a))| a.2 == HERE)
            .map(|(i, (name, a))| AgentRow {
                name: name.clone(),
                harness: Some(a.5.into()),
                model: Some(a.6.into()),
                harness_session_id: Some(session(name)),
                pane_id: Some(1_000 + i as u64),
                badge: (a.1 == "writing").then_some(AgentBadge::Working),
                node: (i < AGENTS.len() && !a.4.is_empty()).then(|| a.4.to_string()),
                ..AgentRow::default()
            })
            .collect();
        let mut backlog = Inputs::default();
        backlog.rows = fno::node_row::rows_from_values(nodes());
        backlog.order = backlog.rows.iter().filter_map(|r| r.id.clone()).collect();
        let mut board = Board::default();
        board.record(
            Ok(fleet(&agents, now)),
            Ok(questions(&agents, now)),
            Some(Vec::new()),
            &backlog,
            now,
            &rows,
        );
        board.set_tokens(TokenTotals::of(tokens(), 100, 100));
        DemoFleet {
            board,
            agents: rows,
        }
    }
}

/// A number that looks picked at random and is the same on every run.
fn noise(n: u64) -> u64 {
    let n = (n + 7).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (n ^ (n >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9) >> 40
}

/// About 48B tokens over 84 days, on the harnesses the real count covers.
fn tokens() -> Vec<TokenCell> {
    let today = chrono::Local::now().date_naive();
    let models = [
        ("claude", OPUS, 77_000_000),
        ("codex", SOL, 30_000_000),
        ("claude", "claude-sonnet-5-6", 17_000_000),
    ];
    (0..84)
        .flat_map(|back| {
            models.map(|(harness, model, size)| {
                let tokens = size * (1 + noise(back) % 9);
                TokenCell {
                    day: today.checked_sub_days(chrono::Days::new(back)),
                    harness: harness.into(),
                    model: Some(model.into()),
                    tokens,
                    cache_read: tokens / 100 * 94,
                }
            })
        })
        .collect()
}

fn session(name: &str) -> String {
    format!("demo-{name}")
}

fn ago(now: u64, minutes: i64) -> String {
    let at = chrono::DateTime::from_timestamp(now as i64, 0).unwrap_or_default();
    (at - chrono::Duration::minutes(minutes)).to_rfc3339()
}

fn fleet(agents: &[(String, Agent)], now: u64) -> Value {
    let sessions = |host: &str| -> Vec<Value> {
        let here = agents.iter().enumerate().filter(|(_, (_, a))| a.2 == host);
        here.map(|(i, (name, a))| {
            let writing = a.1 == "writing";
            // Only the first ten work a node: a node has one agent.
            let node = Some(a.4).filter(|n| i < AGENTS.len() && !n.is_empty());
            json!({
                "name": name, "session_id": session(name), "harness": a.5, "model": a.6,
                "status": a.1, "project": a.3, "node": node,
                "role": (name == "lead1").then_some("L2 shop"),
                "parent": (a.3 == "shop" && name != "lead1").then_some("demo-lead1"),
                "started_at": ago(now, 60 + 7 * i as i64),
                "last_message_at": ago(now, if writing { 0 } else { 4 + i as i64 }),
                "last_message": if writing {
                    "The limit reads the key first now. Two tests still fail on the shared counter, and I am fixing those next."
                } else {
                    "Done for now. Nothing is running."
                },
                "context_pct": 30 + (i * 6) % 60,
                "tokens": (18 + 7 * i as u64) * 1_000_000,
                "cost_cents": 640 + 230 * i as u64,
            })
        })
        .collect()
    };
    json!({"machines": [
        {"host": HERE, "local": true, "fresh": true, "mem_used": 0.68, "sessions": sessions(HERE)},
        {"host": THERE, "fresh": true, "mem_used": 0.41, "sessions": sessions(THERE)},
        {"host": "old-mbp", "fresh": false, "age_s": 35 * 86_400, "sessions": []},
    ]})
}

/// 18 plans in flight, 24 ready nodes, three epics, and the closed nodes the
/// figures count.
fn nodes() -> Vec<Value> {
    let mut out = Vec::new();
    for (id, title, status, waves, wave, epic, details) in PLANS {
        out.push(json!({
            "id": id, "title": title, "status": status, "priority": "p1", "project": "shop",
            "plan_path": format!("/demo/plans/{id}.md"), "parent": epic, "details": details,
            "waves_declared": waves, "current_wave": wave,
            "pr_number": (id == "x-2222").then_some(24),
            "pr_url": (id == "x-2222").then_some("https://github.com/demo/shop/pull/24"),
            "blocked_by": if id == "x-3333" { vec!["x-7777"] } else { Vec::new() },
        }));
    }
    for i in PLANS.len()..18 {
        out.push(json!({
            "id": format!("x-{:04x}", 0x6a00 + i), "title": format!("Move screen {i} to the new form kit"),
            "status": "design", "priority": "p2", "project": "site",
            "plan_path": "/demo/plans/forms.md", "waves_declared": 1,
        }));
    }
    for (id, title, priority, waves) in READY {
        out.push(json!({
            "id": id, "title": title, "status": "ready", "priority": priority, "project": "shop",
            "plan_path": format!("/demo/plans/{id}.md"), "waves_declared": waves,
        }));
    }
    for i in READY.len()..24 {
        out.push(json!({
            "id": format!("x-{:04x}", 0x7b00 + i), "title": format!("Add a test for refund case {i}"),
            "status": "ready", "priority": "p3", "project": "payments",
        }));
    }
    for (id, title) in [
        ("x-eeee", "Checkout"),
        ("x-ffff", "Webhooks"),
        ("x-9999", "Ledger"),
    ] {
        out.push(json!({"id": id, "title": title, "status": "in_progress"}));
    }
    out.extend(closed());
    out
}

/// 412 merged PRs over 200 days, some of them quiet, and 1,284 sessions over
/// 143 days, the last 16 in a row.
fn closed() -> Vec<Value> {
    let today = chrono::Utc::now();
    let day = |i: i64| {
        let back = if i < 16 { i } else { i + 1 };
        (today - chrono::Duration::days(back)).to_rfc3339()
    };
    // How many PRs closed on each day back from today. The oldest day has one,
    // and the walk starts over until every PR has a day.
    let busy = |back: u64| match noise(back + 500) % 6 {
        _ if back == 199 => 1,
        n => n.saturating_sub(1),
    };
    let closed_on = (0..200u64)
        .flat_map(move |back| (0..busy(back)).map(move |_| back))
        .cycle();
    (0..412)
        .zip(closed_on)
        .map(|(pr, back)| {
            let sessions: Vec<Value> = (pr..1_284)
                .step_by(412)
                .map(|s| json!({"session_id": format!("done-{s}"), "started_at": day(s % 143)}))
                .collect();
            json!({
                "id": format!("x-d{pr:03}"), "status": "done", "merge_status": "merged",
                "pr_url": format!("https://github.com/demo/shop/pull/{}", 100 + pr),
                "completed_at": (today - chrono::Duration::days(back as i64)).to_rfc3339(),
                "sessions": sessions,
            })
        })
        .collect()
}

/// Twelve questions: an agent of this machine waits on five of them.
fn questions(agents: &[(String, Agent)], now: u64) -> QuestionsFold {
    let here = |name: &str| agents.iter().any(|(n, _)| n == name);
    let ask = |id: String, asker: &str, node: &str, minutes: i64, title: &str| QuestionItem {
        id,
        kind: "question".into(),
        title: title.into(),
        state: "open".into(),
        node: (!node.is_empty()).then(|| node.to_string()),
        created_at: ago(now, minutes),
        asker: (!asker.is_empty()).then(|| QuestionAsker {
            handle: asker.into(),
            ..QuestionAsker::default()
        }),
        origin: here(asker).then(|| QuestionOrigin {
            session_id: Some(session(asker)),
            ..QuestionOrigin::default()
        }),
        ..QuestionItem::default()
    };
    let named = ASKS.iter().enumerate().map(|(i, a)| {
        let (asker, node, minutes, title, options, why) = *a;
        let plan = PLANS.iter().find(|p| p.0 == node);
        QuestionItem {
            node_title: plan.map(|p| p.1.to_string()),
            on_silence: Some("holds the work, nothing ships".into()),
            options: (1u32..)
                .zip(options)
                .map(|(n, text)| QuestionOption {
                    n,
                    text: text.to_string(),
                    ..QuestionOption::default()
                })
                .collect(),
            recommendation: Some(QuestionRecommendation {
                option: 1,
                why: why.into(),
                downside: None,
            }),
            ..ask(format!("q-{i}"), asker, node, minutes, title)
        }
    });
    let rest = (0..9).map(|i| {
        let asker = ["fixer", "lead1", "reviewer"].get(i).copied().unwrap_or("");
        let title = format!("Which copy should screen {} use?", i + 1);
        ask(format!("r-{i}"), asker, "", 180 + 60 * i as i64, &title)
    });
    QuestionsFold {
        items: named.chain(rest).collect(),
        ..QuestionsFold::default()
    }
}

/// Put the page into a state that no click opens: what a read found, the
/// pointer on a day, or the page scrolled down.
pub(crate) fn pose(root: &mut Root, shot: HqShot) {
    let today = chrono::Local::now().date_naive();
    match shot {
        HqShot::Counting => root.board.set_tokens(TokenTotals::of(Vec::new(), 24, 100)),
        HqShot::NoTokens => {
            let week = Period::Week.start(today);
            let mut cells = tokens();
            cells.retain(|c| c.day < week);
            root.board.set_tokens(TokenTotals::of(cells, 100, 100));
        }
        HqShot::Day => root.hq.day = today.pred_opt(),
        HqShot::Bars => root.hq.scroll.scroll_to_bottom(),
        _ => {}
    }
}

/// The click that opens the state a shot asks for. None when the page
/// already shows it.
pub(crate) fn opens(root: &Root, shot: HqShot) -> Option<Act> {
    let item = |section| work::first(&root.board, section);
    match shot {
        HqShot::Map | HqShot::Counting | HqShot::Day | HqShot::Bars => None,
        HqShot::Tokens => Some(Act::Metric(Metric::Tokens)),
        HqShot::Week | HqShot::NoTokens => Some(Act::Period(Period::Week)),
        HqShot::Machines => Some(Act::View(MapView::Machines)),
        HqShot::Subway => Some(Act::View(MapView::Subway)),
        HqShot::Agent => super::map::first_agent(root).map(Act::OpenAgent),
        HqShot::Work if !two_panes(root) => Some(Act::Page(Page::Work)),
        HqShot::Work => item(work::Section::Planning).map(Act::OpenItem),
        HqShot::WorkQuestion => item(work::Section::Questions).map(Act::OpenItem),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hq_page::Item;

    #[test]
    fn the_sample_fleet_folds_to_the_counts_the_shots_name() {
        let demo = DemoFleet::new(10, 1_794_096_000);
        let board = &demo.board;
        let fleet = board.fleet().unwrap();
        assert_eq!((fleet.seats().count(), demo.agents.len()), (10, 6));
        assert_eq!((board.planning().len(), board.next().len()), (18, 24));
        let waited = board.questions().iter().filter(|q| q.watch_pane.is_some());
        assert_eq!((board.questions().len(), waited.count()), (12, 5));
        let f = board.figures().unwrap();
        assert_eq!((f.prs_merged.n, f.sessions.n), (412, 1_284));
        assert_eq!((f.active_days.n, f.streak), (143, 16));
        assert_eq!(f.prs_merged.days.values().sum::<u64>(), 412);
        let spent = board.tokens().unwrap();
        assert!(spent.is_whole());
        assert_eq!(spent.tokens / 1_000_000_000, 48);
        let today = chrono::Local::now().date_naive();
        for (since, days) in [(f.prs_merged.since(), 199), (spent.since, 83)] {
            assert_eq!((today - since.unwrap()).num_days(), days);
        }
        for n in [0, 2, 40] {
            let demo = DemoFleet::new(n, 1_794_096_000);
            assert_eq!(demo.board.fleet().unwrap().seats().count(), n);
        }
        // The first Planning row is the one an agent works, with its detail.
        let Some(Item::Node(id)) = work::first(board, work::Section::Planning) else {
            panic!("a planning row");
        };
        assert_eq!(id, "x-1111");
    }
}
