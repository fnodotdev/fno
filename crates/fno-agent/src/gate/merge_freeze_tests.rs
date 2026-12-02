use super::*;
use serde_json::json;
use std::cell::RefCell;

const SHA: &str = "abc123abc123abc123abc123abc123abc123abc1";

fn home(test: &str) -> (tempfile::TempDir, Store) {
    let dir = tempfile::TempDir::new_in(std::env::temp_dir()).unwrap();
    let root = dir.path().join(test);
    std::fs::create_dir_all(&root).unwrap();
    let store = Store {
        file: record_path(&root),
        primary: None,
    };
    (dir, store)
}

fn row(id: &str, subject: &str, authority: &str) -> Value {
    json!({"decision_id": id, "subject": subject, "authority_source": authority,
               "ts": "2026-10-20T00:00:00Z"})
}

fn store(rows: Vec<Value>) -> impl Fn() -> Result<Index, String> {
    move || {
        Ok(Index {
            rows: rows.clone(),
            damaged: 0,
        })
    }
}

fn no_gh(_: &[&str]) -> Result<(bool, String), String> {
    Ok((true, "[]".to_string()))
}

fn set(home: &Store, sha: &str, laws: Laws) -> Value {
    let out = run_in(
        home,
        "freeze-set",
        &json!({"subject": "rc", "set_by": "team", "repo": "o/r", "sha": sha, "prs": [7]}),
        laws,
        &no_gh,
    );
    serde_json::from_str(&out).unwrap()
}

#[test]
fn freeze_gate_contract() {
    let (_dir, home) = home("freeze");
    let empty = store(vec![]);
    assert_eq!(
        verdict_for_in(&home, Some(8), Some("o/r"), &empty),
        Verdict::Clear
    );
    assert_eq!(set(&home, SHA, &empty)["outcome"], "frozen");

    // AC1: the pin admits PR 7 and another repo; PR 8 is frozen and named.
    let lift = format!("merge-freeze:o/r@sha:{},prs:7", &SHA[..12]);
    assert_eq!(
        verdict_for_in(&home, Some(7), Some("o/r"), &empty),
        Verdict::Clear
    );
    assert_eq!(
        verdict_for_in(&home, Some(8), Some("p/q"), &empty),
        Verdict::Clear
    );
    let frozen = verdict_for_in(&home, Some(8), Some("o/r"), &empty);
    assert!(
        matches!(&frozen, Verdict::Frozen { lift: l, .. } if *l == lift),
        "{frozen:?}"
    );

    // AC2: only an operator row at this pin's subject lifts it.
    let team = store(vec![row("d-1", &lift, "team")]);
    assert!(matches!(
        verdict_for_in(&home, Some(8), Some("o/r"), &team),
        Verdict::Frozen { .. }
    ));
    let other = store(vec![row(
        "d-2",
        "merge-freeze:o/r@sha:ffffffffffff",
        "operator",
    )]);
    assert!(matches!(
        verdict_for_in(&home, Some(8), Some("o/r"), &other),
        Verdict::Frozen { .. }
    ));
    let lifted = store(vec![row("d-3", &lift, "operator")]);
    assert_eq!(
        verdict_for_in(&home, Some(8), Some("o/r"), &lifted),
        Verdict::Clear
    );

    // The spawn-time seed line: a frozen repo renders it with its pin, a
    // lifted one renders none, and another repo sees none either.
    let line = active_freeze_line_in(&home, Some("o/r"), &empty)
        .expect("a frozen repo renders the seed line");
    assert!(line.contains("rc (merge freeze, set_by team)"), "{line}");
    assert!(line.contains(&format!("pinned at {lift}")), "{line}");
    assert!(active_freeze_line_in(&home, Some("o/r"), &lifted).is_none());
    assert!(active_freeze_line_in(&home, Some("p/q"), &empty).is_none());
    // An unknown slug is not inside a repo-scoped freeze: it renders
    // none, and only a version-1 all-repo record could bind it.
    assert!(active_freeze_line_in(&home, None, &empty).is_none());
    // Any harness session can mint a bare chat_attested row, so it holds;
    // the same row carrying the user's chat words lifts.
    let chat = store(vec![row("d-4", &lift, "chat_attested")]);
    assert!(matches!(
        verdict_for_in(&home, Some(8), Some("o/r"), &chat),
        Verdict::Frozen { .. }
    ));
    let mut quoted = row("d-5", &lift, "chat_attested");
    quoted["rationale"] = json!("user in chat: lift it");
    let quoted = store(vec![quoted]);
    assert_eq!(
        verdict_for_in(&home, Some(8), Some("o/r"), &quoted),
        Verdict::Clear
    );

    // AC4: an unreadable store fails closed.
    let broken = || -> Result<Index, String> { Err("gone".to_string()) };
    assert!(matches!(
        verdict_for_in(&home, Some(8), Some("o/r"), &broken),
        Verdict::Unavailable { .. }
    ));

    // AC5: free text never clears; an unlifted set refuses.
    let free = run_in(
        &home,
        "freeze-clear",
        &json!({"evidence": "lifted"}),
        &lifted,
        &no_gh,
    );
    assert!(
        free.contains("--authority operator") && !free.contains("/fno:decide"),
        "{free}"
    );
    let by_chat = run_in(
        &home,
        "freeze-clear",
        &json!({"evidence": "d-4"}),
        &chat,
        &no_gh,
    );
    assert!(by_chat.contains("\"refused\""), "{by_chat}");
    assert!(home.file.exists());
    let again = set(&home, SHA, &empty);
    assert!(
        again["detail"].as_str().unwrap().contains("already active"),
        "{again}"
    );

    // AC3: a lifted pin refuses the same pin and re-arms on a new one.
    let same = set(&home, SHA, &lifted);
    assert!(
        same["detail"].as_str().unwrap().contains("lifted this pin"),
        "{same}"
    );
    let next_sha = "def456def456def456def456def456def456def4";
    assert_eq!(set(&home, next_sha, &lifted)["outcome"], "frozen");
    assert!(matches!(
        verdict_for_in(&home, Some(8), Some("o/r"), &lifted),
        Verdict::Frozen { .. }
    ));

    // A ruling at the current pin, named by id, clears the record.
    let new_lift = format!("merge-freeze:o/r@sha:{},prs:7", &next_sha[..12]);
    let ruled = store(vec![row("d-5", &new_lift, "operator")]);
    let cleared = run_in(
        &home,
        "freeze-clear",
        &json!({"evidence": "d-5"}),
        &ruled,
        &no_gh,
    );
    assert!(cleared.contains("\"lifted\""), "{cleared}");
    assert!(!home.file.exists());

    unreadable_and_v1_contract();
    probe_disarm_contract();
}

