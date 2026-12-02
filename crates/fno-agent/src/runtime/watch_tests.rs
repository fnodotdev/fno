use super::*;

#[test]
fn render_frame_maps_each_kind() {
    let r = |v: Value| render_frame(&v);
    assert_eq!(
        r(json!({"kind": "system"})).unwrap(),
        "  · session ready ()"
    );
    assert_eq!(
        r(json!({"kind": "system", "subtype": null})).unwrap(),
        "  · session ready (None)"
    );
    assert_eq!(r(json!({"kind": "stream_event", "delta": 0})), None);
    assert_eq!(r(json!({"kind": "assistant"})).unwrap(), "  -> ");
    assert_eq!(
        r(json!({"kind": "result", "is_error": 1})).unwrap(),
        "  x turn errored"
    );
    assert_eq!(r(json!({"kind": 7})), None);
    assert_eq!(r(json!({})), None);
}

#[test]
fn watch_loop_keeps_cursor_and_stops_on_interrupt() {
    let mut seen = Vec::new();
    let polls = std::cell::Cell::new(0);
    let rc = watch_loop(
        |c| {
            seen.push(c);
            Some(json!({"frames": [], "next": 4}))
        },
        || polls.set(polls.get() + 1),
        || polls.get() >= 2,
    );
    assert_eq!(rc, 0);
    assert_eq!(seen, vec![0, 4]);
    assert_eq!(
        watch_loop(|_| Some(json!({"child_alive": null})), || {}, || false),
        0
    );
}
