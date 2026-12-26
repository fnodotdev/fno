use super::*;

#[test]
fn kill_pgrp_refuses_the_callers_own_group() {
    // Our own pid has no private session, so getpgid resolves to our
    // group; the refusal must leave us alive and report no signal sent.
    assert!(!kill_pgrp(std::process::id(), libc::SIGCONT));
}

#[test]
fn target_nofile_soft_raises_toward_a_raisable_hard_limit() {
    assert_eq!(target_nofile_soft(1024, 1_048_576), Some(65536));
}

#[test]
fn target_nofile_soft_is_capped_below_an_unlimited_hard_limit() {
    assert_eq!(target_nofile_soft(1024, libc::RLIM_INFINITY), Some(65536));
}

#[test]
fn target_nofile_soft_never_lowers_an_already_higher_soft_limit() {
    assert_eq!(target_nofile_soft(100_000, libc::RLIM_INFINITY), None);
}

#[test]
fn target_nofile_soft_is_bounded_by_a_low_hard_limit() {
    assert_eq!(target_nofile_soft(256, 1024), Some(1024));
}

#[test]
fn target_nofile_soft_does_nothing_once_soft_meets_the_bounded_target() {
    assert_eq!(target_nofile_soft(1024, 1024), None);
}