fn unreadable_and_v1_contract() {
    let (_dir, home) = home("freeze-v1");
    let empty = store(vec![]);
    std::fs::write(&home.file, "{").unwrap();
    assert!(matches!(
        verdict_for_in(&home, Some(42), None, &empty),
        Verdict::Unavailable { .. }
    ));
    std::fs::write(
        &home.file,
        r#"{"version":1,"subject":"old","set_by":"t","allow":[5]}"#,
    )
    .unwrap();
    assert_eq!(
        verdict_for_in(&home, Some(5), Some("x/y"), &empty),
        Verdict::Clear
    );
    assert!(matches!(
        verdict_for_in(&home, Some(6), Some("x/y"), &empty),
        Verdict::Frozen { ref lift, .. } if lift == "merge-freeze:*@prs:5"
    ));
}

fn probe_disarm_contract() {
    let facts = PrFacts {
        number: 8,
        armed: true,
        ..PrFacts::default()
    };
    let hit = RefCell::new(vec![]);
    let frozen = Verdict::Frozen {
        subject: "rc".into(),
        set_by: "team".into(),
        lift: "merge-freeze:o/r@prs:7".into(),
    };
    let out = probe_outcome(frozen, &facts, &|n| hit.borrow_mut().push(n));
    assert!(matches!(out, ProbeOutcome::Refused(ref r) if r.contains("merge-freeze:o/r@prs:7")));
    assert_eq!(*hit.borrow(), vec![8]);
    let gone = Verdict::Unavailable { detail: "x".into() };
    assert!(matches!(
        probe_outcome(gone, &facts, &|_| {}),
        ProbeOutcome::Inconclusive(_)
    ));
}

#[test]
fn freeze_on_the_primary_binds_every_machine() {
    let primary = crate::store_remote::test_primary::start();
    let on = |test: &str| {
        let (dir, local) = home(test);
        let store = Store {
            file: local.file,
            primary: Some(primary.remote.clone()),
        };
        (dir, store)
    };
    let (_a_dir, macbook) = on("macbook");
    let (_b_dir, imac) = on("imac");
    let empty = store(vec![]);

    // A set on one machine holds an off-pin merge on the other, and
    // writes no local file on either.
    assert_eq!(set(&macbook, SHA, &empty)["outcome"], "frozen");
    assert!(!macbook.file.exists() && !imac.file.exists());
    assert!(matches!(
        verdict_for_in(&imac, Some(8), Some("o/r"), &empty),
        Verdict::Frozen { .. }
    ));
    assert!(set(&imac, SHA, &empty)["detail"]
        .as_str()
        .unwrap()
        .contains("already active"));

    // A clear on the other machine lifts it for both.
    let lift = format!("merge-freeze:o/r@sha:{},prs:7", &SHA[..12]);
    let ruled = store(vec![row("d-1", &lift, "operator")]);
    let cleared = run_in(
        &imac,
        "freeze-clear",
        &json!({"evidence": "d-1"}),
        &ruled,
        &no_gh,
    );
    assert!(cleared.contains("\"lifted\""), "{cleared}");
    assert_eq!(
        verdict_for_in(&macbook, Some(8), Some("o/r"), &empty),
        Verdict::Clear
    );

    // A record an older build left in the local file still holds.
    std::fs::write(
        &imac.file,
        r#"{"version":1,"subject":"old","set_by":"t","allow":[5]}"#,
    )
    .unwrap();
    assert!(matches!(
        verdict_for_in(&imac, Some(6), Some("o/r"), &empty),
        Verdict::Frozen { .. }
    ));

    // An unreachable primary fails closed.
    let dead = Store {
        file: macbook.file.clone(),
        primary: Some(crate::store_remote::test_primary::dead()),
    };
    assert!(matches!(
        verdict_for_in(&dead, Some(8), Some("o/r"), &empty),
        Verdict::Unavailable { .. }
    ));
}
