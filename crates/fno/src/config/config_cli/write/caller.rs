//! Who a config write runs for: a person, or an agent session. Some keys
//! change what workers may do or spend without asking, and only a person
//! changes them. The answer comes from the caller's process ancestry, read
//! up to its pane keeper.

use super::{get_nested, storage_parts, Refusal, Res};
use crate::proc_table::ProcRow;
use crate::self_identity::{resolve_session_harness_from_table, walk_finds_no_harness_from_table};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// Keys only a person turns on, each with the reason its refusal gives.
/// Turning one on needs a person at a terminal, whichever key path or parent
/// table carries it. Turning one off is open to any caller.
const OPERATOR_ONLY: [(&str, &str); 3] = [
    (
        "user.auto_approve_routine",
        "widens what workers do without asking",
    ),
    (
        "user.learn_from_conversations",
        "lets fno read your agent conversations and keep quotes of your messages",
    ),
    (
        "user.save_conversations",
        "keeps a second copy of each whole conversation on this computer",
    ),
];

const DAILY_USD: &str = "evals.gate.daily_usd";
const LANE_USD: &str = "evals.gate.lane_usd";
/// The cap the evals gate reads when the file names none.
const DEFAULT_DAILY_USD: f64 = 15.0;

/// The argv a pane keeper runs with after its image (crates/fno/src/mux/pty.rs
/// `keeper_command`).
const KEEPER_ARGV: [&str; 5] = ["agent", "internal", "runtime", "worker", "--pane"];

#[derive(Debug, PartialEq)]
pub(super) enum Lineage {
    /// No harness up to the root or the pane keeper, and a terminal.
    Person,
    /// No harness, and no terminal to type in.
    NoTerminal,
    /// A harness session runs above this call.
    Agent(&'static str),
    /// A row of the ancestry could not be read.
    Unread,
}

fn is_pane_keeper(command: &str) -> bool {
    let mut argv = command.split_whitespace();
    let image = argv.next().unwrap_or("");
    let name = image.rsplit('/').next().unwrap_or("");
    matches!(name, "fno" | "fno-agent") && argv.take(KEEPER_ARGV.len()).eq(KEEPER_ARGV)
}

/// The walk stops at a pane keeper. Above a keeper sits the mux server and
/// whoever launched it, which says nothing about who types in the pane, and
/// a keeper that outlived its server reads the same.
pub(super) fn read_lineage(
    table: &BTreeMap<u32, ProcRow>,
    hidden: &dyn Fn(u32) -> Option<(u32, String)>,
    start_pid: u32,
    tty: bool,
) -> Lineage {
    let cut_ppid = |ppid: u32, command: &str| if is_pane_keeper(command) { 0 } else { ppid };
    let cut: BTreeMap<u32, ProcRow> = table
        .iter()
        .map(|(pid, row)| {
            let mut row = row.clone();
            row.ppid = cut_ppid(row.ppid, &row.command);
            (*pid, row)
        })
        .collect();
    let hidden_cut =
        |pid: u32| hidden(pid).map(|(ppid, command)| (cut_ppid(ppid, &command), command));
    if walk_finds_no_harness_from_table(&cut, &hidden_cut, start_pid) {
        return if tty {
            Lineage::Person
        } else {
            Lineage::NoTerminal
        };
    }
    resolve_session_harness_from_table(&cut, start_pid).map_or(Lineage::Unread, Lineage::Agent)
}

fn ambient_lineage() -> Lineage {
    read_lineage(
        &crate::self_identity::ancestry_table(),
        &crate::proc_table::hidden_process,
        std::os::unix::process::parent_id(),
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
    )
}

fn at<'a>(doc: &'a Value, dotted: &str) -> Option<&'a Value> {
    get_nested(doc, &storage_parts(dotted))
}

