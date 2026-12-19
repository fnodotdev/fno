use super::*;

/// The admit arm: an unflagged spawn from a pane flips to the pane lane
/// with an explicit right split anchored on the caller's own pane.
#[test]
fn a_pane_origin_unflagged_spawn_flips_to_split_beside_caller() {
    let mut params = Map::new();
    apply_pane_origin_default(&mut params, true, true, || Some(7));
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
    apply_pane_origin_default(&mut params, true, true, || None);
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
    apply_pane_origin_default(&mut params, false, true, || Some(7));
    let view = Value::Object(params.clone());
    assert_eq!(
        view.pointer("/substrate").and_then(Value::as_str),
        Some("thread")
    );
    assert!(!params.contains_key("at"));

    let mut params = Map::new();
    params.insert("split".into(), Value::String("left".into()));
    apply_pane_origin_default(&mut params, true, true, || Some(7));
    let view = Value::Object(params.clone());
    assert_eq!(view.pointer("/split").and_then(Value::as_str), Some("left"));
    assert!(!params.contains_key("at"));
}

/// An unseatable provider keeps today's refusal shape: no flip.
#[test]
fn an_unseatable_provider_never_flips() {
    let mut params = Map::new();
    apply_pane_origin_default(&mut params, true, false, || Some(7));
    assert!(!params.contains_key("substrate"));
}
