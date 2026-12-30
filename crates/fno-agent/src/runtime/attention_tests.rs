use super::*;
use serde_json::json;

fn row(qid: &str, question: &str, extra: Value) -> String {
    let mut v = json!({
        "ts": "2026-09-18T12:00:00Z",
        "type": "operator_question",
        "source": "test",
        "data": {
            "question_id": qid,
            "question": question,
            "session_id": "s1",
            "cwd": "/repo/fno"
        }
    });
    if let (Some(base), Some(extra_obj)) = (
        v.get_mut("data").and_then(Value::as_object_mut),
        extra.as_object(),
    ) {
        for (k, val) in extra_obj {
            base.insert(k.clone(), val.clone());
        }
    }
    v.to_string()
}

#[test]
fn a_note_restating_an_open_ask_folds_into_it() {
    let ask = row(
        "q-ask",
        "Rule on the law",
        json!({"subject": "law-x", "node": "x-aaaa"}),
    );
    let note = |slug: &str, subject: &str| {
        (
            slug.to_string(),
            format!(
                "---\nstatus: open\nnode: x-aaaa\nsubject: {subject}\n---\n# Rule on the law\n"
            ),
        )
    };
    let notes = [note("same", "law-x"), note("other", "law-y")];
    let items = project(&format!("{ask}\n"), &notes, "", 0);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert!(ids.contains(&"q-ask"), "ids: {ids:?}");
    assert!(!ids.contains(&"note-same"), "ids: {ids:?}");
    assert!(ids.contains(&"note-other"), "ids: {ids:?}");
}

#[test]
fn a_worktree_asker_routes_to_its_repo_and_asked_ids_names_each_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("footnote");
    let gitdir = main.join(".git/worktrees/x-aaaa");
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    let wt = tmp.path().join("worktrees/footnote/x-aaaa");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    let gone = tmp.path().join("worktrees/footnote/x-gone");
    let journals = format!(
        "{}\n{}\n",
        row(
            "q-wt",
            "ship?",
            json!({"ask": "a", "cwd": wt.to_str().unwrap()})
        ),
        row(
            "q-gone",
            "ship?",
            json!({"ask": "a", "cwd": gone.to_str().unwrap()})
        ),
    );
    let items = project(&journals, &[], "", 0);
    let of = |id: &str| items.iter().find(|i| i.id == id).unwrap().project.clone();
    assert_eq!(of("q-wt"), "footnote", "a linked worktree names its repo");
    assert_eq!(of("q-gone"), "x-gone", "a removed cwd keeps its basename");
    let closed = r#"{"type":"operator_question_closed","data":{"question_id":"q-only-closed"}}"#;
    let asked = asked_ids(&[format!("{journals}{closed}\n")]);
    assert_eq!(asked, ["q-wt".to_string(), "q-gone".to_string()].into());
    // One store with no ask row while another holds asks: a partial
    // store loss proves nothing lost, so no id is named.
    assert!(asked_ids(&[journals.clone(), format!("{closed}\n")]).is_empty());
}

#[test]
fn the_asker_harness_joins_from_the_stamped_context() {
    // The intake stamps context.harness; the projection must carry it on
    // Asker, the field the reply ladder's resume rung and its transcript
    // confirm resolve the asker through.
    let journals = row(
        "q-h",
        "Which lane?",
        json!({
            "asker": "w1",
            "session_id": "11111111-2222-3333-4444-555555555555",
            "context": {"harness": "claude"}
        }),
    );
    let items = project(&format!("{journals}\n"), &[], "", 0);
    let item = items.iter().find(|i| i.id == "q-h").unwrap();
    let asker = item.asker.as_ref().expect("the asker joins");
    assert_eq!(
        asker.session_id.as_deref(),
        Some("11111111-2222-3333-4444-555555555555")
    );
    assert_eq!(asker.harness.as_deref(), Some("claude"));
}

