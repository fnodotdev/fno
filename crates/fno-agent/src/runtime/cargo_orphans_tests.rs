use super::*;
use crate::claims::PidProbe;

fn row(pid: u32, ppid: u32) -> crate::census::ProcRow {
    crate::census::test_proc_row(pid, ppid, "")
}

#[test]
fn owner_chain_judges_dead_links_the_cap_and_stops_below_the_daemon() {
    // daemon 10 (ppid 1) -> pty host 20 -> session 30 -> shell 40 -> cargo 50 -> rustc 60
    let table = [
        row(10, 1),
        row(20, 10),
        row(30, 20),
        row(40, 30),
        row(50, 40),
        row(60, 50),
    ];
    assert_eq!(ancestor_chain(&table, 50), vec![40, 30, 20]);
    assert_eq!(crate::census::descendants(&table, 40), vec![50, 60]);

    let mut metadata = Map::new();
    metadata.insert(OWNER_CHAIN.to_string(), json!([[40, 1_000], [30, 900]]));
    let hour = 3_600_000;
    let alive = |pid: i32| PidProbe::Created(if pid == 40 { 1_000 } else { 900 });
    assert_eq!(orphan_reason(&metadata, 0, 60_000, hour, &alive), None);

    let session_gone = |pid: i32| {
        if pid == 30 {
            PidProbe::Absent
        } else {
            PidProbe::Created(1_000)
        }
    };
    assert_eq!(
        orphan_reason(&metadata, 0, 60_000, hour, &session_gone).as_deref(),
        Some("owner pid 30 is gone")
    );
    let recycled = |pid: i32| PidProbe::Created(if pid == 40 { 1_000 } else { 50_000 });
    assert!(orphan_reason(&metadata, 0, 60_000, hour, &recycled).is_some());
    assert_eq!(
        orphan_reason(&metadata, 0, hour + 60_000, hour, &alive).as_deref(),
        Some("held 61m, over the 60m cap")
    );
    // The whole-suite lane may outlast the cap while its owner lives.
    let mut full = metadata.clone();
    full.insert(FULL_SUITE.to_string(), Value::Bool(true));
    assert_eq!(orphan_reason(&full, 0, 2 * hour, hour, &alive), None);
    // A cargo already under pid 1 at acquire has an empty chain: no link
    // to lose, so only the cap frees it.
    let mut no_owner = Map::new();
    no_owner.insert(OWNER_CHAIN.to_string(), json!([]));
    assert_eq!(orphan_reason(&no_owner, 0, 60_000, hour, &alive), None);
    assert!(orphan_reason(&no_owner, 0, hour + 60_000, hour, &alive).is_some());
    // A user build records no chain and is never judged, however long it holds.
    assert_eq!(
        orphan_reason(&Map::new(), 0, 10 * hour, hour, &session_gone),
        None
    );
}
