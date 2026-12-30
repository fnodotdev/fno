use super::*;
use crate::store_remote::test_primary;

fn machine(id: &str, host: &str, beat_at: i64) -> Machine {
    Machine {
        machine_id: id.into(),
        host: host.into(),
        owner: "jason".into(),
        role: "worker".into(),
        beat_at,
        cpu: Some(0.25),
        takes_work: true,
        ..Machine::default()
    }
}

fn session(machine_id: &str, name: &str, id: &str, parent: Option<&str>) -> Session {
    Session {
        machine_id: machine_id.into(),
        name: name.into(),
        session: Some(id.into()),
        parent: parent.map(str::to_string),
        ..Session::default()
    }
}

#[test]
fn fleet_beacon_each_machine_replaces_only_its_own_rows() {
    let primary = test_primary::start();
    let a = machine("mac-a", "mbp", 1000);
    let b = machine("mac-b", "linux1", 1000);
    publish(
        &primary.remote,
        &a,
        &[session("mac-a", "w1", "aaaa1111", None)],
    )
    .unwrap();
    publish(
        &primary.remote,
        &b,
        &[session("mac-b", "w2", "bbbb2222", None)],
    )
    .unwrap();
    // A's next beat drops w1 and adds w3; B's rows stay as B wrote them.
    let a2 = Machine {
        beat_at: 1060,
        ..a.clone()
    };
    publish(
        &primary.remote,
        &a2,
        &[session("mac-a", "w3", "cccc3333", None)],
    )
    .unwrap();

    let Fleet {
        machines, sessions, ..
    } = read(&primary.remote).unwrap();
    assert_eq!(machines.len(), 2);
    assert_eq!(
        machines
            .iter()
            .find(|m| m.machine_id == "mac-a")
            .unwrap()
            .beat_at,
        1060
    );
    let names: Vec<_> = sessions
        .iter()
        .map(|s| (s.machine_id.as_str(), s.name.as_str()))
        .collect();
    assert_eq!(names, vec![("mac-a", "w3"), ("mac-b", "w2")]);
}

#[test]
fn a_small_beat_keeps_the_machine_fresh_and_its_session_facts_attached() {
    let primary = test_primary::start();
    let mut a = machine("mac-a", "mbp", 1000);
    a.display_name = Some("desk".into());
    a.login = Some("jn".into());
    let mut w1 = session("mac-a", "w1", "aaaa1111", None);
    w1.route = Some("zai".into());
    w1.model = Some("opus".into());
    w1.last_message = Some("done".into());
    w1.workspace = Some("fno".into());
    w1.badge = Some("idle".into());
    publish(&primary.remote, &a, &[w1.clone()]).unwrap();
    // Left by an older beat, so it must stay behind.
    primary
        .remote
        .script("INSERT INTO fleet_turn (machine_id, name, last_message, beat_at) VALUES ('mac-a', 'gone', 'old', 900);")
        .unwrap();
    for beat_at in [1240, 1480] {
        a.beat_at = beat_at;
        touch(&primary.remote, &a).unwrap();
    }

    let fleet = read(&primary.remote).unwrap();
    assert_eq!(fleet.seat_error, None);
    let row = fleet.machines.first().unwrap();
    assert_eq!((row.beat_at, row.sessions_read_at), (1480, Some(1000)));
    assert_eq!(row.display_name.as_deref(), Some("desk"));
    assert_eq!(row.login.as_deref(), Some("jn"));
    assert_eq!(fleet.sessions, vec![w1]);
    // The relay asks for one host. The newest row of that name answers, so a
    // machine whose daemon files no login never gets the login of an old row.
    let login = |host: &str| login_of(&primary.remote, host);
    assert_eq!(login("MBP.local").as_deref(), Some("jn"));
    assert_eq!(login("elsewhere"), None);
    primary
        .remote
        .script("INSERT INTO fleet_machine (machine_id, host, owner, role, beat_at, takes_work) VALUES ('mac-z', 'mbp', 'zed', 'worker', 1490, 1);")
        .unwrap();
    assert_eq!(login("mbp"), None);
    let stale = primary
        .remote
        .execute("SELECT beat_at FROM fleet_turn WHERE name = 'gone'", &[])
        .unwrap();
    let stale = stale.rows.first().and_then(|r| r.first()).unwrap();
    assert_eq!(stale.integer(), Some(900));

    let map = map_json(
        &fleet.machines,
        &fleet.sessions,
        "mac-a",
        1500,
        DEFAULT_FRESH_S,
    );
    let row = map.pointer("/machines/0").unwrap();
    assert_eq!(row.pointer("/fresh"), Some(&json!(true)));
    assert_eq!(row.pointer("/sessions_age_s"), Some(&json!(500)));
    let line = machine_line(row);
    assert!(line.contains("online") && line.contains("sessions read 8m ago"));
}

