use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A private claims root per test, passed explicitly.
///
/// Never through `FNO_CLAIMS_ROOT`: it is process-global and every test in
/// this binary shares it, so a `set_var` here reads whichever test wrote
/// last. Pinning the root as an argument is why these assertions hold under
/// the full threaded suite and not only when run alone.
fn root_for(name: &str) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("fno-single-flight-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    (dir, format!("flight:{name}"))
}

/// The claim this latch is built on is a FILENAME, and the argv it is built
/// from is unbounded. The daemon's own roster sweep carries 25 handles; as
/// raw argv that key was 954 bytes, `claims::acquire` refused it, and the
/// latch spawned every single time while saying nothing.
#[test]
fn a_real_roster_key_fits_inside_what_a_claim_accepts() {
    let handles: Vec<String> = (0..25)
        .map(|i| format!("119e3c52-62bf-43b4-b3c4-3c7ce659f{i:03}"))
        .collect();
    let key = flight_key(&["agents", "truth", "--handles", &handles.join(",")]);
    assert!(
        key.len() <= claims::MAX_KEY_LENGTH,
        "key is {} bytes, over MAX_KEY_LENGTH={}",
        key.len(),
        claims::MAX_KEY_LENGTH
    );
    assert!(
        claims::encode_key(&key).len() <= claims::MAX_ENCODED_FILENAME_BYTES,
        "encoded filename is {} bytes, over MAX_ENCODED_FILENAME_BYTES={}",
        claims::encode_key(&key).len(),
        claims::MAX_ENCODED_FILENAME_BYTES
    );
    // The bound must not have been bought by collapsing distinct work.
    let mut other = handles.clone();
    other.push("119e3c52-62bf-43b4-b3c4-3c7ce659f999".to_string());
    assert_ne!(
        key,
        flight_key(&["agents", "truth", "--handles", &other.join(",")])
    );
}

/// A joiner whose holder stops being alive must not wait out the budget:
/// no record is coming, and the claim says so. A dead holder is the case
/// that bites hardest, because the claim TTL outlives every join budget.
#[test]
fn a_holder_that_stops_running_ends_the_wait_before_the_budget_does() {
    let (root, key) = root_for("holder-released");
    claims::acquire(
        &key,
        "foreign-holder",
        claims::AcquireOpts {
            ttl_ms: Some(120_000),
            root: Some(root.clone()),
            ..Default::default()
        },
    );
    let release_key = key.clone();
    let release_root = root.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = claims::release(&release_key, "foreign-holder", Some(&release_root), None);
    });
    let budget = Duration::from_secs(30);
    let flight = run_or_join_at(Some(&root), &key, Duration::from_secs(10), budget, |_| {
        Some(b"own-answer".to_vec())
    });
    assert_eq!(flight.kind, FlightKind::Timeout);
    assert_eq!(flight.stdout.as_deref(), Some(&b"own-answer"[..]));
    assert!(
        flight.waited_ms < budget.as_millis() as u64,
        "waited {}ms of a {}ms budget for an answer nobody was writing",
        flight.waited_ms,
        budget.as_millis()
    );

    // The harder half: a holder whose PROCESS died. Its claim stays
    // unexpired for the whole minimum TTL, which outlives every join
    // budget, so a `Free`-only check would have left this one waiting.
    let (root, key) = root_for("holder-died");
    let dead = reaped_pid();
    claims::acquire(
        &key,
        "dead-holder",
        claims::AcquireOpts {
            pid: Some(dead),
            ttl_ms: Some(120_000),
            root: Some(root.clone()),
            ..Default::default()
        },
    );
    assert_ne!(
        claims::status(&key, Some(&root)).0,
        claims::ClaimState::Live,
        "the fixture must not be alive, or this proves nothing"
    );
    let flight = run_or_join_at(Some(&root), &key, Duration::from_secs(10), budget, |_| {
        Some(b"own-answer".to_vec())
    });
    assert_eq!(flight.kind, FlightKind::Timeout);
    assert!(flight.waited_ms < budget.as_millis() as u64);
    let _ = claims::release(&key, "dead-holder", Some(&root), None);
}

/// A pid that ran and was reaped, so it names no live process.
fn reaped_pid() -> u32 {
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .expect("spawn");
    let pid = child.id();
    child.wait().expect("wait");
    pid
}

// AC2: a fresh record answers and nothing runs.
#[test]
fn second_caller_inside_the_ttl_reads_the_cache() {
    let (root, key) = root_for("ac2");
    let runs = Arc::new(AtomicUsize::new(0));
    let ttl = Duration::from_secs(10);
    for _ in 0..2 {
        let runs = Arc::clone(&runs);
        run_or_join_at(Some(&root), &key, ttl, Duration::from_secs(5), move |_| {
            runs.fetch_add(1, Ordering::SeqCst);
            Some(b"answer".to_vec())
        });
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

// AC3: a second caller arriving while a flight is held waits for the
// holder's answer instead of starting one.
#[test]
fn a_joiner_waits_for_the_holders_answer() {
    let (root, key) = root_for("ac3");
    let path = record_path(&root, &key);
    // Hold the claim from a foreign holder, then answer from a thread.
    claims::acquire(
        &key,
        "foreign-holder",
        claims::AcquireOpts {
            ttl_ms: Some(120_000),
            root: Some(root.clone()),
            ..Default::default()
        },
    );
    let writer_path = path.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        write_record(&writer_path, b"holder-answer");
    });
    let flight = run_or_join_at(
        Some(&root),
        &key,
        Duration::from_secs(10),
        Duration::from_secs(5),
        |_| panic!("a joiner must not run the work"),
    );
    assert_eq!(flight.kind, FlightKind::Join);
    assert_eq!(flight.stdout.as_deref(), Some(&b"holder-answer"[..]));
    assert!(flight.waited_ms > 0);
    let _ = claims::release(&key, "foreign-holder", Some(&root), None);
}

// A record left by a PREVIOUS flight must not satisfy a joiner: it would
// hand back an answer to a question nobody asked in this round.
#[test]
fn a_joiner_ignores_a_record_written_before_it_arrived() {
    let (root, key) = root_for("join-floor");
    let path = record_path(&root, &key);
    write_record(&path, b"previous");
    let floor = claims::now_ms() + 1;
    assert!(read_record(&path, None, Some(floor)).is_none());
}
