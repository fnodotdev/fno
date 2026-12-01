//! The pr-push preflight leg's operator-facing line. Render-only: no read,
//! no gate. A home outside `pr_push.rs` keeps the guarded-push file free of
//! message plumbing and this contract's test out of the audited push zone.

/// The preflight leg's read label. Shared by the bounded read and the
/// timeout line, so the operator's two printed lines name the same leg.
pub(crate) const PREFLIGHT_READ: &str = "pr-push-preflight";

/// The operator line for a preflight leg killed at its bound: it names the
/// leg, the bound, and the escape hatch, so a slow queue reads as a slow
/// queue and never as a broken environment.
pub(crate) fn timeout_line(bound: std::time::Duration) -> String {
    format!(
        "pr-push: the preflight leg ({PREFLIGHT_READ}) timed out after {}s and was killed; \
         nothing pushed. That is a slow queue, not a broken environment: \
         rerun with --no-preflight, or narrow the preflight.",
        bound.as_secs()
    )
}

#[cfg(test)]
mod tests {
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
}
