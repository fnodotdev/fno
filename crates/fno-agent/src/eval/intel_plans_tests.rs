use super::*;
use std::cell::Cell;

fn set(person_read: bool) -> Vec<Pair> {
    LABELS
        .iter()
        .flat_map(|l| std::iter::repeat(*l).take(20))
        .enumerate()
        .map(|(i, label)| Pair {
            id: format!("p{i}"),
            claim: format!("claim {i}"),
            record: format!("record {i}"),
            label: Some(label.to_string()),
            person_read,
            plan: String::new(),
            node: String::new(),
            record_kind: String::new(),
            overruled_by: None,
        })
        .collect()
}

fn answering<'a>(name: &str, hosted: bool, calls: &'a Cell<u32>, right: bool) -> Rung<'a> {
    Rung {
        name: name.to_string(),
        hosted,
        url: (!hosted).then(|| "http://127.0.0.1:1".to_string()),
        score: Box::new(move |pair| {
            calls.set(calls.get() + 1);
            Ok(Answer {
                label: if right {
                    pair.label.clone().unwrap()
                } else {
                    "unrelated".to_string()
                },
                dollars: Some(0.01),
            })
        }),
    }
}

#[test]
fn a_fnod_pass_ends_the_ladder_with_no_later_rung_called() {
    let (a, b, c) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let mut rungs = [
        answering("fnod", false, &a, true),
        answering("kev-9b", false, &b, true),
        answering("vendor", true, &c, true),
    ];
    let ladder = run_ladder(&set(false), &mut rungs).unwrap();
    assert_eq!(ladder["winner"], "fnod");
    assert_eq!(ladder["rungs"].as_array().unwrap().len(), 1);
    assert_eq!((a.get(), b.get(), c.get()), (60, 0, 0));
    assert_eq!(winning_url(Some(&ladder)).unwrap(), "http://127.0.0.1:1");
}

#[test]
fn a_hosted_rung_refuses_before_any_call_without_a_read_and_scrub() {
    let run = |pairs: Vec<Pair>| {
        let (a, b, c) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let mut rungs = [
            answering("fnod", false, &a, false),
            answering("kev-9b", false, &b, false),
            answering("vendor", true, &c, true),
        ];
        (run_ladder(&pairs, &mut rungs), c.get())
    };
    let (unread, calls) = run(set(false));
    assert!(unread.unwrap_err().contains("person's read"));
    assert_eq!(calls, 0);

    let mut leaky = set(true);
    leaky[3].record = "mail me at a@b.co".to_string();
    let (leak, calls) = run(leaky);
    assert!(leak.unwrap_err().contains("scrub"));
    assert_eq!(calls, 0);

    let (read, calls) = run(set(true));
    let ladder = read.unwrap();
    assert_eq!(ladder["winner"], "vendor");
    assert_eq!(calls, 60);
    let refusal = winning_url(Some(&ladder)).unwrap_err();
    assert!(refusal.contains("own user ruling"), "{refusal}");
}

#[test]
fn premises_pair_with_records_and_only_a_mechanical_fact_overrules() {
    let plan = "---\nclaims: n-1\n---\n## Context\n\nThe writer `a.rs` runs daily at noon. No backticks in this one at all here.\n\n## Done\n\nThe `done.rs` line is not a premise of any kind.\n";
    assert_eq!(premises(plan), ["The writer `a.rs` runs daily at noon."]);
    let mut facts = NodeFacts {
        records: vec![("note".to_string(), "mail a@b.co about a.rs".to_string())],
        ..Default::default()
    };
    let pair = &plan_pairs("20261001-n-1.md", plan, "n-1", &facts)[0];
    assert!(pair.record.contains("[email]"), "{}", pair.record);
    assert_eq!(pair.overruled_by, None);
    let row = |kind: &str, ts: &str| json!({"kind": kind, "ts": ts, "text": "t"});
    assert_eq!(dated_note(&row("wave", "2026-10-02T00:00:00Z")), None);
    let later = dated_note(&row("progress", "2026-10-02T00:00:00Z")).unwrap();
    let older = dated_note(&row("progress", "2026-09-30T00:00:00Z")).unwrap();
    let closing = ("completion".to_string(), "c".to_string());
    let mut noted = NodeFacts {
        records: vec![closing.clone()],
        ..Default::default()
    };
    apply_notes(&mut noted, &[older, later], "20261001");
    assert_eq!(
        noted.records,
        [("note".to_string(), "t".to_string()), closing]
    );
    assert_eq!(overruled_by(&noted), None, "a note is no mechanical fact");
    let rulings = [
        ("20260901".to_string(), "older".to_string()),
        ("20261002".to_string(), "newer".to_string()),
    ];
    apply_rulings(&mut facts, &rulings[..1], "20261001");
    assert_eq!(facts.records.len(), 1, "an older ruling is no later record");
    assert_eq!(overruled_by(&facts), None);
    apply_rulings(&mut facts, &rulings[1..], "20261001");
    assert_eq!(facts.records[1].1, "newer");
    assert_eq!(overruled_by(&facts), Some("ruling"));
    assert_eq!(
        unknown_flag(&["--plans".to_string(), "--dryrun".to_string()]),
        Some("--dryrun")
    );
    facts.reverted = true;
    assert_eq!(overruled_by(&facts), Some("revert"));
    facts.superseded = true;
    assert_eq!(overruled_by(&facts), Some("supersede"));
}
