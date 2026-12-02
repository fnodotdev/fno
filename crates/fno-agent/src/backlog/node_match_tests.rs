use super::*;

fn rows() -> Vec<Value> {
    vec![
        json!({"id": "x-aaaa", "title": "Port the graph core", "status": "ready"}),
        json!({"id": "x-bbbb", "title": "Port the graph store", "status": "done"}),
        json!({"id": "x-cccc", "title": "Fix login", "status": "ready"}),
        json!({"id": "x-dddd", "title": "Fix logout", "status": "ready"}),
    ]
}

#[test]
fn an_exact_id_wins_and_a_title_prefers_the_open_row() {
    let exact = resolve_id(Some("x-cccc"), &rows(), None);
    assert_eq!(exact.kind, MatchKind::Exact);
    let open = resolve_id(Some("port graph"), &rows(), None);
    assert_eq!(open.kind, MatchKind::Fuzzy);
    assert_eq!(open.id.as_deref(), Some("x-aaaa"));
}

#[test]
fn two_equal_matches_are_ambiguous_and_a_flag_never_matches() {
    assert_eq!(
        resolve_id(Some("fix"), &rows(), None).kind,
        MatchKind::Ambiguous
    );
    assert_eq!(
        resolve_id(Some("--list"), &rows(), None).kind,
        MatchKind::None
    );
}
