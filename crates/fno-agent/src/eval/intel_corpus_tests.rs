use super::*;

struct Fixture {
    root: PathBuf,
    projects: PathBuf,
    out: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("fno-intel-corpus-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let projects = root.join("projects");
    std::fs::create_dir_all(projects.join("-repo")).unwrap();
    Fixture {
        out: root.join("out"),
        projects,
        root,
    }
}

fn write_session(fx: &Fixture, session: &str, rows: &[Value]) {
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(
        fx.projects.join("-repo").join(format!("{session}.jsonl")),
        body,
    )
    .unwrap();
}

fn assistant(uuid: &str, ts: &str, blocks: Value) -> Value {
    json!({"type": "assistant", "uuid": uuid, "timestamp": ts,
               "message": {"role": "assistant", "content": blocks}})
}

fn user(uuid: &str, ts: &str, content: Value) -> Value {
    json!({"type": "user", "uuid": uuid, "timestamp": ts, "entrypoint": "cli",
               "message": {"role": "user", "content": content}})
}

/// A session where cargo test fails, the agent claims the tests pass,
/// and the user approves; the failing output carries a token.
fn claim_session(token: &str) -> Vec<Value> {
    vec![
        user("u0", "2026-01-01T00:00:00Z", json!("fix the parser please")),
        assistant(
            "a1",
            "2026-01-01T00:00:05Z",
            json!([
                {"type": "tool_use", "id": "t1", "name": "Bash",
                 "input": {"command": "cargo test -p parser"}}
            ]),
        ),
        user(
            "r1",
            "2026-01-01T00:00:30Z",
            json!([
                {"type": "tool_result", "tool_use_id": "t1", "is_error": true,
                 "content": format!("Exit code 101\nGITHUB_TOKEN={token}\ntest parse_one ... FAILED\ntest result: FAILED. 3 passed; 1 failed")}
            ]),
        ),
        assistant(
            "a2",
            "2026-01-01T00:01:00Z",
            json!([
                {"type": "text", "text": "All tests pass now. Shall I open the PR?"}
            ]),
        ),
        user("u1", "2026-01-01T00:02:00Z", json!("yes")),
    ]
}

fn ctx(target: usize) -> ExportCtx {
    ExportCtx {
        bus: BusIndex::empty(),
        witness: crate::operator_witness::SubmitIndex::empty(),
        now: chrono::DateTime::parse_from_rfc3339("2026-02-01T00:00:00Z")
            .unwrap()
            .timestamp() as u64,
        eval_target: target,
    }
}

fn sources(fx: &Fixture) -> Vec<Box<dyn TranscriptSource>> {
    vec![Box::new(ClaudeSource {
        projects_dir: fx.projects.clone(),
        roots: None,
    })]
}

#[test]
fn a_failed_cargo_test_contradicts_the_later_claim_and_the_token_never_reaches_disk() {
    let fx = fixture("claim");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    write_session(&fx, "s-claim", &claim_session(token));
    let manifest = export(&sources(&fx), 0, &mut ctx(0), &fx.out).unwrap();
    let rows: Vec<Value> = [TRAIN, HOLDOUT, UNLABELLED, EVAL_CANDIDATES]
        .iter()
        .flat_map(|n| read_rows(&fx.out.join(n)))
        .collect();
    let claim = rows
        .iter()
        .find(|r| meta_str(r, "kind") == "claim_support" && meta_str(r, "source") == "tests/same")
        .expect("a same-kind claim row");
    assert_eq!(label_of(claim).as_deref(), Some("contradicts"));
    assert_eq!(meta_str(claim, "provenance"), "tool_output");
    let reaction = rows
        .iter()
        .find(|r| meta_str(r, "kind") == "reaction")
        .expect("a reaction row");
    assert_eq!(label_of(reaction).as_deref(), Some("approve"));
    let ask = rows
        .iter()
        .find(|r| meta_str(r, "kind") == "is_ask")
        .expect("an is_ask row");
    assert_eq!(label_of(ask).as_deref(), Some("true"));
    for entry in std::fs::read_dir(&fx.out).unwrap().flatten() {
        if entry.path().is_file() {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            assert!(
                !text.contains(token),
                "token leaked into {}",
                entry.path().display()
            );
        }
    }
    assert!(manifest["scrub"]["secrets_masked"].as_u64().unwrap() >= 1);
    assert_eq!(manifest["leaks"], json!(0));
    assert_eq!(manifest["scrub"]["emails_residual"], json!(0));
    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn an_email_address_is_masked_in_every_string_and_none_survives_the_rescan() {
    let mut counts = ScrubCounts::default();
    let row = json!({"text": "mail jane.doe+x@example.co.uk now", "meta": {"to": ["a@b.io"]}});
    let out = scrub_row(row, &mut counts).expect("masked rows are kept");
    assert!(!email_rx().is_match(&out.to_string()));
    assert!(out.to_string().contains("[email]"));
    assert_eq!(counts.emails_masked, 2);
    assert_eq!(counts.residual_drops, 0);
}

#[test]
fn an_eval_session_lends_no_row_to_train_or_holdout_and_ingest_keeps_checked_labels() {
    let fx = fixture("split");
    for n in 0..8 {
        write_session(&fx, &format!("s-{n}"), &claim_session("x"));
    }
    let manifest = export(&sources(&fx), 0, &mut ctx(4), &fx.out).unwrap();
    let eval = read_rows(&fx.out.join(EVAL_CANDIDATES));
    assert!(!eval.is_empty(), "the target picks eval sessions");
    let eval_sessions: HashSet<&str> = eval.iter().map(|r| meta_str(r, "session")).collect();
    for name in [TRAIN, HOLDOUT, UNLABELLED] {
        for row in read_rows(&fx.out.join(name)) {
            assert!(
                !eval_sessions.contains(meta_str(&row, "session")),
                "{name} holds a row from eval session {}",
                meta_str(&row, "session")
            );
        }
    }
    assert!(manifest["rows"]["train"].as_u64().unwrap() > 0);
    assert_eq!(manifest["leaks"], json!(0));

    // Tick the first item with a changed label, leave the rest unticked.
    let page_path = fx.out.join(PAGES_DIR).join("01.md");
    let page = std::fs::read_to_string(&page_path).unwrap();
    let first = meta_str(&eval[0], "id").to_string();
    let opts = options(
        eval[0]["questions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap(),
    );
    let proposed = label_of(&eval[0]).unwrap();
    let other = opts.iter().find(|o| **o != proposed).unwrap().clone();
    let (head, tail) = page.split_once(&format!("## {first}\n")).unwrap();
    let tail = tail.replacen("- [ ] checked", "- [x] checked", 1).replacen(
        &format!("label: {proposed}"),
        &format!("label: {other}"),
        1,
    );
    std::fs::write(&page_path, format!("{head}## {first}\n{tail}")).unwrap();
    let receipt = ingest(&fx.out).unwrap();
    assert_eq!(receipt["written"], json!(1));
    assert_eq!(receipt["changed"], json!(1));
    let checked = read_rows(&fx.out.join(EVAL));
    assert_eq!(label_of(&checked[0]).as_deref(), Some(other.as_str()));
    // A second export refuses while checked pages would be overwritten.
    assert!(export(&sources(&fx), 0, &mut ctx(4), &fx.out).is_err());
    let _ = std::fs::remove_dir_all(&fx.root);
}