#[test]
fn ac1_hp_open_question_projects_with_missing_fields_named() {
    let journals = format!(
        "{}\n{}\n",
        row("q-closed", "already answered", json!({"ask": "do x"})),
        row(
            "q-open",
            "Rule on the law",
            json!({"ask": "pick one", "options": ["yes", "no"], "blocks": ["x-aaaa"]})
        ),
    );
    let closed = json!({
        "ts": "2026-09-18T13:00:00Z",
        "type": "operator_question_closed",
        "source": "test",
        "data": {"question_id": "q-closed"}
    })
    .to_string();
    let raw = format!("{journals}{closed}\n");
    let items = project(&raw, &[], "", 0);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.id, "q-open");
    assert_eq!(item.kind, "question");
    assert_eq!(item.priority, "high");
    assert_eq!(item.state, "open");
    assert!(!item.ready);
    let missing = item.missing.join(",");
    assert!(missing.contains("asker"), "missing: {missing}");
    assert!(missing.contains("blocked_because"), "missing: {missing}");
    assert!(missing.contains("unknowns"), "missing: {missing}");
    assert!(missing.contains("options_rationale"), "missing: {missing}");
    assert!(missing.contains("recommendation"), "missing: {missing}");
    assert!(missing.contains("reversible"), "missing: {missing}");
    assert!(missing.contains("meanwhile"), "missing: {missing}");
    assert!(!missing.contains("tried"), "a pre-ladder row: {missing}");

    // A climbed ladder row carries its provenance and needs the card
    // fields the ladder adds.
    let climbed = row(
        "q-ladder",
        "Rule on the law",
        json!({"options": ["yes", "no"], "rung": {"level": "user"},
                "origin": {"name": "t-worker", "harness": "claude"},
                "via": [{"holder_name": "tomas", "evidence": "read PR 12"}]}),
    );
    let items = project(&format!("{climbed}\n"), &[], "", 0);
    let item = &items[0];
    assert_eq!(item.origin.as_ref().unwrap()["name"], json!("t-worker"));
    assert_eq!(item.via[0]["holder_name"], json!("tomas"));
    let missing = item.missing.join(",");
    for field in ["tried", "on_silence", "deadline", "class"] {
        assert!(missing.contains(field), "missing: {missing}");
    }
}

#[test]
fn an_answer_row_flips_the_item_state_to_answered() {
    let journals = format!(
        "{}\n{}\n",
        row(
            "q-ans",
            "Which lane?",
            json!({"ask": "pick one", "options": ["a", "b"]})
        ),
        r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-ans","sink":"mux","option":2,"answered_at":"2026-09-26T05:00:00Z","authority":"sink","attested_by":"mux","superseded":false}}"#
    );
    let items = project(&journals, &[], "", 0);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, "answered");
    // A superseded row changes nothing.
    let journals2 = format!(
        "{}\n{}\n",
        row(
            "q-ans2",
            "Which lane?",
            json!({"ask": "pick one", "options": ["a", "b"]})
        ),
        r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-ans2","sink":"mux","option":1,"superseded":true}}"#
    );
    let items2 = project(&journals2, &[], "", 0);
    assert_eq!(items2[0].state, "open", "a superseded row never answers");
    // The answered panel keeps notes beside the option text.
    let journals3 = format!(
        "{}\n{}\n",
        row(
            "q-ans3",
            "Which lane?",
            json!({"ask": "pick one", "options": ["a", "b"]})
        ),
        r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-ans3","sink":"mux","option":1,"words":"check legal","answered_at":"2026-09-26T05:00:00Z","authority":"sink","attested_by":"mux","superseded":false}}"#
    );
    let now = at("2026-09-26T05:00:00Z") as u64 + 60;
    let panel = answered(&journals3, now);
    assert_eq!(panel.len(), 1);
    assert_eq!(
        panel.first().expect("one answered row").answer,
        "a - notes: check legal"
    );
}

// The user_answered fold: a plain or attested answer counts as the
// user's own; a superseded row and a delegate's answer never do. The
// sink close for a set member posts nothing.
#[test]
fn the_user_answered_fold_reads_own_answers_only() {
    let own = r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-own","sink":"mux","option":1,"superseded":false}}"#;
    let sup = r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-sup","sink":"mux","option":1,"superseded":true}}"#;
    let del = r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"item_id":"q-del","sink":"mux","option":1,"superseded":false,"delegate":true}}"#;
    let missing = r#"{"ts":"2026-09-26T05:00:00Z","type":"attention_answer","source":"daemon","data":{"sink":"mux","option":1}}"#;
    let got = user_answered(&format!("{own}\n{sup}\n{del}\n{missing}"));
    assert!(got.contains("q-own"));
    assert!(!got.contains("q-sup"), "a superseded row never answers");
    assert!(
        !got.contains("q-del"),
        "a delegate answer is not the user's"
    );
}
fn at(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .unwrap()
        .timestamp()
}