/// A daily cap as the evals gate reads it: absent or unreadable is the default.
fn daily_cap(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(DEFAULT_DAILY_USD),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(DEFAULT_DAILY_USD),
        _ => DEFAULT_DAILY_USD,
    }
}

/// A lane price as the evals gate reads it: unreadable is always over budget.
fn lane_price(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::INFINITY),
        Value::String(s) => s.trim().parse().unwrap_or(f64::INFINITY),
        _ => f64::INFINITY,
    }
}

/// The first change from `before` to `after` that only a person may make,
/// as the clause the refusal opens with, and whether it also needs a
/// terminal. A spend change does not: the mux settings screen and the
/// desktop app write with none. Lowering a cap, raising a lane
/// price or adding one stays open to any caller. A project file overrides
/// the global one leaf by leaf, so its own before says nothing about the
/// value the gate reads: there any change to a spend key needs a person.
pub(super) fn needs_person(before: &Value, after: &Value, scope: &str) -> Option<(String, bool)> {
    let off =
        |value: Option<&Value>| matches!(value, None | Some(Value::Null | Value::Bool(false)));
    if let Some((key, why)) = OPERATOR_ONLY
        .iter()
        .find(|(key, _)| at(before, key) != at(after, key) && !off(at(after, key)))
    {
        return Some((format!("{key} {why}"), true));
    }
    let spend = |why: String| Some((why, false));
    let (was, now) = (at(before, DAILY_USD), at(after, DAILY_USD));
    // A NaN cap never trips the gate, so only a cap known not to rise passes.
    let kept = matches!(
        daily_cap(now).partial_cmp(&daily_cap(was)),
        Some(Ordering::Less | Ordering::Equal)
    );
    if was != now && scope == "project" {
        return spend(format!(
            "this write changes {DAILY_USD} in a project file, which overrides the evals gate's daily spend cap"
        ));
    }
    if was != now && !kept {
        return spend(format!(
            "this write raises {DAILY_USD}, the evals gate's daily spend cap"
        ));
    }
    let (was, now) = (at(before, LANE_USD), at(after, LANE_USD));
    if scope == "project" && was != now {
        return spend(format!(
            "this write changes {LANE_USD} in a project file, which overrides the evals gate's spend prices"
        ));
    }
    let lanes = was.and_then(Value::as_object)?;
    let lowered = lanes.iter().any(|(lane, price)| {
        now.and_then(|table| table.get(lane)).is_none_or(|new| {
            !matches!(
                lane_price(new).partial_cmp(&lane_price(price)),
                Some(Ordering::Greater | Ordering::Equal)
            )
        })
    });
    lowered.then(|| {
        (format!("this write lowers or removes a {LANE_USD} price, which loosens the evals gate's spend cap"), false)
    })
}

fn refusal(why: &str, terminal: bool, lineage: Lineage) -> Res<()> {
    let line = match lineage {
        Lineage::Person => return Ok(()),
        Lineage::NoTerminal if !terminal => return Ok(()),
        Lineage::Agent(harness) => format!(
            "{why}, and this call runs inside a {harness} session. Nothing was written. A person makes this change from their own terminal or mux pane."
        ),
        Lineage::NoTerminal => format!(
            "{why}, so it needs an interactive terminal. Nothing was written. A person makes this change from their own terminal."
        ),
        Lineage::Unread => format!(
            "{why}, and fno could not read this call's process ancestry, so it cannot tell a person from an agent. Nothing was written. A person makes this change from a plain terminal outside any sandbox."
        ),
    };
    Err(Refusal::new(line, 1))
}

