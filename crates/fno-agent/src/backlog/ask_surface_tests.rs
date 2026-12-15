use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;

fn ts(age_s: i64) -> String {
    chrono::DateTime::from_timestamp(NOW - age_s, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn ask(qid: &str, age_s: i64, complete: bool) -> String {
    let context = if complete {
        json!({"blocked_because": "the lane waits", "unknowns": "none"})
    } else {
        json!({})
    };
    json!({
        "ts": ts(age_s), "type": "operator_question", "source": "test",
        "data": {
            "question_id": qid, "question": "Merge the lane?", "ask": "merge it",
            "asker": "worker-a", "session_id": "s-1", "node": "x-1",
            "context": context,
        }
    })
    .to_string()
}

/// One pass over a journal: the index row an open ask lacked is written
/// once, the asker hears once, and a key already spoken stays quiet.
#[test]
fn a_journal_ask_with_no_index_row_is_surfaced_and_its_asker_told_once() {
    let tmp = tempfile::tempdir().unwrap();
    let index = tmp.path().join("questions.jsonl");
    let journal = tmp.path().join("project").join("events.jsonl");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    std::fs::write(
        &journal,
        format!(
            "{}\n{}\n{}\n",
            ask("q-old", 600, true),
            ask("q-young", 60, true),
            ask("q-bare", 600, false),
        ),
    )
    .unwrap();
    let store = signal::Store::at(tmp.path().join("conditions"));
    let cond = signal::condition(signal::ASK_NOT_SURFACED, tmp.path());
    let mut told: Vec<(String, String)> = Vec::new();
    for pass in 0..2 {
        surface(
            &index,
            std::slice::from_ref(&journal),
            NOW + pass,
            Some((&store, &cond)),
            &mut |sid, text| told.push((sid.to_string(), text.to_string())),
        )
        .unwrap();
    }
    let indexed = crate::events::committed_journal_text(&index);
    assert!(indexed.contains("q-old"), "a complete ask lands");
    assert!(!indexed.contains("q-young"), "inside the grace it waits");
    assert!(!indexed.contains("q-bare"), "an incomplete ask never lands");
    assert_eq!(
        told.len(),
        2,
        "one word per ask across two passes: {told:?}"
    );
    assert!(told.iter().all(|(sid, _)| sid == "s-1"));
    assert!(told.iter().any(|(_, t)| t.contains("missing unknowns")));
}