#[test]
fn a_snooze_holds_a_question_past_its_deadline_and_a_bad_one_hides_nothing() {
    let held = quiet_from(
        "2026-11-13T09:00:00Z",
        Some("2026-11-19T09:00:00Z"),
        Some("2026-11-20T00:00:00Z"),
        at("2026-11-19T12:00:00Z"),
    );
    assert_eq!(held, Quiet::Snoozed("2026-11-20T00:00:00Z".into()));
    // The snooze moved the silence default: just past the deadline but
    // inside the snooze is still quiet; after the snooze it is due.
    let after = quiet_from(
        "2026-11-13T09:00:00Z",
        Some("2026-11-19T09:00:00Z"),
        Some("2026-11-20T00:00:00Z"),
        at("2026-11-20T01:00:00Z"),
    );
    assert_eq!(after, Quiet::Due { epoch: 0 });
    // No deadline, asked 30h ago, no snooze: the 24h default passed.
    let default_due = quiet_from(
        "2026-11-12T00:00:00Z",
        None,
        None,
        at("2026-11-13T06:00:00Z"),
    );
    assert_eq!(default_due, Quiet::Due { epoch: 0 });
    let bad = quiet_from(
        "2026-11-12T00:00:00Z",
        None,
        Some("next tuesday"),
        at("2026-11-13T06:00:00Z"),
    );
    assert_eq!(
        bad,
        Quiet::Due { epoch: 0 },
        "a malformed until never hides"
    );
    let window = quiet_from(
        "2026-11-12T00:00:00Z",
        Some("2026-11-13T00:00:00Z"),
        None,
        at("2026-11-15T12:00:00Z"),
    );
    assert_eq!(window, Quiet::Due { epoch: 2 });
    assert_eq!(
        quiet_from("2026-11-13T00:00:00Z", None, Some("reply"), 0),
        Quiet::Snoozed("reply".into())
    );
}

#[test]
fn the_fold_reads_the_last_snooze_row_per_question() {
    let ask = row(
        "q-sn1",
        "Sign?",
        json!({"ask": "pick", "options": ["a", "b"]}),
    );
    let s1 = r#"{"ts":"2026-11-13T10:00:00Z","type":"operator_question_snoozed","source":"target","data":{"question_id":"q-sn1","until":"reply"}}"#;
    let s2 = r#"{"ts":"2026-11-13T11:00:00Z","type":"operator_question_snoozed","source":"target","data":{"question_id":"q-sn1","until":"2026-11-20T09:00:00Z"}}"#;
    let items = project(&format!("{ask}\n{s1}\n{s2}"), &[], "", 0);
    assert_eq!(
        items.first().and_then(|i| i.snoozed_until.as_deref()),
        Some("2026-11-20T09:00:00Z")
    );
}

#[test]
fn a_peer_copy_names_the_asking_host_and_a_local_ask_names_none() {
    let peer = row(
        "q-peer@otherbox",
        "Ship?",
        json!({"origin_machine": "otherbox-id", "host": "otherbox"}),
    );
    let unnamed = row(
        "q-bare@x",
        "Ship?",
        json!({"origin_machine": "otherbox-id"}),
    );
    let own = row(
        "q-own",
        "Ship?",
        json!({"origin_machine": crate::claims::machine_id(), "host": "here"}),
    );
    let local = row("q-local", "Ship?", json!({}));
    let items = project(&format!("{peer}\n{unnamed}\n{own}\n{local}\n"), &[], "", 0);
    let host = |id: &str| items.iter().find(|i| i.id == id).unwrap().host.clone();
    assert_eq!(host("q-peer@otherbox").as_deref(), Some("otherbox"));
    assert_eq!(host("q-bare@x").as_deref(), Some("another machine"));
    assert_eq!(host("q-own"), None);
    assert_eq!(host("q-local"), None);
}
