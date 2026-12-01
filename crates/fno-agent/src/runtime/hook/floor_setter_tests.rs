use super::refuse_floor_setter;

#[test]
fn hook_refuses_a_floor_tool_call_and_passes_the_rest() {
    assert!(refuse_floor_setter("fno agent spawn --floor 8").is_some());
    assert!(refuse_floor_setter("fno agent spawn --floor=8 w1 hi").is_some());
    assert!(refuse_floor_setter("fno agent spawn w1 hi --floor 2").is_some());
    // Past the fence the flag is the harness's, and other lines never
    // refuse.
    assert!(refuse_floor_setter("fno agent spawn -- --floor 3").is_none());
    assert!(refuse_floor_setter("fno agent spawn w1 hi").is_none());
    assert!(refuse_floor_setter("fno agent admit status").is_none());
    assert!(refuse_floor_setter("git status").is_none());
    // A quoted payload string is payload, never the setter.
    assert!(refuse_floor_setter("fno agent spawn w1 \"use --floor N\"").is_none());
    assert!(refuse_floor_setter("fno agent spawn w1 \"say \\\"hi\\\" --floor x\"").is_none());
}
