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
#[path = "preflight_line_tests.rs"]
mod tests;
