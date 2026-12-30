use super::*;
use std::path::Path;

const TEST_LADDER: LadderDoors = LadderDoors {
    on: |_| true,
    place: |_, _, _| {
        Some(json!({"level": "lead", "holder_session": "lead-sid", "holder_name": "muriel"}))
    },
    wake: |_, _, _, _| {},
    mail: |_| 0,
    merge: |_, _, _, _, _, _| {
        crate::question_ladder::MergeRoute::Lead(
            json!({"level": "lead", "holder_session": "lead-sid", "holder_name": "muriel"}),
        )
    },
};

fn tmp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-qswp-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // The question store resolves one level ABOVE the home root, so the
    // home gets an "agents" child: the store then lands beside it, in
    // this test's own unique directory instead of the shared temp root.
    let home = AgentsHome::at(p.join("agents"));
    home.ensure_root().unwrap();
    home
}

fn fixture_read(
    statuses: Vec<(String, String)>,
    raw: String,
) -> impl Fn(&Path, &AgentsHome) -> RungFacts {
    move |_, _| RungFacts {
        statuses: statuses.iter().cloned().collect(),
        merged_prs: Default::default(),
        merged_repos: Default::default(),
        pr_repos: Default::default(),
        node_cwds: Default::default(),
        repos: Default::default(),
        raw: raw.as_str().into(),
        ..Default::default()
    }
}

fn fixture_read_merged(
    statuses: Vec<(String, String)>,
    merged: Vec<(String, u64)>,
    raw: String,
) -> impl Fn(&Path, &AgentsHome) -> RungFacts {
    move |_, _| {
        let mut merged_prs: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
        for (node, pr) in &merged {
            merged_prs.entry(node.clone()).or_default().push(*pr);
        }
        RungFacts {
            statuses: statuses.iter().cloned().collect(),
            merged_prs,
            merged_repos: Default::default(),
            pr_repos: Default::default(),
            node_cwds: Default::default(),
            repos: Default::default(),
            raw: raw.as_str().into(),
            ..Default::default()
        }
    }
}

fn open_row(qid: &str, node: &str) -> String {
    format!(
        r#"{{"ts":"2026-09-17T10:00:00Z","type":"operator_question","source":"target","data":{{"question_id":"{qid}","question":"which way?","node":"{node}","blocks":["{node}"]}}}}"#
    )
}

