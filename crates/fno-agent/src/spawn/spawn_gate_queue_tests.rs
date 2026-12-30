use super::*;

/// An unknown effective cap, the shape every fallback clause test wants.
fn no_state() -> crate::capacity::Effective {
    crate::capacity::Effective {
        cap: 23,
        ceiling: 23,
        ..Default::default()
    }
}

/// AC5-TEXT: the shared refusal sentence names the probe field that lists
/// every counted row, marks the operator-waiting share, and never again
/// blames a population its own recommended reader cannot see.
#[test]
fn slot_refusal_line_names_the_probe_and_marks_waiting_rows() {
    let line = slot_refusal_line(3, &no_state(), 3, &[], 1, "refusing (--no-wait).");
    assert!(line.contains("fno agent admit status"), "{line}");
    assert!(line.contains("slot_rows"), "{line}");
    assert!(
        line.contains("1 of the rows wait on an operator question"),
        "{line}"
    );
    assert!(!line.contains("--status quiet"), "{line}");
    assert!(!line.contains("fno agent fleet top"), "{line}");

    let line = slot_refusal_line(3, &no_state(), 3, &[], 0, "refusing (--no-wait).");
    assert!(!line.contains("wait on an operator question"), "{line}");
}

/// Only 5 of 54 attempts launched in 4 hours, with no word. A waiting
/// spawn names its place and what it waits on, and a --no-wait refusal
/// carries the same place in its receipt.
#[test]
fn a_waiting_spawn_names_its_place_and_reason() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("fno-queue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let me = std::process::id();
    let mut first = Queue::new(Some(root.clone()), "spawn-gate:1:first", me);
    let line = first.tick("max_live").expect("the first wait prints");
    assert!(
        line.starts_with("spawn queued: place 1 of 1 waiting"),
        "{line}"
    );
    assert!(line.contains("waiting on max_live"), "{line}");
    assert!(first.tick("max_live").is_none(), "the next line waits 30s");

    let mut second = Queue::new(Some(root.clone()), "spawn-gate:2:second", me);
    let line = second.tick("fleet_cpu_share").unwrap();
    assert!(line.contains("place 2 of 2 waiting"), "{line}");
    let back = Queue::new(Some(root.clone()), "spawn-gate:3:no-wait", me);
    let mut receipt = json!({"reason": "no_wait"});
    back.annotate(&mut receipt, "max_live");
    assert_eq!(
        (&receipt["queue_place"], &receipt["queue_size"]),
        (&json!(3), &json!(3))
    );
    assert_eq!(receipt["waiting_on"], "max_live");
    assert_eq!(
        place_note(Some(&receipt)),
        ", place 3 of 3 waiting on max_live"
    );

    drop(first);
    second.annotate(&mut receipt, "fleet_cpu_share");
    assert_eq!(
        receipt["queue_place"], 1,
        "a spawn that left frees its place"
    );
    drop(second);
    let _ = std::fs::remove_dir_all(&root);
}
