use super::*;
// The SAME probe fixtures the parent's tests read: these assertions moved
// here to sit beside the functions they test, and a second copy of the
// fixture is how two case tables start disagreeing.
use crate::daemon::tests::{probe, probe_with_verdict};
use crate::truth_probe::AgeClock::{self, Awake};
use crate::truth_probe::BatchOutcome::{self, Measured};
use serde_json::json;

/// The verdict OUTRANKS the transcript state, which is the whole point of
/// putting it on the wire: a session whose process died forty minutes ago
/// still reads `working` from its transcript, and mapping that state is how
/// `list` reported a dead worker live. Same input state, opposite render.
#[test]
fn the_reachability_verdict_outranks_the_transcript_state() {
    assert_eq!(
        rendered_status_from_truth(probe_with_verdict("working", "unreachable").as_ref(), Awake),
        "orphaned",
        "a falsified row must not render writing merely because its transcript is recent"
    );
    // A verdict that did not resolve falls through to the ACTIVITY read:
    // a 12s-old transcript is writing whatever the state word says.
    assert_eq!(
        rendered_status_from_truth(probe_with_verdict("stalled", "unknown").as_ref(), Awake),
        "writing"
    );
    assert_eq!(
        rendered_status_from_truth(probe("stalled").as_ref(), Awake),
        "unknown",
        "a probe that answered nothing reads unknown, never orphaned "
    );
}

/// A verdict-carrying probe with an explicit `observed_model`, for the
/// progress-axis tests below (`probe_with_verdict` above always carries
/// `Value::Null`, which is `no-transcript` and can never refuse).
fn probe_observed(
    state: &str,
    reachability: &str,
    observed_model: Value,
) -> Option<crate::truth_probe::TruthProbe> {
    Some(crate::truth_probe::TruthProbe {
        state: state.into(),
        reachability: Some(reachability.into()),
        basis: Some("transcript".into()),
        last_activity_age_s: Some(12.0),
        last_activity_basis: None,
        last_event_at: None,
        last_message: None,
        observed_model,
        provider_refusal: None,
        harness_title: None,
    })
}

#[test]
fn progress_ac3_ac4_refusal_outranks_working_but_never_a_routed_worker() {
    let refused_model = json!({"kind": "observed", "model": "glm-5.2[1m]"});
    assert_eq!(
        progress_from_truth(
            probe_observed("working", "reachable", refused_model.clone()).as_ref(),
            Awake,
            Measured,
            "claude",
            None
        ),
        ("refused", "model-refused"),
        "the refusal must outrank the active working truth state"
    );
    assert_eq!(
        progress_from_truth(
            probe_observed("working", "reachable", refused_model).as_ref(),
            Awake,
            Measured,
            "claude",
            Some("/x/route-settings/ab12.json")
        ),
        ("advancing", "transcript-turn"),
        "a deliberately routed worker must never be condemned"
    );
}

/// The positive control, since the live fleet-wide timeout does not
/// reproduce on demand: the SAME missing-handle input, worded by the batch
/// outcome. `unmeasured` says the instrument did not run; `no-evidence`
/// stays the verdict a clean batch that resolved nothing earns. Assert the
/// word, never the absence of the other one.
#[test]
fn a_missing_handle_splits_by_the_batch_outcome() {
    assert_eq!(
        progress_from_truth(None, Awake, BatchOutcome::NotMeasured, "claude", None),
        ("unknown", "unmeasured"),
        "the instrument did not run: never publish that as the no-evidence verdict"
    );
    assert_eq!(
        progress_from_truth(None, Awake, BatchOutcome::Measured, "claude", None),
        ("unknown", "no-evidence"),
        "a clean batch that resolved nothing keeps its verdict"
    );
    // A probe that ANSWERED is measured whatever the page-level outcome:
    // the batch timing out must not re-word the handles it did reach.
    assert_eq!(
        progress_from_truth(
            probe_with_verdict("working", "reachable").as_ref(),
            Awake,
            BatchOutcome::NotMeasured,
            "claude",
            None
        ),
        ("advancing", "transcript-turn")
    );
}

/// After a reboot the awake age idles from boot while the stamp keeps the
/// whole silence. The roster word and order read the stamp; the word the
/// zombie reaper judges by stays on the awake clock, so a reboot reaps
/// nothing the clamp protects.
#[test]
fn a_pre_boot_session_reads_its_real_silence_but_reaps_on_the_awake_clock() {
    let now_s = crate::session_truth::parse_stamp("2026-12-27T01:53:00Z").unwrap();
    let mut pre_boot = probe_with_verdict("stalled", "unknown").unwrap();
    pre_boot.last_activity_age_s = Some(300.0);
    pre_boot.last_event_at = Some("2026-12-14T22:00:00Z".into());
    assert_eq!(
        rendered_status_from_truth(Some(&pre_boot), AgeClock::Real { now_s }),
        "quiet"
    );
    assert_eq!(
        rendered_status_from_truth(Some(&pre_boot), Awake),
        "writing",
        "the reaper's word stays on the awake clock"
    );
    let row = |name: &str, stamp: &str| json!({"name": name, "basis": "transcript", "last_activity_age_s": 13_904.0, "last_event_at": stamp});
    let twelve_days = row("b-twelve-days", "2026-12-14T22:00:00Z");
    let a_day_and_a_half = row("a-day-and-a-half", "2026-12-25T13:00:00Z");
    assert!(
        attention_sort_key(&twelve_days, now_s) < attention_sort_key(&a_day_and_a_half, now_s),
        "the longer real silence ranks first, though both read the same awake age"
    );
}
