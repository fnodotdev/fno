use super::*;
use serde_json::json;

#[test]
fn the_shipped_defaults_parse_and_validate() {
    let rules = crate::rules::parse_table(SHIPPED).expect("the shipped table validates");
    assert!(!rules.is_empty());
    assert!(rules.iter().all(|r| r.problems().is_empty()));
}

#[test]
fn an_unreadable_store_is_err_naming_the_paths() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let prev = std::env::var_os("FNO_HOME");
    let prev_state = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_HOME", td.path().join("fno-home"));
    std::env::set_var("FNO_STATE_DIR", td.path().join("fno-home"));
    let Err(err) = rule_set(Path::new("/")) else {
        panic!("no store at all must be Err");
    };
    assert!(err.contains("no decision store"), "{err}");
    match prev {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
    match prev_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
}

fn envelope(ts: &str, data: Value) -> String {
    json!({"ts": ts, "type": "operator_decision", "source": "backlog", "data": data}).to_string()
}

#[test]
fn door_helpers_map_a_ruling_to_a_refusal_and_printed_lines() {
    let fire = |action: &str| crate::rules::Fire {
        rule: "r-hold".into(),
        law: None,
        action: action.into(),
        class: String::new(),
        deliver: "context".into(),
        tier: 0,
        text: "the freeze is on".into(),
        why: String::new(),
        instead: "lift the freeze".into(),
    };
    let decision = |verdict: &'static str, fires: Vec<crate::rules::Fire>| crate::rules::Decision {
        verdict,
        fires,
        reasons: vec!["r-hold: the freeze is on".to_string()],
        unevaluated: Vec::new(),
    };
    let block = Ruling {
        decision: decision("block", vec![fire("block")]),
        unread: Vec::new(),
    };
    assert_eq!(
        block_sentence(&block).as_deref(),
        Some("Refused by rule: r-hold: the freeze is on")
    );
    let warn = Ruling {
        decision: decision("warn", vec![fire("warn")]),
        unread: vec!["the rule set (x)".to_string()],
    };
    assert_eq!(block_sentence(&warn), None);
    let lines = advisory_lines(&warn);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "rule warn: r-hold: the freeze is on");
    assert_eq!(lines[1], "Unread: the rule set (x)");
    assert_eq!(
        node_in_text("Backlog-Closure: x-aaaa ships the doors"),
        Some("x-aaaa".to_string())
    );
    assert_eq!(node_in_text("no node here"), None);
}

#[test]
fn the_report_reads_window_spans_from_the_store_the_writer_fills() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let _home =
        crate::claims::EnvVarGuard::set("FNO_HOME", td.path().join("fno-home").to_str().unwrap());
    let _spaces = crate::claims::EnvVarGuard::set(
        "FNO_SPACES_DIR",
        td.path().join("spaces").to_str().unwrap(),
    );
    let cwd = td.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();

    let empty = rules_report_in(&cwd, Some("7d"));
    let at = |v: &Value, ptr: &str| v.pointer(ptr).cloned().unwrap_or(Value::Null);
    assert_eq!(at(&empty, "/ok"), serde_json::json!(true), "{empty}");
    let named = at(&empty, "/unread/0");
    let named = named.as_str().unwrap_or("");
    assert!(named.contains("/spaces/"), "{empty}");

    // One fire landed before the journal moved to the space, two after.
    let journal = crate::paths::project_journal(&cwd);
    let before = crate::paths::checkout_journal(&cwd);
    assert_ne!(journal, before);
    let ago = |days: i64| (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
    let both = ago(3);
    for (journal, rule, verdict, ts) in [
        (&journal, "r-a", "block", ago(1)),
        (&before, "r-a", "warn", ago(2)),
        (&journal, "r-b", "warn", ago(30)),
        // The same row in both stores is one fire.
        (&before, "r-a", "inform", both.clone()),
        (&journal, "r-a", "inform", both),
    ] {
        let envelope = serde_json::json!({
            "ts": ts, "type": "decision_span", "source": "target",
            "data": {"span_kind": "rule", "rule": rule, "verdict": verdict, "event": "pre-tool",
                     "trace": {"trace_id": "none", "span_id": rule.to_string() + verdict, "actor_kind": "worker", "comms": "chat"}},
        });
        crate::event_store::append_envelope(journal, &envelope.to_string(), None).unwrap();
    }

    let out = rules_report_in(&cwd, Some("7d"));
    assert_eq!(at(&out, "/rules/r-a/fires"), serde_json::json!(3), "{out}");
    assert_eq!(at(&out, "/rules/r-a/blocks"), serde_json::json!(1));
    assert_eq!(at(&out, "/rules/r-a/warns"), serde_json::json!(1));
    assert!(
        out.pointer("/rules/r-b").is_none(),
        "outside the window: {out}"
    );
    let unread = at(&out, "/unread").as_array().cloned().unwrap_or_default();
    assert!(
        unread
            .iter()
            .all(|u| !u.as_str().unwrap_or("").contains("fire log")),
        "the store reads: {out}"
    );
}