#[test]
fn fleet_beacon_stale_machine_reads_offline_and_child_names_cross_machine_parent() {
    let machines = vec![
        machine("mac-a", "mbp", 1000),
        machine("mac-b", "linux1", 400),
    ];
    let sessions = vec![
        session("mac-a", "lead", "abcdef123456", None),
        session("mac-b", "child", "99998888", Some("abcdef12")),
    ];
    let map = map_json(&machines, &sessions, "mac-a", 1010, DEFAULT_FRESH_S);
    let rows = map["machines"].as_array().unwrap();
    assert_eq!(rows[0]["fresh"], json!(true));
    assert_eq!(rows[0]["local"], json!(true));
    assert_eq!(rows[1]["fresh"], json!(false));
    assert_eq!(rows[1]["age_s"], json!(610));
    assert!(machine_line(&rows[1]).contains("offline 610s"));
    assert_eq!(rows[1]["sessions"][0]["parent_at"], json!("lead@mbp"));
    assert!(render(&map).contains("child - - - - <- lead@mbp"));
}

#[test]
fn fleet_beacon_route_roundtrips_carries_through_a_missed_beat_and_drops_a_gone_session() {
    let primary = test_primary::start();
    let a = machine("mac-a", "mbp", 1000);
    let mut routed = session("mac-a", "w1", "aaaa1111", None);
    routed.route = Some("zai".into());
    publish(&primary.remote, &a, &[routed]).unwrap();
    let Fleet { sessions, .. } = read(&primary.remote).unwrap();
    assert_eq!(
        sessions.first().and_then(|s| s.route.as_deref()),
        Some("zai")
    );
    let map = map_json(&[a], &sessions, "mac-a", 1010, DEFAULT_FRESH_S);
    let seat_route = map
        .get("machines")
        .and_then(Value::as_array)
        .and_then(|m| m.first())
        .and_then(|m| m.get("sessions"))
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(|s| s.get("route"));
    assert_eq!(seat_route, Some(&json!("zai")));

    // A full beat whose census misses the provider keeps the live session's
    // last route.
    let route_of = |remote: &Remote, name: &str| {
        read(remote)
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.name == name)
            .and_then(|s| s.route.clone())
    };
    let a = machine("mac-a", "mbp", 1100);
    publish(
        &primary.remote,
        &a,
        &[session("mac-a", "w1", "aaaa1111", None)],
    )
    .unwrap();
    assert_eq!(route_of(&primary.remote, "w1").as_deref(), Some("zai"));

    // A reused name under another session id inherits nothing.
    let a = machine("mac-a", "mbp", 1150);
    publish(
        &primary.remote,
        &a,
        &[session("mac-a", "w1", "cccc3333", None)],
    )
    .unwrap();
    assert_eq!(route_of(&primary.remote, "w1"), None);

    // A session that left the beat loses its row.
    let a = machine("mac-a", "mbp", 1175);
    let mut routed = session("mac-a", "w1", "aaaa1111", None);
    routed.route = Some("zai".into());
    publish(&primary.remote, &a, &[routed]).unwrap();
    let a = machine("mac-a", "mbp", 1200);
    publish(
        &primary.remote,
        &a,
        &[session("mac-a", "w3", "dddd4444", None)],
    )
    .unwrap();
    let rows = primary
        .remote
        .execute(
            "SELECT name FROM fleet_route WHERE machine_id = 'mac-a'",
            &[],
        )
        .unwrap();
    assert!(rows.rows.is_empty());

    // A machine whose beat predates the table files no route row; the read
    // keeps null rather than mounting a wrong lane.
    let b = machine("mac-b", "linux1", 1000);
    publish(
        &primary.remote,
        &b,
        &[session("mac-b", "w2", "bbbb2222", None)],
    )
    .unwrap();
    let Fleet { sessions, .. } = read(&primary.remote).unwrap();
    let w2 = sessions.iter().find(|s| s.name == "w2").unwrap();
    assert_eq!(w2.route, None);
}

