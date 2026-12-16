use super::*;

fn record() -> Record {
    Record {
        name: "t-cold".to_string(),
        spawner: "delia".to_string(),
        node: "x-1".to_string(),
        child_pid: 200,
        child_start: Some(7),
        lane_pid: 100,
        lane_start: Some(3),
        created_ms: 1_000,
    }
}

#[test]
fn a_run_whose_lane_and_child_are_both_gone_owes_one_notice() {
    let rec = record();
    let now = rec.created_ms + 60_000;

    // A live lane speaks for itself, and a live child has not ended yet.
    let lane_up = |pid: u32, _: Option<u64>| pid == 100;
    let child_up = |pid: u32, _: Option<u64>| pid == 200;
    assert_eq!(verdict(&rec, now, &lane_up), Verdict::Wait);
    assert_eq!(verdict(&rec, now, &child_up), Verdict::Wait);

    // Both gone: the notice names the worker, the node and the claim to check.
    let gone = |_: u32, _: Option<u64>| false;
    let Verdict::Owe(text) = verdict(&rec, now, &gone) else {
        panic!("both pids gone owes a notice");
    };
    // Unwatched, never "no RESULT": one can have been printed and lost.
    assert!(
        text.contains("t-cold on x-1 ended unwatched: no live spawner saw the exit."),
        "{text}"
    );
    assert!(!text.contains("no RESULT"), "{text}");
    assert!(text.contains("fno agent claim status node:x-1"), "{text}");
    assert!(!text.contains("stderr"), "no stderr was ever read: {text}");

    // Past the keep bound the record goes without a word, alive or not.
    assert_eq!(
        verdict(&rec, rec.created_ms + KEEP_MS + 1, &lane_up),
        Verdict::Expire
    );
}

#[test]
fn a_respawn_under_one_name_keeps_the_earlier_record_until_its_own_disarm() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let first = record();
    let second = Record {
        child_pid: 999,
        ..record()
    };
    for rec in [&first, &second] {
        let file = path(&home, &rec.name, rec.child_pid);
        crate::state::write_json_atomic(&file, rec).unwrap();
    }

    // The second lane saw its child end: the first run's notice is still owed.
    disarm(&home, &second.name, second.child_pid);
    assert!(!path(&home, &second.name, second.child_pid).exists());
    assert!(path(&home, &first.name, first.child_pid).exists());
}
