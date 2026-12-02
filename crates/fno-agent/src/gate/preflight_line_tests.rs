use super::*;

/// The timeout line names the leg, the bound, and the escape hatch, and
/// never carries the old spawn-failed wording: a kill at the preflight
/// bound must read as a slow queue, not a broken environment.
#[test]
fn preflight_timeout_message_names_the_leg_and_the_escape() {
    let line = timeout_line(std::time::Duration::from_secs(3600));
    assert!(line.contains(PREFLIGHT_READ), "{line}");
    assert!(line.contains("timed out after 3600s"), "{line}");
    assert!(!line.contains("spawn failed"), "{line}");
    assert!(line.contains("--no-preflight"), "{line}");
    assert!(line.contains("narrow the preflight"), "{line}");
}
