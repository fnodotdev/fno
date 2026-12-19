use super::*;

#[test]
fn kill_pgrp_refuses_the_callers_own_group() {
    // Our own pid has no private session, so getpgid resolves to our
    // group; the refusal must leave us alive and report no signal sent.
    assert!(!kill_pgrp(std::process::id(), libc::SIGCONT));
}
