//! One GitHub-read retry helper for the gate readers.
//!
//! On 2026-11-16 a GitHub 502 burst turned green heads red: each gate
//! reader treats a failed `gh api` read as data, and one transient
//! failure decided a verdict. The cure is shared, not per reader: every
//! reader routes its GitHub reads through [`retried_read`] with
//! [`transient`] as the classifier, exactly as `scripts/ci/ci-required.sh`
//! retries its own reads with its `gh_read_retry`.
//!
//! The contract: a failed GitHub read is an absent result, never a
//! verdict. A read retries what GitHub itself is failing - a named
//! `(HTTP 5xx)`, a `(HTTP 429)`, or an error with no HTTP status at all
//! (DNS, reset, timeout). A named other status is GitHub answering no
//! (auth, permissions, a missing ref); it will not heal, so the read
//! gives up at once. An exhausted read returns the last attempt's error
//! verbatim, so a caller's message never changes shape.
//!
//! Writes never retry: a 5xx on a mutation may have taken effect
//! server-side, and replaying it could double the write. [`transient`]
//! classifies error text only; the caller decides which failures are
//! reads.

/// Attempts per read, backing off from [`READ_BACKOFF_S`] and doubling
/// (2s, 4s, 8s, 16s: 30s across five tries). The same budget
/// `ci-required.sh` applies through its retry knobs.
pub(crate) const READ_ATTEMPTS: u32 = 5;
pub(crate) const READ_BACKOFF_S: u64 = 2;

/// True when `err` is GitHub itself failing rather than GitHub refusing:
/// a named `(HTTP 5xx)`, a named `(HTTP 429)`, or no named status at all.
/// Any other named status returns false, and so does gh asking for a login.
pub(crate) fn transient(err: &str) -> bool {
    // gh with no login refuses before any request, so no status is named.
    if err.contains("gh auth login") {
        return false;
    }
    let mut rest = err;
    let mut named = false;
    while let Some(i) = rest.find("(HTTP ") {
        let after = &rest[i + "(HTTP ".len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() == 3 && after[digits.len()..].starts_with(')') {
            named = true;
            if digits.starts_with('5') || digits == "429" {
                return true;
            }
        }
        rest = after;
    }
    // No named status anywhere: transport failure (DNS, reset, timeout),
    // not a refusal.
    !named
}

/// One read, retried while GitHub itself is failing. `attempt` produces
/// the read or its error; `is_transient` says whether an error is GitHub
/// failing (retry) or GitHub refusing (give up now). `sleep` waits
/// between attempts, starting at `backoff_s` and doubling; callers inject
/// it so tests record waits instead of taking them. The returned error is
/// the last attempt's, verbatim.
pub(crate) fn retried_read<T, E>(
    attempts: u32,
    backoff_s: u64,
    sleep: &mut dyn FnMut(u64),
    mut attempt: impl FnMut() -> Result<T, E>,
    is_transient: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let rounds = attempts.max(1);
    let mut delay = backoff_s;
    let mut done = 0u32;
    loop {
        let last = done + 1 >= rounds;
        match attempt() {
            body @ Ok(_) => return body,
            Err(err) if !is_transient(&err) => return Err(err),
            Err(err) => {
                done += 1;
                if last {
                    return Err(err);
                }
                sleep(delay);
                delay = delay.saturating_mul(2);
            }
        }
    }
}

#[cfg(test)]
#[path = "gh_retry_tests.rs"]
mod tests;
