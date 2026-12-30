use super::*;

/// One machine's rows of node `x-1`: the node fields, extras as `extras.<key>`.
fn node(fields: Value) -> Row {
    let mut all = Fields::new();
    for (name, value) in fields.as_object().unwrap() {
        all.insert(name.clone(), value.clone());
    }
    let columns = [
        "id",
        "created_at",
        "status",
        "title",
        "priority",
        "version",
        "touched_at",
        "updated_at",
        "completed_at",
        "completion_note",
        "deferred_at",
        "deferred_reason",
        "cost_usd",
    ];
    let shape = columns.map(|c| (c.to_string(), SqlValue::Null)).into();
    all.insert("id".into(), json!("x-1"));
    for column in columns {
        all.entry(column.into()).or_insert(Value::Null);
    }
    node_row(&all, &shape)
}

fn row(columns: Value) -> Row {
    let columns = columns.as_object().unwrap();
    columns
        .iter()
        .map(|(c, v)| (c.clone(), stored(v)))
        .collect()
}

fn holding(rows: &[(&str, Row)]) -> NodeRows {
    let mut out = NodeRows::new();
    for (table, row) in rows {
        out.entry(table.to_string()).or_default().push(row.clone());
    }
    out
}

fn wrote(table: &str, old: Option<&Row>, new: Option<&Row>) -> Change {
    let shape = new.or(old).unwrap();
    let values = |row: Option<&Row>| row.map_or_else(Vec::new, |r| r.values().cloned().collect());
    Change {
        op: match (old, new) {
            (None, _) => Op::Insert,
            (_, None) => Op::Delete,
            _ => Op::Update,
        },
        table: table.to_string(),
        columns: shape.keys().cloned().collect(),
        old: values(old),
        new: values(new),
        narrowed: false,
    }
}

/// Merge one write of the node row, `seen` to `ours`, onto `theirs`.
fn merge_node(seen: Value, ours: Value, theirs: Value) -> (Fields, Vec<Loss>) {
    let (seen, ours, theirs) = (node(seen), node(ours), node(theirs));
    let change = wrote("nodes", Some(&seen), Some(&ours));
    let local = holding(&[("nodes", ours)]);
    let merged = merge(&[change], &local, &holding(&[("nodes", theirs)])).unwrap();
    let rows = merged.rows.get("nodes").unwrap();
    (node_fields(rows.first().unwrap()), merged.losses)
}

#[test]
fn done_here_and_deferred_there_gives_one_of_the_two() {
    let (out, losses) = merge_node(
        json!({"status": "ready", "title": "t"}),
        json!({"status": "done", "title": "new", "completed_at": "T1", "completion_note": "n"}),
        json!({"status": "deferred", "title": "t", "deferred_at": "T2", "deferred_reason": "r"}),
    );
    assert_eq!(field(&out, "completed_at"), &Value::Null);
    assert_eq!(field(&out, "deferred_at"), "T2");
    assert_eq!(field(&out, "status"), "deferred");
    // The other field of the same write still lands.
    assert_eq!(field(&out, "title"), "new");
    let lost: Vec<&str> = losses.iter().map(|l| l.field.as_str()).collect();
    assert_eq!(lost, ["completed_at", "completion_note"]);
    assert!(losses.iter().all(|l| l.life));
}

#[test]
fn a_difference_only_in_worked_out_fields_is_not_sent_and_not_a_loss() {
    let theirs = json!({"status": "in_review", "version": 7, "extras.children": ["b"],
                        NOTE_STAMP: "T2"});
    let (out, losses) = merge_node(
        json!({"status": "idea", "version": 5}),
        json!({"status": "blocked", "version": 6, "extras.children": ["a"], NOTE_STAMP: "T1"}),
        theirs.clone(),
    );
    assert_eq!(out, node_fields(&node(theirs)));
    assert!(losses.is_empty(), "{losses:?}");
}

#[test]
fn words_merge_as_a_set_and_costs_add_up() {
    let tags = "extras.tags";
    let (out, losses) = merge_node(
        json!({tags: ["a", "b"], "cost_usd": 1.0, "version": 3}),
        json!({tags: ["a", "c"], "cost_usd": 3.0, "version": 4}),
        json!({tags: ["a", "b", "d"], "cost_usd": 1.5, "version": 9}),
    );
    assert_eq!(field(&out, tags), &json!(["a", "d", "c"]));
    assert_eq!(field(&out, "cost_usd"), &json!(3.5));
    assert_eq!(field(&out, "version"), &json!(10));
    assert!(losses.is_empty(), "{losses:?}");
}

fn hold(reason: &str, review_on: &str, set_by: &str, exempt: Value) -> Value {
    json!({"reason": reason, "release_when": format!("{reason} ends"),
           "review_on": review_on, "set_by": set_by, "exempt": exempt})
}

