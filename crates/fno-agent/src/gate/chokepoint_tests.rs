use super::*;
use std::sync::Mutex;

static SEEN: Mutex<Vec<(String, Option<u64>, bool, u32)>> = Mutex::new(Vec::new());

fn record(refused: &Refused) {
    SEEN.lock().unwrap().push((
        refused.row.to_string(),
        refused.holder_pid,
        refused.holder_alive,
        refused.waiter_pid,
    ));
}

static WEDGE: Chokepoint = lock("wedge-test", 10, OnExpiry::Refuse);

#[test]
fn wedged_holder_cannot_block_past_the_bound() {
    let dir = std::env::temp_dir().join(format!("fno-chokepoint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("wedge.lock");
    let bound = Duration::from_millis(200);

    let holder = take_within(&WEDGE, &path, bound, "", false, None).unwrap();
    let refused = take_within(&WEDGE, &path, bound, "", false, Some(record)).unwrap_err();
    // Both bounds read the wait's own measurement, never a clock taken
    // outside the call: the loop exits only once its own reading covers
    // the bound, so `waited` reaches it and a wedged holder cannot
    // shorten it. The ceiling keeps the contract the name promises; its
    // fixed 2s slack absorbs scheduler pauses on a loaded runner, which
    // is what the old outside-the-call ceiling tripped on.
    assert!(
        refused.waited >= bound,
        "gave up early: waited {:?}",
        refused.waited
    );
    let ceiling = bound + Duration::from_secs(2);
    assert!(
        refused.waited < ceiling,
        "blocked past the bound: waited {:?}, ceiling {ceiling:?}",
        refused.waited
    );
    assert_eq!(refused.holder_pid, Some(u64::from(std::process::id())));
    assert!(refused.holder_alive);
    assert!(refused.to_string().contains("is alive"), "{refused}");
    {
        let seen = SEEN.lock().unwrap();
        let rows: Vec<_> = seen.iter().filter(|r| r.0 == "wedge-test").collect();
        assert_eq!(rows.len(), 1, "exactly one event per expiry: {rows:?}");
        assert_eq!(rows[0].3, std::process::id());
    }

    drop(holder);
    std::fs::write(
        &path,
        "{\"pid\": 4194000, \"acquired_at\": \"1999-01-01T00:00:00+00:00\"}\n",
    )
    .unwrap();
    let reacquired = take_within(&WEDGE, &path, bound, "", false, None).unwrap();
    let (pid, _) = read_holder(&path);
    assert_eq!(pid, Some(u64::from(std::process::id())), "restamped");
    drop(reacquired);

    let dead = {
        let held = take_within(&WEDGE, &path, bound, "", false, None).unwrap();
        std::fs::write(
            &path,
            "{\"pid\": 4194000, \"acquired_at\": \"1999-01-01T00:00:00+00:00\"}\n",
        )
        .unwrap();
        let refused = take_within(&WEDGE, &path, bound, "", false, None).unwrap_err();
        drop(held);
        refused
    };
    assert!(!dead.holder_alive);
    assert!(dead.to_string().contains("is dead"), "{dead}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hold_past_thirty_seconds_is_named_once_with_its_op() {
    let dir = std::env::temp_dir().join(format!("fno-longhold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("long.lock");
    let bound = Duration::from_millis(50);
    let held = take_within(&WEDGE, &path, bound, "", false, None).unwrap();
    let old = (chrono::Utc::now() - chrono::Duration::seconds(120))
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
    std::fs::write(
        &path,
        format!(
            "{{\"pid\": {}, \"chokepoint\": \"graph-store\", \"acquired_at\": \"{old}\"}}\n",
            std::process::id()
        ),
    )
    .unwrap();
    let refused = take_within(&WEDGE, &path, bound, "", false, None).unwrap_err();
    assert_eq!(refused.holder_op.as_deref(), Some("graph-store"));
    assert_eq!(refused.event_data()["holder_op"], "graph-store");
    let (_, at) = read_stamp_fields(&path);
    assert!(
        !note_long_hold(&refused, at.as_deref()),
        "the first wait already named it"
    );
    let marker = PathBuf::from(format!("{}.longhold", path.display()));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), old);
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);
}
