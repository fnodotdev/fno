//! Where an unflagged spawn seats when the caller works inside a mux pane:
//! the pane-origin default. The client is the only process in the spawn
//! chain that still holds the spawning session's env, so the caller's pane
//! is resolved here, and the anchor rides the request as a number string
//! the daemon's mux child never has to resolve from FNO_PANE.

use serde_json::{Map, Value};

/// Lane and geometry keys whose presence means the caller already chose a
/// seat; the default never overrides an explicit choice.
const PANE_ORIGIN_GUARD_KEYS: [&str; 10] = [
    "split",
    "at",
    "tab",
    "tab_id",
    "from",
    "pane",
    "portal",
    "portal_new",
    "squad",
    "bounded_placement",
];

/// The caller's own pane id from FNO_PANE (trimmed, `%N` stripped), or None
/// when the caller has no pane of its own.
pub fn caller_pane_id() -> Option<u64> {
    std::env::var("FNO_PANE")
        .ok()
        .and_then(|s| s.trim().trim_start_matches('%').parse::<u64>().ok())
}

/// A spawn typed inside a mux pane with no lane and no geometry seats the
/// worker as a split beside the caller: substrate `pane`, `--split right`,
/// and a numeric `--at` anchor on the caller's pane. The server splits
/// beside the anchor and falls back to a new tab at min size, never a dead
/// end. Paneless callers (threads, scripts, CI) and every explicit lane or
/// geometry flag keep today's behavior; dispatch composes explicit
/// substrate daemon-side and never reaches this arm.
pub fn apply_pane_origin_default(
    params: &mut Map<String, Value>,
    lane_unflagged: bool,
    pty_capable: bool,
    caller_pane: Option<u64>,
) {
    if !lane_unflagged
        || !pty_capable
        || params.contains_key("once")
        || PANE_ORIGIN_GUARD_KEYS
            .iter()
            .any(|k| params.contains_key(*k))
    {
        return;
    }
    let Some(pane) = caller_pane else {
        return;
    };
    params.insert("substrate".into(), Value::String("pane".into()));
    params.insert("split".into(), Value::String("right".into()));
    params.insert("at".into(), Value::String(pane.to_string()));
}

#[cfg(test)]
mod pane_origin_default_tests {
    use super::*;

    /// The admit arm: an unflagged spawn from a pane flips to the pane lane
    /// with an explicit right split anchored on the caller's own pane.
    #[test]
    fn a_pane_origin_unflagged_spawn_flips_to_split_beside_caller() {
        let mut params = Map::new();
        apply_pane_origin_default(&mut params, true, true, Some(7));
        let view = Value::Object(params.clone());
        assert_eq!(
            view.pointer("/substrate").and_then(Value::as_str),
            Some("pane")
        );
        assert_eq!(
            view.pointer("/split").and_then(Value::as_str),
            Some("right")
        );
        assert_eq!(view.pointer("/at").and_then(Value::as_str), Some("7"));
    }

    /// The withhold arm: a paneless caller keeps the settled thread lane;
    /// no geometry is injected.
    #[test]
    fn a_paneless_caller_keeps_the_settled_lane() {
        let mut params = Map::new();
        params.insert("substrate".into(), Value::String("thread".into()));
        apply_pane_origin_default(&mut params, true, true, None);
        let view = Value::Object(params.clone());
        assert_eq!(
            view.pointer("/substrate").and_then(Value::as_str),
            Some("thread")
        );
        assert!(!params.contains_key("at") && !params.contains_key("split"));
    }

    /// An explicit lane or any geometry flag overrides the default; the
    /// guard never edits a caller's choice. An unseatable provider keeps
    /// today's refusal shape: no flip.
    #[test]
    fn an_explicit_lane_or_geometry_beats_the_default() {
        let mut params = Map::new();
        params.insert("substrate".into(), Value::String("thread".into()));
        apply_pane_origin_default(&mut params, false, true, Some(7));
        let view = Value::Object(params.clone());
        assert_eq!(
            view.pointer("/substrate").and_then(Value::as_str),
            Some("thread")
        );
        assert!(!params.contains_key("at"));

        let mut params = Map::new();
        params.insert("split".into(), Value::String("left".into()));
        apply_pane_origin_default(&mut params, true, true, Some(7));
        let view = Value::Object(params.clone());
        assert_eq!(view.pointer("/split").and_then(Value::as_str), Some("left"));
        assert!(!params.contains_key("at"));
    }

    /// An unseatable provider keeps today's refusal shape: no flip.
    #[test]
    fn an_unseatable_provider_never_flips() {
        let mut params = Map::new();
        apply_pane_origin_default(&mut params, true, false, Some(7));
        assert!(!params.contains_key("substrate"));
    }
}
