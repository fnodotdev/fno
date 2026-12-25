use super::*;
use tempfile::TempDir;

fn command_args(key: &str, holder: &str, td: &TempDir) -> Vec<String> {
    vec![
        key.to_string(),
        "--holder".into(),
        holder.into(),
        "--claims-root".into(),
        td.path().to_string_lossy().into_owned(),
        "--ttl-ms".into(),
        FLIGHT_TTL_MS.to_string(),
    ]
}

#[test]
fn held_requests_count_against_the_current_holder() {
    let td = TempDir::new().unwrap();
    let key = "flight:test-reset";
    let opts = claims::AcquireOpts {
        ttl_ms: Some(FLIGHT_TTL_MS),
        reason: Some("flight-gate test: A".into()),
        root: Some(td.path().to_path_buf()),
        ..Default::default()
    };
    assert!(matches!(
        claims::acquire(key, "A", opts),
        claims::AcquireOutcome::Acquired(_)
    ));
    // Two held attempts against A: the tally reads 2.
    assert_eq!(count_held_request(key, Some(td.path())), 1);
    assert_eq!(count_held_request(key, Some(td.path())), 2);
    claims::release(key, "A", Some(td.path()), None).unwrap();

    // B's acquire resets the sidecar: the count belongs to the new holder.
    let rc = run_flight_acquire(&command_args(key, "B", &td));
    assert_eq!(rc, 0, "B must acquire");
    let path = requests_path(key, Some(td.path())).unwrap();
    assert!(!path.exists(), "a fresh acquire starts the count at zero");

    // One held attempt against B reads requests: 1, not 3.
    assert_eq!(count_held_request(key, Some(td.path())), 1);
}

#[test]
fn the_held_receipt_names_the_expiry() {
    let td = TempDir::new().unwrap();
    let key = "flight:test-expires";
    assert_eq!(run_flight_acquire(&command_args(key, "A", &td)), 0);
    let receipt = held_receipt_value(key, Some(td.path()));
    assert_eq!(receipt["acquired"], false);
    assert_eq!(receipt["key"], key);
    let expires = receipt["expires"]
        .as_str()
        .expect("expires must be an ISO string when the lease has a TTL");
    assert!(expires.ends_with('Z'));
}

#[test]
fn a_dead_holder_gives_way_at_once_and_another_machines_holder_does_not() {
    let td = TempDir::new().unwrap();
    let root = Some(td.path());
    let key = "flight:test-dead";
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let opts = |pid: Option<u32>| claims::AcquireOpts {
        pid,
        ttl_ms: Some(FLIGHT_TTL_MS),
        root: Some(td.path().to_path_buf()),
        ..Default::default()
    };
    let took = |outcome| matches!(outcome, AcquireOutcome::Acquired(_));
    assert!(took(claims::acquire(key, "killed", opts(Some(pid)))));
    let mut elsewhere = claims::status(key, root).1.unwrap();

    assert!(took(acquire_from_the_dead(key, "next", opts(None))));
    assert!(!took(acquire_from_the_dead(key, "third", opts(None))));

    // The same pid, dead here, under a claim another machine wrote.
    elsewhere.machine_id = Some("another-machine".into());
    elsewhere.host = "another-host".into();
    crate::claim_store::seed_at_path(&claims::claim_path(key, root).unwrap(), &elsewhere);
    assert!(!took(acquire_from_the_dead(key, "next", opts(None))));
}