#[test]
fn a_hold_goes_away_only_by_a_side_that_saw_it() {
    let old = hold("Old.", "2027-01-01", "lead", json!([]));
    let (a, b) = (
        hold("A.", "2027-02-01", "lead a", json!(["x-2", "x-3"])),
        hold("B.", "2027-01-05", "lead b", json!(["x-3", "x-4"])),
    );
    let merged = |seen: &Value, ours: &Value, theirs: &Value| {
        let with = |h: &Value| json!({"title": "t", HOLD: h});
        let (out, losses) = merge_node(with(seen), with(ours), with(theirs));
        let text = super::super::rebase::lost_text("x-1", &losses, Some("m-2"));
        (field(&out, HOLD).clone(), losses.len(), text)
    };
    let told = |(hold, count, text): (Value, usize, String), words: &str| {
        assert!(text.contains(words), "{words} is missing: {text}");
        assert_eq!(text.contains("bind together"), words == "bind together");
        (hold, count)
    };
    let quiet = |(hold, count, _): (Value, usize, String)| (hold, count);
    let none = Value::Null;
    // One side acts and the other leaves it alone.
    assert_eq!(quiet(merged(&none, &a, &none)), (a.clone(), 0));
    assert_eq!(quiet(merged(&none, &none, &a)), (a.clone(), 0));
    assert_eq!(quiet(merged(&old, &none, &old)), (none.clone(), 0));
    // One side clears the old hold, the other replaces it: the new one binds.
    let theirs = told(merged(&old, &none, &b), "The hold of machine m-2 stays");
    assert_eq!(theirs, (b.clone(), 1));
    let ours = told(merged(&old, &a, &none), "Your hold stands alone");
    assert_eq!(ours, (a.clone(), 1));
    // A hold that cannot join is not kept, and the mail repeats its condition.
    let mut broken = a.clone();
    broken.as_object_mut().unwrap().remove("review_on");
    let kept = told(
        merged(&none, &broken, &b),
        "not kept: `A. Release when: A. ends`",
    );
    assert_eq!(kept, (b.clone(), 1));
    // Three other losses do not cut the condition of the hold.
    let mut four = vec![loss("title", &json!("mine"), &json!("peer")); 3];
    four.push(Loss {
        ours: hold_text(&broken),
        ..loss(HOLD, &broken, &b)
    });
    let text = super::super::rebase::lost_text("x-1", &four, None);
    assert!(text.contains("Release when: A. ends"), "{text}");
    // Two different holds bind together.
    let both = told(merged(&none, &b, &a), "bind together");
    let expected = json!({
        "reason": "A, and B.", "release_when": "A. ends, and B. ends",
        "review_on": "2027-01-05", "set_by": "lead a, and lead b", "exempt": ["x-3"],
    });
    assert_eq!(both, (expected, 1));
    // The user's hold stays the user's to lift.
    let user = hold("U.", "2027-03-01", "user", json!([]));
    let (both, ..) = merged(&none, &a, &user);
    assert_eq!(both.pointer("/set_by"), Some(&json!("user")));
}

#[test]
fn list_rows_append_after_the_peers_and_leave_only_when_untouched() {
    let note = |seq: i64, id: &str, body: &str| {
        let extras = json!({"comment_id": id}).to_string();
        row(
            json!({"node_id": "x-1", "seq": seq, "created_at": "T", "body": body, "extras": extras}),
        )
    };
    let base = node(json!({"title": "t"}));
    let (one, two, gone) = (
        note(0, "c-1", "one"),
        note(1, "c-2", "two"),
        note(2, "c-3", "x"),
    );
    let mine = note(3, "c-4", "mine");
    // This machine took out c-2 and c-3 and added its own; the list moved up.
    let moved = note(1, "c-4", "mine");
    let changes = [
        wrote("comments", None, Some(&mine)),
        wrote("comments", Some(&two), Some(&moved)),
        wrote("comments", Some(&gone), None),
        wrote("comments", Some(&mine), None),
    ];
    let local = holding(&[
        ("nodes", base.clone()),
        ("comments", one.clone()),
        ("comments", moved),
    ]);
    // The peer edited c-3 and added a note at the same position.
    let theirs = holding(&[
        ("nodes", base),
        ("comments", one),
        ("comments", two),
        ("comments", note(2, "c-3", "edited")),
        ("comments", note(3, "c-9", "peer")),
    ]);
    let merged = merge(&changes, &local, &theirs).unwrap();
    let bodies: Vec<_> = rows_of(&merged.rows, "comments")
        .iter()
        .map(|r| {
            (
                cell(r, "seq").unwrap().integer().unwrap(),
                cell(r, "body").unwrap().text().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        bodies,
        [(0, "one"), (2, "edited"), (3, "peer"), (4, "mine")]
    );
    assert_eq!(merged.losses.len(), 1, "{:?}", merged.losses);
}

#[test]
fn a_finding_stays_open_unless_the_side_that_resolved_it_saw_it_as_it_is() {
    let finding = |body: &str, resolved: Value| {
        row(
            json!({"finding_id": "f-1", "node_id": "x-1", "body": body, "created_at": "T",
                   "resolved_at": resolved, "resolved_by_session_id": null}),
        )
    };
    let base = node(json!({"title": "t"}));
    let resolved = |peer: Row| {
        let (open, closed) = (finding("b", Value::Null), finding("b", json!("T1")));
        let change = wrote("findings", Some(&open), Some(&closed));
        let local = holding(&[("nodes", base.clone()), ("findings", closed)]);
        let theirs = holding(&[("nodes", base.clone()), ("findings", peer)]);
        let merged = merge(&[change], &local, &theirs).unwrap();
        let at = rows_of(&merged.rows, "findings")
            .first()
            .and_then(|row| cell(row, "resolved_at").cloned())
            .unwrap();
        (at, merged.losses.iter().any(|l| l.hold))
    };
    let at = SqlValue::Text("T1".into());
    assert_eq!(resolved(finding("b", Value::Null)), (at, false));
    assert_eq!(
        resolved(finding("worse", Value::Null)),
        (SqlValue::Null, true)
    );
}