#[test]
fn the_live_set_classifies_into_never_unwired_and_unevaluated() {
    let table = crate::rules::parse_table(
            "[[rule]]\nid = \"r-wired\"\naction = \"warn\"\ntext = \"t\"\n[rule.when]\nevents = [\"pre-tool\"]\ncommands = [\"cargo*\"]\n\n[[rule]]\nid = \"r-reap\"\naction = \"inform\"\ntext = \"t\"\n[rule.when]\nevents = [\"door:reap\"]\n\n[[rule]]\nid = \"r-class\"\naction = \"inform\"\ntext = \"t\"\n[rule.when]\nevents = [\"prompt\"]\nclassifier = \"is this a release ask\"\n",
        )
        .expect("the fixture table parses");
    let fired = |id: &str| {
        let mut m = BTreeMap::new();
        m.insert(id.to_string(), serde_json::json!({"fires": 1}));
        m
    };
    // r-wired fired; r-reap is off the wire; r-class is tier 2.
    let (never, unwired, unevaluated) = classify_live(&table, &fired("r-wired"));
    assert_eq!(never, Vec::<String>::new());
    assert_eq!(unwired.len(), 1);
    assert_eq!(unwired[0]["rule"], serde_json::json!("r-reap"));
    assert_eq!(unevaluated, vec!["r-class".to_string()]);
    // Nothing fired: r-wired joins never_fired.
    let (never, _, _) = classify_live(&table, &BTreeMap::new());
    assert_eq!(never, vec!["r-wired".to_string()]);
}

#[test]
fn rule_bodies_split_blocks_in_file_order() {
    let bodies = rule_bodies(
            "# leading comment\n\n[[rule]]\nid = \"a\"\naction = \"warn\"\n\n[[rule]]\nid = \"b\"\naction = \"inform\"\n",
        );
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].starts_with("id = \"a\""), "{}", bodies[0]);
    assert!(bodies[1].starts_with("id = \"b\""), "{}", bodies[1]);
}

#[test]
fn a_triggered_law_and_a_plain_law_yield_their_rules() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let prev = std::env::var_os("FNO_HOME");
    let prev_state = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_HOME", td.path().join("fno-home"));
    std::env::set_var("FNO_STATE_DIR", td.path().join("fno-home"));
    let jsonl = td.path().join("fno-home").join("decisions.jsonl");
    std::fs::create_dir_all(jsonl.parent().unwrap()).unwrap();
    let mut text = envelope(
        "2026-10-24T00:00:00Z",
        json!({
            "decision_id": "d-aaaa1111",
            "subject": "graph writes",
            "decision": "write the graph through fno backlog only",
            "authority_source": "operator",
            "scope": "project:fno",
        }),
    );
    text.push('\n');
    text.push_str(&envelope(
        "2026-10-24T01:00:00Z",
        json!({
            "decision_id": "d-bbbb2222",
            "subject": "release tags",
            "decision": "no release tag until the TUI is proven",
            "authority_source": "chat_attested",
            "scope": "global",
        }),
    ));
    text.push('\n');
    text.push_str(
            &json!({
                "ts": "2026-10-24T02:00:00Z",
                "type": "law_trigger",
                "source": "backlog",
                "data": {
                    "decision_id": "d-aaaa1111",
                    "trigger_kind": "rule",
                    "rule_toml": "id = \"law-triggered\"\nlaw = \"d-aaaa1111\"\ntext = \"graph writes\"\naction = \"warn\"\nscope = \"project:fno\"\n[rule.when]\nevents = [\"pre-tool\"]\ntools = [\"Bash\"]\ncommands = [\"cargo build*\"]",
                },
            })
            .to_string(),
        );
    text.push('\n');
    std::fs::write(&jsonl, text).unwrap();

    let set = rule_set(Path::new("/")).expect("the jsonl store reads");
    let find = |id: &str| {
        set.rules
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .expect("rule present")
    };
    // The imported trigger rides verbatim, capped at warn because it is
    // law-sourced and deny was asked for... it asked for warn, so it
    // stays warn.
    let triggered = find("law-triggered");
    assert_eq!(triggered.action, "warn");
    assert_eq!(triggered.law.as_deref(), Some("d-aaaa1111"));
    // The plain law becomes the implicit tier-1 inform rule.
    let implicit = find("law-d-bbbb2222");
    assert_eq!(implicit.action, "inform");
    assert_eq!(implicit.tier(), 1);
    assert_eq!(
        implicit.when.retrieval.as_deref(),
        Some("release tags no release tag until the TUI is proven")
    );
    assert_eq!(implicit.scope.as_deref(), None, "global scope rides open");
    assert_eq!(set.laws.rows.len(), 2);
    match prev {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
    match prev_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
}

