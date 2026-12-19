use super::*;

use crate::operator_witness::SubmitIndex;

fn row(id: &str, authority: &str, decided_by: &str, ts: &str, body: &str) -> Value {
    serde_json::json!({
        "_event_type": "operator_decision",
        "decision_id": id,
        "authority_source": authority,
        "decided_by": decided_by,
        "ts": ts,
        "subject": "test ruling",
        "decision": body,
        "rationale": "",
    })
}

#[test]
fn intel_lens_rows_label_authority_classes() {
    let rows = vec![
        row(
            "d-aaaa1111",
            "operator",
            "8724ab44",
            "2026-10-14T20:49:49Z",
            "user said",
        ),
        row(
            "d-bbbb2222",
            "agent",
            "abcd1234",
            "2026-10-15T10:00:00Z",
            "echo",
        ),
        row(
            "d-eeee4444",
            "",
            "abcd1234",
            "2026-10-13T00:00:00Z",
            "empty lane",
        ),
    ];
    // An empty witness index: no session has a submit.
    let witness = SubmitIndex::empty();
    let succession = HashSet::new();
    let (out, unsourced, prose_only) = lens_rows(&rows, &witness, &succession, &[], None);
    assert_eq!(out.len(), 3);
    // lens_rows sorts newest first: the agent row (10-15) reads before
    // the operator row (10-14) and the empty-lane row (10-13) reads
    // last.
    assert_eq!(out[0].authority, "relayed");
    assert_eq!(out[1].authority, "unsourced");
    // An authority_source that names no lane reads unsourced: the lens
    // never invents an authority class.
    assert_eq!(out[2].authority, "unsourced");
    assert_eq!(unsourced, 2);
    assert_eq!(prose_only, 3);
    let law_rows = vec![
        row(
            "d-1a2b3c40",
            "operator",
            "8724ab44",
            "2026-08-25T00:00:00Z",
            "the law",
        ),
        row(
            "d-cccc3333",
            "agent",
            "abcd1234",
            "2026-10-15T10:00:00Z",
            "per d-1a2b3c40 we hold",
        ),
    ];
    let witness = SubmitIndex::empty();
    let succession = HashSet::new();
    let (out, _u, _p) = lens_rows(&law_rows, &witness, &succession, &[], None);
    // d-1a2b3c40: operator authority, no witness -> unsourced even in the law lane.
    assert_eq!(out[1].authority, "unsourced");
    // The citing row: agent lane, cites a law-lane id -> law_citation.
    assert_eq!(out[0].authority, "law_citation");
    // Succession outranks the citation: with the citing row's issuer in
    // the check-in journal set, the label reads succession_event.
    let mut succession_hit = HashSet::new();
    succession_hit.insert("abcd1234".to_string());
    let (out, _u, _p) = lens_rows(&law_rows, &witness, &succession_hit, &[], None);
    assert_eq!(out[0].authority, "succession_event");
    // Arms lens_rows cannot reach end to end: a witnessed operator turn
    // reads witnessed_operator, and chat_attested leans on the same
    // witness.
    assert_eq!(
        classify_authority("operator", true, false, false),
        Authority::WitnessedOperator
    );
    assert_eq!(
        classify_authority("chat_attested", true, false, false),
        Authority::WitnessedOperator
    );
}

#[test]
fn intel_lens_mail_graph_counts_unanswered_and_relays() {
    let mk = |id: &str, from: &str, to: &str, ts: &str, body: &str| crate::provenance::BusRow {
        id: id.to_string(),
        ts: ts.to_string(),
        from_session: Some(from.to_string()),
        to_session: Some(to.to_string()),
        body: body.to_string(),
        words: body.split_whitespace().count(),
    };
    let rows = vec![
        mk(
            "m1",
            "aaaaaaaa",
            "bbbbbbbb",
            "2026-10-15T10:00:00Z",
            "run d-20122c30",
        ),
        mk("m2", "bbbbbbbb", "aaaaaaaa", "2026-10-15T10:01:00Z", "done"),
        mk(
            "m3",
            "aaaaaaaa",
            "cccccccc",
            "2026-10-15T11:00:00Z",
            "per d-20122c30",
        ),
    ];
    let (hops, unanswered) = mail_hops(&rows);
    // Three directional pairs: the reply rides bbbb > aaaa as its own
    // hop, and both tails (bbbb > aaaa, aaaa > cccc) went unanswered.
    assert_eq!(hops.len(), 3);
    assert_eq!(unanswered, 2);
    let relay_hop = hops
        .iter()
        .find(|h| h.pair == "aaaaaaaa > cccccccc")
        .unwrap();
    assert!(relay_hop.unanswered);
    assert_eq!(relay_hop.relays, vec!["d-20122c30"]);
    let answered_hop = hops
        .iter()
        .find(|h| h.pair == "aaaaaaaa > bbbbbbbb")
        .unwrap();
    assert!(!answered_hop.unanswered);
    // m1's body cites the ruling, so the answered hop relays it too.
    assert_eq!(answered_hop.relays, vec!["d-20122c30"]);
}
