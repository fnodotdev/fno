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