#[test]
fn a_law_binds_at_its_strength_and_the_narrower_newer_law_wins() {
    let law = |id: &str, ts: &str, scope: &str, strength: Option<&str>, paths: bool| {
        let mut row = json!({"decision_id": id, "subject": "ci-tiers", "decision": "d",
                "authority_source": "operator", "scope": scope, "ts": ts});
        if let Some(s) = strength {
            row["strength"] = json!(s);
        }
        if paths {
            row["paths"] = json!(["crates/**"]);
        }
        row
    };
    let mine = format!("person:{}", crate::identity::person());
    let laws = decision_index::Index {
        rows: vec![
            law(
                "d-0000aaaa",
                "2026-11-01T00:00:00Z",
                "global",
                Some("block"),
                true,
            ),
            law(
                "d-0000bbbb",
                "2026-11-01T00:00:00Z",
                &mine,
                Some("warn"),
                true,
            ),
            law("d-0000cccc", "2026-11-02T00:00:00Z", &mine, None, true),
            law(
                "d-0000dddd",
                "2026-11-01T00:00:00Z",
                "global",
                Some("bogus"),
                false,
            ),
        ],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), laws, &BTreeMap::new(), Vec::new()).expect("the set builds");
    let ids: Vec<&str> = set.rules.iter().filter_map(|r| r.law.as_deref()).collect();
    assert_eq!(
        ids,
        ["d-0000cccc"],
        "narrower, then newer, wins the subject"
    );
    let foreign = decision_index::Index {
        rows: vec![
            law("d-0000ffff", "2026-11-01T00:00:00Z", "global", None, false),
            law(
                "d-0000f00d",
                "2026-11-02T00:00:00Z",
                "project:not-this-one-zz9",
                None,
                true,
            ),
        ],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), foreign, &BTreeMap::new(), Vec::new()).expect("builds");
    assert!(
        set.rules
            .iter()
            .any(|r| r.law.as_deref() == Some("d-0000ffff")),
        "another project's law never knocks out a global one"
    );
    let solo = decision_index::Index {
        rows: vec![law(
            "d-0000eeee",
            "2026-11-01T00:00:00Z",
            "global",
            Some("block"),
            true,
        )],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), solo, &BTreeMap::new(), Vec::new()).expect("builds");
    let rule = set
        .rules
        .iter()
        .find(|r| r.law.is_some())
        .expect("law rule");
    assert_eq!(
        rule.action, "block",
        "a path law binds at the strength it names"
    );
    assert_eq!(rule.class(), "block");
    assert_eq!(law_strength(&json!({"strength": "bogus"})), "inform");
}