/// Refuses a write that only a person may make unless the caller is one. The
/// ancestry is read only when such a change is in the write.
pub(super) fn refuse_agent_lineage(before: &Value, after: &Value, scope: &str) -> Res<()> {
    match needs_person(before, after, scope) {
        Some((why, terminal)) => refusal(&why, terminal, ambient_lineage()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn table(rows: &[(u32, u32, &str)]) -> BTreeMap<u32, ProcRow> {
        rows.iter()
            .map(|&(pid, ppid, command)| {
                let row = ProcRow {
                    pid,
                    ppid,
                    state: 'S',
                    elapsed_s: 0,
                    cpu_pct: 0.0,
                    rss_kb: 0,
                    command: command.to_string(),
                };
                (pid, row)
            })
            .collect()
    }

    /// Each chain starts at the caller's parent. A pane keeper ends the
    /// walk, whoever started the server and whether the server still lives.
    #[test]
    fn the_caller_is_a_person_only_with_no_harness_below_root_or_pane_keeper() {
        const KEEPER: &str =
            "/Users/x/.local/bin/fno agent internal runtime worker --pane --sock /s --session main -- /bin/zsh";
        let launchd = (1, 0, "/sbin/launchd");
        let none = |_: u32| -> Option<(u32, String)> { None };
        let cases: [(&str, Vec<(u32, u32, &str)>, bool, Lineage); 8] = [
            (
                "a command under a claude session",
                vec![
                    (10, 11, "/bin/zsh -c x"),
                    (11, 12, "/bin/bash -c x"),
                    (12, 13, "claude bg-spare --bg-spare /tmp/s"),
                    (13, 1, "claude daemon run"),
                    launchd,
                ],
                true,
                Lineage::Agent("claude"),
            ),
            (
                "codex command",
                vec![
                    (10, 11, "/bin/zsh -c x"),
                    (11, 1, "/opt/bin/codex exec"),
                    launchd,
                ],
                true,
                Lineage::Agent("codex"),
            ),
            (
                "opencode command",
                vec![
                    (10, 11, "/bin/bash -c x"),
                    (11, 1, "/opt/bin/opencode.exe run"),
                    launchd,
                ],
                true,
                Lineage::Agent("opencode"),
            ),
            (
                "claude running in a pane",
                vec![
                    (10, 11, "/bin/bash -c x"),
                    (11, 12, "claude"),
                    (12, 13, KEEPER),
                    (13, 1, "fno --server /s"),
                    launchd,
                ],
                true,
                Lineage::Agent("claude"),
            ),
            (
                "person in a plain terminal",
                vec![(10, 11, "-zsh"), (11, 1, "/usr/bin/login -flp x"), launchd],
                true,
                Lineage::Person,
            ),
            (
                "person in a pane of a server an agent started",
                vec![
                    (10, 12, "/bin/zsh"),
                    (12, 13, KEEPER),
                    (13, 14, "fno --server /s"),
                    (14, 15, "fno"),
                    (15, 16, "/bin/bash -c fno"),
                    (16, 1, "claude"),
                    launchd,
                ],
                true,
                Lineage::Person,
            ),
            (
                "person in a pane that outlived its server",
                vec![(10, 12, "/bin/zsh"), (12, 1, KEEPER), launchd],
                true,
                Lineage::Person,
            ),
            (
                "no terminal",
                vec![(10, 11, "-zsh"), (11, 1, "/usr/bin/login -flp x"), launchd],
                false,
                Lineage::NoTerminal,
            ),
        ];
        for (name, rows, tty, want) in cases {
            assert_eq!(read_lineage(&table(&rows), &none, 10, tty), want, "{name}");
        }
        let unread = table(&[(10, 11, "/bin/zsh")]);
        assert_eq!(read_lineage(&unread, &none, 10, true), Lineage::Unread);
        let hidden =
            |pid: u32| -> Option<(u32, String)> { (pid == 11).then(|| (1, "-zsh".to_string())) };
        let readable = table(&[(10, 11, "/bin/zsh"), launchd]);
        assert_eq!(read_lineage(&readable, &hidden, 10, true), Lineage::Person);
        // The desktop app writes in process, under launchd, with no terminal:
        // a daily cap raise passes, turning the approval key on refuses.
        let app = read_lineage(&table(&[launchd]), &none, 1, false);
        assert_eq!(app, Lineage::NoTerminal);
        let raise = needs_person(
            &json!({}),
            &json!({"evals": {"gate": {"daily_usd": 50}}}),
            "global",
        );
        let approve = needs_person(
            &json!({}),
            &json!({"user": {"auto_approve_routine": true}}),
            "global",
        );
        let gate = |need: Option<(String, bool)>| {
            need.map_or(Ok(()), |(why, terminal)| {
                refusal(&why, terminal, Lineage::NoTerminal)
            })
        };
        assert!(gate(raise).is_ok());
        assert!(gate(approve).is_err());
        let refused = refusal("why", false, Lineage::Agent("codex"))
            .err()
            .map(|r| (r.code, r.message));
        assert_eq!(
            refused,
            Some((1, "why, and this call runs inside a codex session. Nothing was written. A person makes this change from their own terminal or mux pane.".to_string()))
        );
    }

    /// The operator key needs a person on any change. A spend cap needs one
    /// only when the write loosens it, through a leaf or a parent table.
    #[test]
    fn a_person_is_needed_for_an_operator_key_and_for_a_looser_spend_cap() {
        let gate = |gate: Value| json!({"evals": {"gate": gate}});
        let cases = [
            (
                json!({}),
                json!({"user": {"auto_approve_routine": true}}),
                true,
            ),
            (
                json!({"user": {"auto_approve_routine": true}}),
                json!({"user": {"auto_approve_routine": true, "name": "x"}}),
                false,
            ),
            (
                json!({"user": {"auto_approve_routine": true}}),
                json!({"user": {"auto_approve_routine": false}}),
                false,
            ),
            (
                json!({"user": {"auto_approve_routine": true}}),
                json!({}),
                false,
            ),
            (
                json!({}),
                json!({"user": {"learn_from_conversations": true}}),
                true,
            ),
            (
                json!({"user": {"learn_from_conversations": true}}),
                json!({"user": {"learn_from_conversations": false}}),
                false,
            ),
            (
                json!({}),
                json!({"user": {"save_conversations": true}}),
                true,
            ),
            (json!({}), gate(json!({"daily_usd": 20.0})), true),
            (
                gate(json!({"daily_usd": 15})),
                gate(json!({"daily_usd": 999})),
                true,
            ),
            (gate(json!({"daily_usd": 5})), json!({}), true),
            (
                gate(json!({"daily_usd": 15})),
                gate(json!({"daily_usd": "nan"})),
                true,
            ),
            (json!({}), gate(json!({"daily_usd": 5})), false),
            (
                gate(json!({"daily_usd": 15})),
                gate(json!({"daily_usd": 0})),
                false,
            ),
            (
                gate(json!({"lane_usd": {"opus": 2.0}})),
                gate(json!({"lane_usd": {"opus": 0.5}})),
                true,
            ),
            (
                gate(json!({"lane_usd": {"opus": 2.0}})),
                gate(json!({"lane_usd": {}})),
                true,
            ),
            (
                gate(json!({"lane_usd": {"opus": 2.0}})),
                gate(json!({"daily_usd": 5})),
                true,
            ),
            (
                gate(json!({"lane_usd": {"opus": 2.0}})),
                gate(json!({"lane_usd": {"opus": 4.0, "glm": 1}})),
                false,
            ),
            (json!({}), gate(json!({"lane_usd": {"opus": 0.1}})), false),
        ];
        for (before, after, want) in cases {
            assert_eq!(
                needs_person(&before, &after, "global").is_some(),
                want,
                "{before} -> {after}"
            );
        }
        for (before, after) in [
            (json!({}), gate(json!({"lane_usd": {"opus": 0.1}}))),
            (json!({}), gate(json!({"daily_usd": 5}))),
        ] {
            assert!(
                needs_person(&before, &after, "project").is_some(),
                "{after}"
            );
        }
    }
}