#[test]
fn a_beat_synthesizes_the_badge_from_its_own_readings() {
    // A machine whose mux serves no card still carries the glyph: the beat
    // answers from needs_input and the transcript status word.
    let top = json!({"workers": [
        {"name": "a", "status": "writing"},
        {"name": "b", "status": "quiet"},
        {"name": "c", "status": "parked"},
        {"name": "d", "status": "writing", "needs_input": true},
        {"name": "e", "status": "writing", "badge": "done"},
    ]});
    let sessions = sessions_from_top("mac-a", &top);
    let badge_of = |name: &str| {
        sessions
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .badge
            .clone()
    };
    assert_eq!(badge_of("a"), Some("working".into()));
    assert_eq!(badge_of("b"), None);
    assert_eq!(badge_of("c"), Some("done".into()));
    assert_eq!(badge_of("d"), Some("blocked".into()));
    assert_eq!(badge_of("e"), Some("done".into()));
}

#[test]
fn a_beat_samples_an_activity_ring_and_the_card_wins() {
    // The beat diffs the registry row's cumulative pair, keeps 8 cells, and
    // never clobbers a card the mux filed. A session the beat stops naming
    // loses its ring.
    let top = json!({"workers": [{"name": "a", "session_id": "s1",
        "tool_calls": 10, "tool_errors": 1}]});
    let mut rings = Default::default();
    let mut sessions = sessions_from_top("mac-a", &top);
    sample_beat_rings(&mut rings, &mut sessions);
    let s1 = sessions.iter().find(|s| s.name == "a").unwrap();
    assert_eq!(s1.activity, Some(json!([[10, 1]])));
    // Second beat: the delta is the cell, not the cumulative.
    let top2 = json!({"workers": [{"name": "a", "session_id": "s1",
        "tool_calls": 14, "tool_errors": 1}]});
    let mut sessions2 = sessions_from_top("mac-a", &top2);
    sample_beat_rings(&mut rings, &mut sessions2);
    let s = sessions2.iter().find(|s| s.name == "a").unwrap();
    assert_eq!(s.activity, Some(json!([[10, 1], [4, 0]])));
    // The card wins when the mux filed one.
    let top3 = json!({"workers": [{"name": "a", "session_id": "s1",
        "tool_calls": 20, "tool_errors": 0, "activity": [[1,1],[2,2]]}]});
    let mut sessions3 = sessions_from_top("mac-a", &top3);
    sample_beat_rings(&mut rings, &mut sessions3);
    let s3 = sessions3.iter().find(|s| s.name == "a").unwrap();
    assert_eq!(s3.activity, Some(json!([[1, 1], [2, 2]])));
}

#[test]
fn fleet_beacon_demo_host_renames_only_the_local_machine_row() {
    let machines = [
        machine("mac-a", "studio-a", 1000),
        machine("mac-b", "laptop-b", 1000),
    ];
    let map = map_json_as(
        &machines,
        &[],
        "mac-a",
        1010,
        DEFAULT_FRESH_S,
        Some("demo-host".into()),
    );
    let hosts = |map: &Value| -> Vec<String> {
        map.get("machines")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter_map(|m| m.get("host").and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    assert_eq!(hosts(&map), ["demo-host", "laptop-b"]);
    let plain = map_json_as(&machines, &[], "mac-a", 1010, DEFAULT_FRESH_S, None);
    assert_eq!(hosts(&plain), ["studio-a", "laptop-b"]);
}