#[test]
fn an_identity_scoped_law_rules_only_where_it_binds() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let law = |id: &str, scope: String| {
        json!({"decision_id": id, "subject": "s", "decision": "d",
                   "authority_source": "operator", "scope": scope, "paths": ["crates/**"]})
    };
    let laws = decision_index::Index {
        rows: vec![
            law("d-0000aaaa", "machine:not-this-machine-zz9".into()),
            law("d-0000bbbb", "person:nobody-zz9".into()),
            law(
                "d-0000cccc",
                format!("person:{}", crate::identity::person()),
            ),
        ],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), laws, &BTreeMap::new(), Vec::new()).expect("the set builds");
    assert!(set.unread.is_empty(), "{:?}", set.unread);
    let rule = |id: &str| set.rules.iter().find(|r| r.law.as_deref() == Some(id));
    let foreign_machine = rule("d-0000aaaa").is_some();
    assert_eq!(foreign_machine, crate::claims::machine_id().is_empty());
    assert!(
        rule("d-0000bbbb").is_none(),
        "another person's law rules nothing"
    );
    let own = rule("d-0000cccc").expect("this person's law rules here");
    assert_eq!(own.scope, None, "the bound scope is stripped for rules.rs");
}

/// A named graph serves its own store: the journal derives from the
/// graph path, so its own laws build rules, the home law never leaks
/// in, a read never materializes a store under the home, and a graph
/// with no store at all refuses instead of answering ok.
#[test]
fn a_named_graph_serves_its_own_store_never_the_home() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let prev = std::env::var_os("FNO_HOME");
    let home = td.path().join("fno-home");
    std::env::set_var("FNO_HOME", &home);
    std::fs::create_dir_all(&home).unwrap();
    let law = |id: &str, subject: &str, ts: &str| {
        envelope(
            ts,
            json!({
                "decision_id": id,
                "subject": subject,
                "decision": "serves its own store",
                "authority_source": "operator",
                "scope": "global",
            }),
        )
    };
    std::fs::write(
        home.join("decisions.jsonl"),
        law("d-deadbeef", "home store", "2026-10-30T00:00:00Z"),
    )
    .unwrap();
    let graph = td.path().join("iso").join("graph.json");
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    std::fs::write(
        graph.parent().unwrap().join("decisions.jsonl"),
        law("d-feedface", "iso store", "2026-10-30T01:00:00Z"),
    )
    .unwrap();
    let set = rule_set_in(&graph, Path::new("/"))
        .unwrap_or_else(|e| panic!("the named store reads: {e}"));
    assert!(
        set.rules.iter().any(|r| r.id == "law-d-feedface"),
        "the named store's law, never the home one; unread: {:?}",
        set.unread
    );
    // A migrated root: the db twin's spelling reads the same journal at
    // the state root, never one inside db/.
    let db = graph.parent().unwrap().join("db");
    std::fs::create_dir_all(&db).unwrap();
    std::fs::write(db.join("graph.db"), b"").unwrap();
    let migrated = rule_set_in(&db.join("graph.db"), Path::new("/"))
        .unwrap_or_else(|e| panic!("the migrated store reads: {e}"));
    assert!(
        migrated.rules.iter().any(|r| r.id == "law-d-feedface"),
        "the migrated root's journal sits at the state root; unread: {:?}",
        migrated.unread
    );
    assert!(
        !set.rules.iter().any(|r| r.id == "law-d-deadbeef"),
        "the home law leaks into a named store's set"
    );
    assert!(
        !home.join("decisions.db").exists(),
        "a read never materializes a store under the home"
    );
    let Err(reason) = rule_set_in(&td.path().join("empty").join("graph.json"), Path::new("/"))
    else {
        panic!("a graph with no store must refuse");
    };
    assert!(reason.contains("no decision store"), "{reason}");
    match prev {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
}

