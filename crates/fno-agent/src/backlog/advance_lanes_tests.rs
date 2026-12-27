use super::requested_width;

#[test]
fn no_max_takes_the_gate_headroom_and_max_wins() {
    assert_eq!(requested_width(None, || 2), 2);
    assert_eq!(requested_width(None, || 0), 1);
    assert_eq!(
        requested_width(Some(1), || panic!("--max never reads the gate")),
        1
    );
    assert_eq!(requested_width(Some(-3), || 9), 0);
}
