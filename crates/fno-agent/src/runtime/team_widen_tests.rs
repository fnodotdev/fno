use super::*;
use serde_json::json;

const S: &str = "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa";

fn payload(requested: &str, held: &str, members: Value) -> Value {
    json!({
        "kind": "role-widen",
        "requested": requested,
        "target": "lead-a",
        "caller": {"name": "lead-a", "status": "idle", "role_scope": held,
                   "harness_session_id": S, "cc_session_id": null},
        "members": members,
    })
}

fn row(id: &str, source: &str) -> Value {
    json!({"id": id, "type": "epic", "source_session_id": source})
}

#[test]
fn join_rows() {
    // AC1-HP: held e-1, requesting e-1,e-2, e-2 created by this
    // session's id: widen true, added [e-2], hint null.
    let out = resolve(&payload(
        "e-1,e-2",
        "e-1",
        json!([row("e-1", "human"), row("e-2", S)]),
    ))
    .unwrap();
    assert_eq!(out["widen"], true);
    assert_eq!(out["added"], json!(["e-2"]));
    assert!(out["hint"].is_null());
    // The same id in cc_session_id answers the same.
    let mut p = payload(
        "e-1,e-2",
        "e-1",
        json!([row("e-1", "human"), row("e-2", S)]),
    );
    p["caller"]["harness_session_id"] = json!(null);
    p["caller"]["cc_session_id"] = json!(S);
    let out = resolve(&p).unwrap();
    assert_eq!(out["widen"], true);

    // AC2-ERR, first half: the row names another session.
    let out = resolve(&payload(
        "e-1,e-2",
        "e-1",
        json!([
            row("e-1", "human"),
            row("e-2", "bbbbbbbb-2222-4bbb-8bbb-bbbbbbbbbbbb")
        ]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    assert!(out["hint"].is_null());

    // AC2-ERR, second half: e-2 created here, e-3 created elsewhere.
    let out = resolve(&payload(
        "e-1,e-2,e-3",
        "e-1",
        json!([
            row("e-1", "human"),
            row("e-2", S),
            row("e-3", "bbbbbbbb-2222-4bbb-8bbb-bbbbbbbbbbbb")
        ]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    let hint = out["hint"].as_str().unwrap();
    assert!(hint.contains("e-3"), "{hint}");
    assert!(hint.contains("was not created by this session"), "{hint}");

    // AC3-EDGE: a feature row, and a missing row.
    let out = resolve(&payload(
        "e-1,f-9",
        "e-1",
        json!([row("e-1", "human"),
                   {"id": "f-9", "type": "feature", "source_session_id": S}]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    assert!(out["hint"].as_str().unwrap().contains("f-9 is not an epic"),);
    let out = resolve(&payload(
        "e-1,g-7",
        "e-1",
        json!([row("e-1", "human"), Value::Null]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    assert!(out["hint"].as_str().unwrap().contains("g-7 is not an epic"));

    // AC3-EDGE: every session field blank on both sides.
    let mut p = payload(
        "e-1,e-2",
        "e-1",
        json!([row("e-1", "human"), row("e-2", "")]),
    );
    p["caller"]["harness_session_id"] = json!("");
    let out = resolve(&p).unwrap();
    assert_eq!(out["widen"], false);
}

#[test]
fn drop_rows() {
    // AC3-EDGE: e-1 held, request names only e-2.
    let out = resolve(&payload("e-2", "e-1", json!([row("e-2", S)]))).unwrap();
    assert_eq!(out["widen"], false);
    let hint = out["hint"].as_str().unwrap();
    assert!(hint.contains("name every epic it holds"), "{hint}");
    assert!(hint.contains("--scope e-1"), "{hint}");
    assert!(hint.contains("--scope e-2"), "{hint}");

    // AC1-HP (drop): held e-1,e-2 with e-2 done, requesting e-1:
    // widen true, added [], dropped [e-2], grantor echoes the
    // recorded one instead of self-declaring.
    let out = resolve(&grantor_payload(
        "e-1",
        "e-1,e-2",
        json!([
            {"id": "e-1", "type": "epic", "status": "ready"},
            {"id": "e-2", "type": "epic", "status": "done"},
        ]),
        "human",
    ))
    .unwrap();
    assert_eq!(out["widen"], true);
    assert_eq!(out["added"], json!([]));
    assert_eq!(out["dropped"], json!(["e-2"]));
    assert_eq!(out["grantor"], "human");

    // AC1-HP (drop + add): e-2 superseded drops, e-3 self-created adds.
    let out = resolve(&payload(
        "e-1,e-3",
        "e-1,e-2",
        json!([
            {"id": "e-1", "type": "epic", "status": "ready"},
            {"id": "e-2", "type": "epic", "status": "superseded"},
            row("e-3", S),
        ]),
    ))
    .unwrap();
    assert_eq!(out["widen"], true);
    assert_eq!(out["added"], json!(["e-3"]));
    assert_eq!(out["dropped"], json!(["e-2"]));

    // AC2-ERR (drop): e-2 still live; the hint names it and prints
    // the full command (held minus closed members plus the adds).
    let out = resolve(&payload(
        "e-1",
        "e-1,e-2",
        json!([
            {"id": "e-1", "type": "epic", "status": "ready"},
            {"id": "e-2", "type": "epic", "status": "ready"},
        ]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    let hint = out["hint"].as_str().unwrap();
    assert!(hint.contains("e-2"), "{hint}");
    assert!(hint.contains("done or superseded"), "{hint}");
    assert!(hint.contains("--scope e-1 --scope e-2"), "{hint}");

    // AC2-ERR (drop): no graph row, no terminal proof; same refusal.
    let out = resolve(&payload(
        "e-1",
        "e-1,e-2",
        json!([{"id": "e-1", "type": "epic", "status": "ready"}]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    let hint = out["hint"].as_str().unwrap();
    assert!(hint.contains("e-2"), "{hint}");

    // AC2-ERR: requested == held adds and drops nothing; the moved
    // team.py text names the self-grantor claim it prevents.
    let out = resolve(&payload(
        "e-1",
        "e-1",
        json!([{"id": "e-1", "type": "epic", "status": "ready"}]),
    ))
    .unwrap();
    assert_eq!(out["widen"], false);
    let hint = out["hint"].as_str().unwrap();
    assert!(hint.contains("never self-declared"), "{hint}");

    // AC6-EDGE: the widen answer belongs to this session's own row.
    // Even a droppable done epic is refused hintless when the resolved
    // target is another row - the ordinary grant keeps its answer.
    let mut p = grantor_payload(
        "e-1",
        "e-1,e-2",
        json!([
            {"id": "e-1", "type": "epic", "status": "ready"},
            {"id": "e-2", "type": "epic", "status": "done"},
        ]),
        "human",
    );
    p["target"] = json!("lead-c");
    let out = resolve(&p).unwrap();
    assert_eq!(out["widen"], false);
    assert!(out["hint"].is_null());

    // AC3-EDGE: role_grantor unset on the row; the echo is the name.
    let out = resolve(&payload(
        "e-1",
        "e-1,e-2",
        json!([
            {"id": "e-1", "type": "epic", "status": "ready"},
            {"id": "e-2", "type": "epic", "status": "done"},
        ]),
    ))
    .unwrap();
    assert_eq!(out["widen"], true);
    assert_eq!(out["grantor"], "lead-a");
}

fn grantor_payload(requested: &str, held: &str, members: Value, grantor: &str) -> Value {
    let mut p = payload(requested, held, members);
    p["caller"]["role_grantor"] = json!(grantor);
    p
}