#[test]
fn a_decision_named_at_a_skill_reaches_only_the_sessions_its_filters_pick() {
    let row = serde_json::json!({
        "decision_id": "d-0000b0b0",
        "ts": "2026-11-14T00:00:00Z",
        "authority_source": "operator",
        "subject": "bug-route",
        "decision": "On a bug node, run /fno:fix investigate and the Premises section of /fno:verify-footnotes before the first source edit",
        "scope": "global",
        "filters": {"role": "worker", "type": "bug"},
        "at_skill": "/fno:target",
    });
    let laws = decision_index::Index {
        rows: vec![row],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), laws, &BTreeMap::new(), Vec::new()).expect("builds");
    let rule = set
        .rules
        .iter()
        .find(|r| r.law.as_deref() == Some("d-0000b0b0"))
        .expect("the decision yields a rule");
    assert_eq!(
        rule.tier(),
        0,
        "a named skill fires every time, never by rank"
    );
    assert_eq!(rule.when.skills, ["fno:target"]);
    let start = crate::rules::Event {
        kind: "skill".into(),
        skill: Some("fno:target".into()),
        ..Default::default()
    };
    let fires = |facts: &[(&str, &str)]| {
        let mut fact = |k: &str| {
            let have: Vec<String> = facts
                .iter()
                .filter(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
                .collect();
            (!have.is_empty()).then_some(have)
        };
        filters_hold(rule, &mut fact)
            && !crate::rules::decide(
                std::slice::from_ref(rule),
                &start,
                chrono::Local::now().date_naive(),
            )
            .fires
            .is_empty()
    };
    assert!(
        fires(&[("role", "worker"), ("type", "bug")]),
        "AC7: a worker on a bug node"
    );
    assert!(
        !fires(&[("role", "worker"), ("type", "feature")]),
        "AC8: a feature node"
    );
    assert!(
        !fires(&[("role", "lead"), ("type", "bug")]),
        "a lead is not a worker"
    );
}

#[test]
fn a_law_named_at_a_command_or_door_fires_at_the_action() {
    let row = serde_json::json!({
        "decision_id": "d-0000a7a7",
        "ts": "2026-11-25T00:00:00Z",
        "authority_source": "operator",
        "subject": "registry-identity",
        "decision": "Mail resolves by session id; a name is an alias",
        "scope": "global",
        "at_command": ["fno agent mail send *"],
        "at_door": {"door": "send", "subjects": ["by-name:*"]},
    });
    let laws = decision_index::Index {
        rows: vec![row],
        damaged: 0,
    };
    let set = assemble(Path::new("/"), laws, &BTreeMap::new(), Vec::new()).expect("builds");
    // The shipped table rides every assembly; this law's rules are the
    // ones that carry its id.
    let ours: Vec<crate::rules::Rule> = set
        .rules
        .into_iter()
        .filter(|r| r.law.as_deref() == Some("d-0000a7a7"))
        .collect();
    let ids: Vec<&str> = ours.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        ["law-d-0000a7a7", "law-d-0000a7a7-at", "law-d-0000a7a7-door"],
        "the prompt rule stays beside the two action rules"
    );
    let today = chrono::Local::now().date_naive();
    let fired = |ev: &crate::rules::Event| -> Vec<String> {
        crate::rules::decide(&ours, ev, today)
            .fires
            .into_iter()
            .map(|f| f.rule)
            .collect()
    };
    let bash = |command: &str| crate::rules::Event {
        kind: "pre-tool".into(),
        tool: Some("Bash".into()),
        command: Some(command.into()),
        ..Default::default()
    };
    assert_eq!(
        fired(&bash("fno agent mail send nova \"x\"")),
        ["law-d-0000a7a7-at"]
    );
    assert!(fired(&bash("fno agent mail unread")).is_empty());
    let send = |subjects: &[&str]| crate::rules::Event {
        kind: "door:send".into(),
        subjects: subjects.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    assert_eq!(
        fired(&send(&["nova", "by-name:nova"])),
        ["law-d-0000a7a7-door"]
    );
    assert!(
        fired(&send(&["0e0b4dc7-e6b9-454a-b0dc-ebc0a2dd33a6"])).is_empty(),
        "a send by session id is not a by-name send"
    );
}

