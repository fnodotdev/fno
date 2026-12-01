use super::*;

#[test]
fn idle_counts_from_the_boot_when_the_anchor_predates_it() {
    // Last activity 100s, boot at 1000s, now 3000s: the powered-off
    // stretch between them is not idle, so the clock starts at boot.
    assert_eq!(awake_idle_from(100, 3000, Some(1_000_000)), 2000);
    // An anchor inside this boot is untouched.
    assert_eq!(awake_idle_from(1500, 3000, Some(1_000_000)), 1500);
    // A boot the host cannot read never invents a clamp.
    assert_eq!(awake_idle_from(100, 3000, None), 2900);
    // A future anchor clamps to zero, like every other idle read.
    assert_eq!(awake_idle_from(3000, 2000, Some(1_000_000)), 0);
}