#[test]
fn failed_index_writes_are_reported_and_retried_without_advancing_the_stamp() {
    let home = tmp_home("partial");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let index = crate::provider_cap::questions_path(&home);
    let blocked_store = crate::event_store::store_path(&index);
    std::fs::create_dir_all(&blocked_store).unwrap();
    let read = fixture_read(
        vec![("x-done".to_string(), "done".to_string())],
        open_row("q-done", "x-done"),
    );
    let cwd = home.root().parent().unwrap().to_path_buf();

    assert_eq!(
        question_sweep_in_at(&home, &emitter, 1_000_000, &cwd, &read, &TEST_LADDER),
        0
    );
    assert!(!home.root().join("question-sweep.stamp").exists());
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(events.contains(r#""outcome":"partial""#), "{events}");
    assert!(events.contains("question q-done:"), "{events}");

    std::fs::remove_dir_all(blocked_store).unwrap();
    assert_eq!(
        question_sweep_in_at(&home, &emitter, 1_000_001, &cwd, &read, &TEST_LADDER),
        1
    );
    assert_eq!(
        crate::event_store::journal_text(&index, &["operator_question_closed"])
            .matches("q-done")
            .count(),
        1
    );
}

#[test]
fn closes_pr_and_machine_questions_leaving_the_user_ask_open() {
    closes_and_moves_merge_questions();
    // A resolved subject settles what it can: the paint ask closes
    // pr-merged (why_user never blocks that rule), the machine
    // question node-closed. The user-class ask is the filing node's
    // deliverable - only the user answers it - so the node's done
    // rung leaves it open. A relay go/no-go ask once closed moot the
    // moment its campaign node merged, before the user answered.
    let home = tmp_home("user-only");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let user_row = format!(
        r#"{{"ts":"2026-09-17T10:00:00Z","type":"operator_question","source":"target","data":{{"question_id":"q-user","question":"approve the rules?","node":"x-done","blocks":["x-done"],"why_user":"a product or taste call"}}}}"#
    );
    let blocker = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-help","node":"x-done","session_id":"lead-sid","subject":"blocker:help:stuck","class":"gate-override","options":[],"question":"Worker stuck"}}"#;
    let paint_row = r#"{"ts":"2026-09-17T10:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-paint","question":"does the paint look right?","node":"x-done","blocks":["x-done"],"why_user":"taste - whether the paint looks right is the user's call","subject":"visual approval PR 7 at 1111111a"}}"#;
    let read = fixture_read_merged(
        vec![("x-done".to_string(), "done".to_string())],
        vec![("x-done".to_string(), 7)],
        format!(
            "{user_row}\n{paint_row}\n{blocker}\n{}",
            open_row("q-mach", "x-done")
        ),
    );
    let cwd = home.root().parent().unwrap().to_path_buf();
    assert_eq!(
        question_sweep_in_at(&home, &emitter, 1_000_000, &cwd, &read, &TEST_LADDER),
        1
    );
    let questions = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["operator_question_closed"],
    );
    assert!(
        !questions.contains(r#""question_id":"q-user""#),
        "the user-class ask stays open: {questions}"
    );
    assert!(
        questions.contains("q-paint")
            && questions.contains(r#""reason":"pr-merged: PR 7 merged (node x-done)""#)
            && questions.contains(r#""answer":""#),
        "{questions}"
    );
    assert!(
        questions.contains("q-mach")
            && questions.contains(r#""reason":"node-closed: x-done done (PR 7 merged)""#),
        "{questions}"
    );
    assert!(questions
        .lines()
        .any(|line| line.contains("q-help") && line.contains(r#""closed_by":"question-sweep""#)));
    let nudged = std::fs::read_to_string(home.root().join("question-nudged.json")).unwrap();
    assert!(nudged.contains("q-user"));
    assert!(!nudged.contains("q-help"));

    // A lead on another machine gets mail, and a send that saved nothing
    // leaves the ask to the next sweep.
    let home = tmp_home("nudge-far");
    let ladder = LadderDoors {
        place: |_, _, _| Some(json!({"holder_session": "s-far", "machine": "another-machine"})),
        mail: |_| 12,
        ..TEST_LADDER
    };
    let cwd = home.root().parent().unwrap().to_path_buf();
    question_sweep_in_at(&home, &emitter, 1_000_000, &cwd, &read, &ladder);
    assert!(!home.root().join("question-nudged.json").exists());
}

#[test]
fn a_done_node_with_a_live_pr_moves_its_question_to_the_lead_and_keeps_it_open() {
    let home = tmp_home("open-pr");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let raw = r#"{"ts":"2026-10-18T21:33:38Z","type":"operator_question","source":"target","data":{"question_id":"q-land","question":"Close PR 3212 (x-gone)?","cwd":"/repo","node":"x-gone"}}"#;
    let read = |_: &Path, _: &AgentsHome| {
        let mut facts = RungFacts {
            raw: raw.into(),
            ..Default::default()
        };
        facts.statuses.insert("x-gone".into(), "done".into());
        facts.pr_open.insert(("/repo".into(), 3212), true);
        facts
    };
    let cwd = home.root().parent().unwrap().to_path_buf();
    assert_eq!(
        question_sweep_in_at(&home, &emitter, 1_000_000, &cwd, &read, &TEST_LADDER),
        1
    );
    let index = crate::provider_cap::questions_path(&home);
    assert!(
        !crate::event_store::journal_text(&index, &["operator_question_closed"]).contains("q-land")
    );
    let rows = crate::event_store::journal_text(&index, &["operator_question"]);
    assert!(rows.contains(r#""holder_name":"muriel""#), "{rows}");
    assert!(rows.contains(r#""action":"open-pr""#), "{rows}");
    assert!(
        rows.contains("node x-gone reads done; PR 3212 is still open"),
        "{rows}"
    );
}

/// A gone asker never answers, so its ask is mailed once, and so is one whose
/// copy was saved but not landed. A send that timed out or saved nothing is
/// mailed again. The mailed ask stays open and still moves to a live lead.
#[test]
fn an_asker_is_mailed_once_and_the_ask_still_moves_to_a_live_lead() {
    static MAILED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static WOKEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let ladder = LadderDoors {
        mail: |argv| {
            let automatic = argv.windows(2).any(|w| w == ["--origin", "scheduler"]);
            assert!(automatic, "a pause must hold it: {argv:?}");
            let to = argv.get(3).cloned().unwrap_or_default();
            let code = match to.as_str() {
                "gone" => crate::mail_arm::UNKNOWN_HANDLE_EXIT,
                "saved" => crate::mail_receipt::NOT_LANDED_EXIT,
                "slow" => 124,
                "unsaved" => 12,
                _ => 0,
            };
            MAILED.lock().unwrap().push(to);
            code
        },
        wake: |rung, qid, _, _| {
            let lead = rung.get("holder_session").and_then(|v| v.as_str());
            WOKEN
                .lock()
                .unwrap()
                .push(format!("{qid} -> {}", lead.unwrap_or("")));
        },
        ..TEST_LADDER
    };
    let home = tmp_home("asker-gone");
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    let ask = |who: &str| {
        json!({"ts": "2026-09-17T10:00:00Z", "type": "operator_question", "source": "target",
               "data": {"question_id": format!("q-{who}"), "question": format!("Close PR 7, {who}?"),
                        "asker": who, "cwd": "/repo", "node": format!("x-{who}")}})
        .to_string()
    };
    let raw = ["gone", "live", "saved", "slow", "unsaved"]
        .map(ask)
        .join("\n");
    let cwd = home.root().parent().unwrap().to_path_buf();
    // The node closes with its PR open only after the first sweep mailed.
    for (now, status) in [
        (1_000_000, "ready"),
        (1_000_000 + QUESTION_SWEEP_INTERVAL_SECS, "done"),
    ] {
        let read = |_: &Path, _: &AgentsHome| {
            let mut facts = RungFacts {
                raw: raw.as_str().into(),
                ..Default::default()
            };
            facts.statuses.insert("x-saved".into(), status.into());
            facts.pr_open.insert(("/repo".into(), 7), true);
            facts
        };
        question_sweep_in_at(&home, &emitter, now, &cwd, &read, &ladder);
    }
    assert_eq!(
        *MAILED.lock().unwrap(),
        ["gone", "live", "saved", "slow", "unsaved", "slow", "unsaved"]
    );
    assert_eq!(*WOKEN.lock().unwrap(), ["q-saved -> lead-sid"]);
    let index = crate::provider_cap::questions_path(&home);
    let closed = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert!(!closed.contains("q-saved"), "{closed}");
    let events = crate::events::committed_journal_text(&home.events_jsonl());
    let sent_back: Vec<&str> = events
        .lines()
        .filter(|line| line.contains("question_sweep_sent_back"))
        .collect();
    assert_eq!(sent_back.len(), 1, "{sent_back:?}");
    assert!(
        sent_back
            .iter()
            .all(|line| line.contains(r#""ids":["q-live","q-saved"]"#)
                && line.contains(r#""asker_gone":["q-gone"]"#)),
        "{sent_back:?}"
    );
}

/// The display read borrows the shared rows across a store write; a closing
/// door sees that write at once.
#[test]
fn an_advisory_status_read_shares_one_graph_load_and_a_door_reads_the_store() {
    use crate::gc_sweep::graph_snapshot::{advisory, whole_reads};
    let dir = tempfile::tempdir().unwrap();
    crate::paths::pin_test_claims_root(dir.path());
    let graph = dir.path().join("graph.json");
    let node = |id: &str| json!({"id": id, "status": "done", "title": id, "completed_at": "2026-09-01T00:00:00Z"});
    crate::graph_store::seed_rows(&graph, &[node("x-aaaa")]).unwrap();
    let store = crate::backlog::api::Store::new(&graph);
    let shared = || advisory(|| statuses_of(&store)).statuses;

    let before = whole_reads();
    assert_eq!(shared().get("x-aaaa").map(String::as_str), Some("done"));
    crate::graph_store::seed_rows(&graph, &[node("x-aaaa"), node("x-bbbb")]).unwrap();
    assert_eq!(shared().len(), 1);
    assert_eq!(whole_reads() - before, 1, "one load serves both reads");
    assert_eq!(statuses_of(&store).statuses.len(), 2);
    assert_eq!(whole_reads() - before, 1, "the door reads its six fields");
}

/// A merged merge question closes whatever its class, and an open one moves
/// to a lead.
#[allow(clippy::indexing_slicing)]
fn closes_and_moves_merge_questions() {
    let home = tmp_home("merge");
    let row = |qid: &str, pr: u64| {
        format!(
            r#"{{"ts":"2026-12-30T02:10:57Z","type":"operator_question","source":"target","data":{{"question_id":"{qid}","question":"Merge PR {pr} at fc6af5d973?","class":"irreversible","why_user":"irreversible","cwd":"/repo","node":"x-{pr}"}}}}"#
        )
    };
    let elsewhere = row("D3", 3).replace(
        r#""cwd":"/repo""#,
        r#""cwd":"/repo","origin_machine":"another-machine""#,
    );
    let raw = format!("{}\n{}\n{elsewhere}", row("D1", 1), row("D2", 2));
    let read = move |_: &Path, _: &AgentsHome| {
        let mut facts = RungFacts {
            raw: raw.as_str().into(),
            ..Default::default()
        };
        facts.repos.insert("/repo".into(), "github.com/o/r".into());
        facts
            .merged_repos
            .insert("x-1".into(), vec![(1, "github.com/o/r".into())]);
        facts
    };
    let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
    question_sweep_in_at(
        &home,
        &emitter,
        QUESTION_SWEEP_INTERVAL_SECS * 2,
        Path::new("/repo"),
        &read,
        &TEST_LADDER,
    );
    let index = crate::provider_cap::questions_path(&home);
    let (asked, closed) = crate::question_intake::question_rows(&index);
    assert!(closed.contains("D1"), "the merged one closes");
    assert!(!closed.contains("D2"));
    assert!(
        !asked.contains_key("D3"),
        "another machine's row stays as it is"
    );
    let moved = asked.get("D2").and_then(|row| row.get("data")).unwrap();
    let text = |path: &str| moved.pointer(path).and_then(serde_json::Value::as_str);
    assert_eq!(text("/rung/holder_session"), Some("lead-sid"));
    assert_eq!(text("/class"), Some("gate-override"));
    assert!(moved.get("why_user").is_none());

    // With no lead left to take it, the moved question returns to the user.
    let stored: std::sync::Arc<str> =
        crate::event_store::journal_text(&index, &["operator_question"]).into();
    let read = move |_: &Path, _: &AgentsHome| RungFacts {
        raw: stored.clone(),
        ..Default::default()
    };
    let ladder = LadderDoors {
        merge: |_, _, _, _, _, _| crate::question_ladder::MergeRoute::User,
        ..TEST_LADDER
    };
    question_sweep_in_at(
        &home,
        &emitter,
        QUESTION_SWEEP_INTERVAL_SECS * 4,
        Path::new("/repo"),
        &read,
        &ladder,
    );
    let (asked, _) = crate::question_intake::question_rows(&index);
    let back = asked.get("D2").map(|row| &row["data"]).unwrap();
    assert_eq!(
        back.pointer("/rung/level").and_then(|v| v.as_str()),
        Some("user")
    );
    assert!(back.get(crate::merge_ask::STAMP).is_none());
    assert!(back["why_user"].is_string());
}