#[test]
fn the_tracked_project_rules_bind_the_registry_and_blueprint_laws_at_their_doors() {
    let file = parse_file(include_str!("../../../../.fno-rules/rules.toml"))
        .expect("the tracked project rule file parses");
    for r in &file.rule {
        assert!(r.problems().is_empty(), "{:?}", r.problems());
    }
    let today = chrono::Local::now().date_naive();
    let law_of = |ev: crate::rules::Event| -> Vec<Option<String>> {
        crate::rules::decide(&file.rule, &ev, today)
            .fires
            .into_iter()
            .map(|f| f.law)
            .collect()
    };
    let send = |subjects: &[&str]| crate::rules::Event {
        kind: "door:send".into(),
        subjects: subjects.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    assert_eq!(
        law_of(send(&["nova", "by-name:nova"])),
        [Some("d-e952ed19".to_string())]
    );
    assert!(law_of(send(&["0e0b4dc7-e6b9-454a-b0dc-ebc0a2dd33a6"])).is_empty());
    let spawn = |phase: &str| crate::rules::Event {
        kind: "door:spawn".into(),
        phase: Some(phase.into()),
        ..Default::default()
    };
    assert_eq!(law_of(spawn("blueprint")), [Some("d-801edf1f".to_string())]);
    assert!(law_of(spawn("execute")).is_empty());
}

/// Inside its floor a law read serves with no look at the store. Past the
/// floor it looks: a ruling rebuilds it, and unchanged decisions renew it
/// until its age runs out.
#[test]
fn held_laws_are_rechecked_past_the_floor_and_rebuilt_on_a_ruling_or_by_age() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let root = td.path().to_str().unwrap();
    let _fno = crate::claims::EnvVarGuard::set("FNO_HOME", root);
    let _agents = crate::claims::EnvVarGuard::set(crate::paths::HOME_ENV, root);
    let graph = td.path().join("graph.json");
    let store = crate::backlog::api::Store::new(&graph);
    let rule = |id: &str| {
        let event = json!({"type": "operator_decision", "ts": "2026-10-30T00:00:00Z",
                           "source": "backlog",
                           "data": {"decision_id": id, "subject": id, "decision": "Ruling.",
                                    "authority_source": "operator"}});
        crate::backlog::api::decision_record(&store, event).unwrap();
    };
    let laws = || match cached_laws(&graph) {
        Ok(laws) => laws,
        Err(LawsUnread(reason)) => panic!("the store reads: {reason}"),
    };
    let backdate = |checked: Duration, built: Duration| {
        let mut map = LAWS.get_or_init(Default::default).lock().unwrap();
        let hit = map.get_mut(&graph).expect("a served read is held");
        hit.checked -= checked;
        hit.built -= built;
    };

    rule("d-00000001");
    let first = laws();
    rule("d-00000002");
    assert!(Arc::ptr_eq(&first, &laws()), "inside the floor");

    backdate(LAW_FLOOR, Duration::ZERO);
    let second = laws();
    assert_eq!((first.rows.len(), second.rows.len()), (1, 2));

    backdate(LAW_FLOOR, Duration::ZERO);
    assert!(Arc::ptr_eq(&second, &laws()), "no decision landed");

    backdate(Duration::ZERO, LAW_MAX_AGE);
    assert!(!Arc::ptr_eq(&second, &laws()), "the age bound rebuilds");
}

/// A held set lends one copy, and a set past its age leaves the cache on the
/// next build, so it pins neither its rules nor its law read.
#[test]
fn a_rule_set_past_its_age_leaves_the_cache_and_a_hit_lends_it() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let root = td.path().to_str().unwrap();
    let _fno = crate::claims::EnvVarGuard::set("FNO_HOME", root);
    let _agents = crate::claims::EnvVarGuard::set(crate::paths::HOME_ENV, root);
    let graph = td.path().join("graph.json");
    let store = crate::backlog::api::Store::new(&graph);
    let event = json!({"type": "operator_decision", "ts": "2026-10-30T00:00:00Z",
                       "source": "backlog",
                       "data": {"decision_id": "d-00000001", "subject": "s", "decision": "Ruling.",
                                "authority_source": "operator"}});
    crate::backlog::api::decision_record(&store, event).unwrap();
    let (old, new) = (td.path().join("old"), td.path().join("new"));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let held = |cwd: &Path| {
        CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .contains_key(&(graph.clone(), cwd.to_path_buf()))
    };

    let first = cached_rules(&graph, &old);
    assert!(
        Arc::ptr_eq(&first, &cached_rules(&graph, &old)),
        "a hit lends"
    );
    if let Some(hit) = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .get_mut(&(graph.clone(), old.clone()))
    {
        hit.built -= CACHE_MAX_AGE;
    }
    cached_rules(&graph, &new);
    assert!(held(&new));
    assert!(!held(&old), "an aged set leaves on the next build");
    let rebuilt = cached_rules(&graph, &old);
    assert_eq!(
        serde_json::to_value(&*rebuilt).unwrap(),
        serde_json::to_value(&*first).unwrap()
    );
}
